//! A single cancellable, authenticated WebSocket worker per SyncPlay session.
use super::{
    INVALID, Url, field, server_base,
    syncplay::{GroupUpdate, SyncPlayCommand, parse_command, parse_group_update},
    valid_id,
};
use serde_json::Value;
use std::{
    io::ErrorKind,
    net::TcpStream,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    Error, HandshakeError, Message, WebSocket,
    client::IntoClientRequest,
    client_tls_with_config,
    http::{HeaderValue, header::AUTHORIZATION},
    protocol::WebSocketConfig,
    stream::MaybeTlsStream,
};

const LIMIT: usize = 2 << 20;
const READ_TIMEOUT: Duration = Duration::from_millis(300);
const CONNECT_FAILED: &str = "Couldn’t connect to Jellyfin SyncPlay.";
const CLOSED: &str = "Jellyfin SyncPlay connection closed.";
const DISCONNECTED: &str = "Lost the Jellyfin connection. Reconnecting…";

#[derive(Debug, PartialEq)]
pub(crate) enum SocketEvent {
    Connected,
    Disconnected(String),
    Command(SyncPlayCommand),
    GroupUpdate {
        group_id: Option<String>,
        update: GroupUpdate,
    },
}

type Handshake = Arc<(Mutex<Option<Result<(), String>>>, Condvar)>;

pub(crate) struct SyncSocket {
    events: Receiver<SocketEvent>,
    stop: Mutex<Option<mpsc::Sender<()>>>,
    handshake: Handshake,
}

impl SyncSocket {
    pub(crate) fn connect(
        base: Url,
        authorization: String,
        device_id: String,
    ) -> Result<Self, String> {
        let mut url = server_base(base.as_str())?;
        if !valid_id(&device_id) || !authorization.starts_with("MediaBrowser ") {
            return Err(INVALID.into());
        }
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| INVALID)?;
        url.set_path(&format!("{}/socket", url.path().trim_end_matches('/')));
        url.query_pairs_mut().append_pair("deviceId", &device_id);
        let mut auth = HeaderValue::from_str(&authorization).map_err(|_| INVALID)?;
        auth.set_sensitive(true);
        let (tx, events) = mpsc::sync_channel(32);
        let (stop, stopped) = mpsc::channel();
        let handshake = Handshake::default();
        let initial = handshake.clone();
        thread::Builder::new()
            .name("syncplay-socket".into())
            .spawn(move || Worker { tx, stopped }.run(url, auth, initial))
            .map_err(|_| "Couldn’t start the Jellyfin connection.")?;
        Ok(Self {
            events,
            stop: Mutex::new(Some(stop)),
            handshake,
        })
    }

    /// Wait for the first upgrade without consuming the room's Connected event.
    pub(crate) fn wait_connected(&self, timeout: Duration) -> Result<(), String> {
        let (result, ready) = &*self.handshake;
        let (result, _) = ready
            .wait_timeout_while(result.lock().unwrap(), timeout, |r| r.is_none())
            .unwrap();
        result
            .clone()
            .unwrap_or_else(|| Err("Timed out connecting to Jellyfin SyncPlay.".into()))
    }

    pub(crate) fn try_recv(&self) -> Option<SocketEvent> {
        self.events.try_recv().ok()
    }

    pub(crate) fn close(&self) {
        self.stop.lock().unwrap().take();
        let (result, ready) = &*self.handshake;
        *result.lock().unwrap() = Some(Err(CLOSED.into()));
        ready.notify_all();
    }
}

impl Drop for SyncSocket {
    fn drop(&mut self) {
        self.close();
    }
}

struct Worker {
    tx: SyncSender<SocketEvent>,
    stopped: Receiver<()>,
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

impl Worker {
    fn stopping(&self, wait: Duration) -> bool {
        !matches!(
            self.stopped.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Timeout)
        )
    }

    // Back-pressure a stalled UI without blocking shutdown or losing commands.
    fn emit(&self, mut event: SocketEvent) -> bool {
        loop {
            match self.tx.try_send(event) {
                Ok(()) => return true,
                Err(TrySendError::Full(e)) => event = e,
                Err(TrySendError::Disconnected(_)) => return false,
            }
            if self.stopping(Duration::from_millis(20)) {
                return false;
            }
        }
    }

    fn run(&self, url: Url, auth: HeaderValue, initial: Handshake) {
        let mut backoff = Duration::from_secs(1);
        let mut handshake = Some(initial);
        loop {
            if self.stopping(Duration::ZERO) {
                return;
            }
            let socket = self.upgrade(&url, &auth);
            if let Some(initial) = handshake.take() {
                let (result, ready) = &*initial;
                result.lock().unwrap().get_or_insert_with(|| {
                    socket
                        .as_ref()
                        .map(|_| ())
                        .ok_or_else(|| CONNECT_FAILED.into())
                });
                ready.notify_all();
            }
            if let Some(mut socket) = socket {
                let start = Instant::now();
                if !self.emit(SocketEvent::Connected) || !self.pump(&mut socket) {
                    return;
                }
                if start.elapsed() >= Duration::from_secs(10) {
                    backoff = Duration::from_secs(1);
                }
            }
            if !self.emit(SocketEvent::Disconnected(DISCONNECTED.into())) || self.stopping(backoff)
            {
                return;
            }
            backoff = (backoff * 2).min(Duration::from_secs(10));
        }
    }

    fn upgrade(&self, url: &Url, auth: &HeaderValue) -> Option<Socket> {
        // tungstenite::connect follows redirects. Perform exactly one upgrade
        // on our own TCP stream so a stalled handshake is cancellable too.
        let mut request = url.as_str().into_client_request().ok()?;
        request.headers_mut().insert(AUTHORIZATION, auth.clone());
        let addrs = url.socket_addrs(|| None).ok()?;
        let mut stream = None;
        for address in addrs {
            if self.stopping(Duration::ZERO) {
                return None;
            }
            if let Ok(tcp) = TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
                stream = Some(tcp);
                break;
            }
        }
        let tcp = stream?;
        tcp.set_nodelay(true).ok()?;
        tcp.set_nonblocking(true).ok()?;
        let config = WebSocketConfig::default()
            .read_buffer_size(16 << 10)
            .write_buffer_size(4096)
            .max_write_buffer_size(64 << 10)
            .max_message_size(Some(LIMIT))
            .max_frame_size(Some(LIMIT));
        let start = Instant::now();
        let mut upgrade = client_tls_with_config(request, tcp, Some(config), None);
        loop {
            match upgrade {
                Ok((socket, _)) => {
                    let control = match socket.get_ref() {
                        MaybeTlsStream::Plain(tcp) => tcp,
                        MaybeTlsStream::Rustls(tls) => &tls.sock,
                        _ => return None,
                    };
                    control.set_nonblocking(false).ok()?;
                    control.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
                    control.set_write_timeout(Some(READ_TIMEOUT)).ok()?;
                    return Some(socket);
                }
                Err(HandshakeError::Interrupted(mid))
                    if start.elapsed() < Duration::from_secs(7) =>
                {
                    if self.stopping(Duration::from_millis(10)) {
                        return None;
                    }
                    upgrade = mid.handshake();
                }
                _ => return None,
            }
        }
    }

    // false means cancellation, true means the connection needs replacing.
    fn pump(&self, socket: &mut Socket) -> bool {
        let mut interval = Duration::from_secs(30);
        let mut next = Instant::now() + interval;
        let mut seen = Instant::now();
        loop {
            if self.stopping(Duration::ZERO) {
                let _ = socket.close(None);
                return false;
            }
            if seen.elapsed() > interval * 4 {
                return true;
            }
            if Instant::now() >= next {
                if socket
                    .send(Message::text(r#"{"MessageType":"KeepAlive"}"#))
                    .is_err()
                {
                    return true;
                }
                next = Instant::now() + interval;
            }
            let text = match socket.read() {
                Ok(Message::Text(text)) => text,
                Ok(Message::Close(_)) => {
                    let _ = socket.flush();
                    return true;
                }
                Ok(_) => continue,
                Err(Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    continue;
                }
                Err(_) => return true,
            };
            let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let data = &frame["Data"];
            let event = match field(&frame, "MessageType") {
                "ForceKeepAlive" => {
                    if let Some(seconds) = data.as_u64().or_else(|| data.as_str()?.parse().ok()) {
                        interval = Duration::from_secs(seconds.clamp(5, 120)) / 2;
                        next = Instant::now() + interval;
                    }
                    None
                }
                "KeepAlive" => None,
                "SyncPlayCommand" => parse_command(data).map(SocketEvent::Command),
                "SyncPlayGroupUpdate" => {
                    let group_id = data["GroupId"].as_str();
                    if group_id.is_some_and(|s| !valid_id(s)) {
                        continue;
                    }
                    parse_group_update(data).map(|update| SocketEvent::GroupUpdate {
                        group_id: group_id.map(str::to_owned),
                        update,
                    })
                }
                _ => continue,
            };
            seen = Instant::now();
            if let Some(event) = event
                && !self.emit(event)
            {
                return false;
            }
        }
    }
}

#[cfg(test)]
impl SyncSocket {
    pub(crate) fn test_channel() -> (Self, SyncSender<SocketEvent>) {
        let (tx, events) = mpsc::sync_channel(32);
        (
            Self {
                events,
                stop: Mutex::new(None),
                handshake: Handshake::default(),
            },
            tx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::syncplay::CommandKind;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    use tungstenite::{
        accept_hdr,
        handshake::server::{Request, Response},
    };

    const AUTH: &str = r#"MediaBrowser Client="FinSeerr", Token="fake-token""#;

    fn setup() -> (TcpListener, Url) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/prefix/",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        (listener, url)
    }

    #[test]
    fn socket_auth_events_and_keepalive() {
        let (listener, url) = setup();
        let worker = thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut ws = accept_hdr(tcp, |request: &Request, response: Response| {
                let uri = request.uri().to_string();
                assert_eq!(uri, "/prefix/socket?deviceId=device-1");
                assert!(!uri.contains("api_key") && !uri.contains("token"));
                assert_eq!(request.headers()[AUTHORIZATION], AUTH);
                Ok(response)
            })
            .unwrap();
            for msg in [
                r#"{"MessageType":"ForceKeepAlive","Data":5}"#,
                r#"{"MessageType":"KeepAlive"}"#,
                "malformed",
                r#"{"MessageType":"SyncPlayCommand","Data":{"GroupId":"g","Command":"Pause","PositionTicks":12500000}}"#,
                r#"{"MessageType":"SyncPlayGroupUpdate","Data":{"GroupId":"g","Type":"UserJoined","Data":"Sam"}}"#,
            ] {
                ws.send(Message::text(msg)).unwrap();
            }
            assert_eq!(
                ws.read().unwrap(),
                Message::text(r#"{"MessageType":"KeepAlive"}"#)
            );
            ws.close(None).unwrap();
        });
        let socket = SyncSocket::connect(url, AUTH.into(), "device-1".into()).unwrap();
        let recv = || socket.events.recv_timeout(Duration::from_secs(6)).unwrap();
        assert_eq!(recv(), SocketEvent::Connected);
        let SocketEvent::Command(c) = recv() else {
            panic!()
        };
        assert_eq!(c.command, CommandKind::Pause);
        assert_eq!(c.position_secs, Some(1.25));
        assert_eq!(
            recv(),
            SocketEvent::GroupUpdate {
                group_id: Some("g".into()),
                update: GroupUpdate::UserJoined("Sam".into())
            }
        );
        assert_eq!(recv(), SocketEvent::Disconnected(DISCONNECTED.into()));
        socket.close();
        worker.join().unwrap();
    }

    #[test]
    fn dropping_quiet_socket_closes_connection_promptly() {
        let (listener, url) = setup();
        let socket = SyncSocket::connect(url, AUTH.into(), "device-1".into()).unwrap();
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(
            socket.wait_connected(Duration::from_millis(10)),
            Err("Timed out connecting to Jellyfin SyncPlay.".into())
        );
        let mut ws = tungstenite::accept(tcp).unwrap();
        socket.wait_connected(Duration::from_secs(2)).unwrap();
        assert_eq!(
            socket.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            SocketEvent::Connected
        );
        assert_eq!(socket.try_recv(), None);
        let start = Instant::now();
        drop(socket);
        assert!(matches!(ws.read(), Ok(Message::Close(_))));
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn close_interrupts_a_stalled_upgrade() {
        let (listener, url) = setup();
        let socket = SyncSocket::connect(url, AUTH.into(), "device-1".into()).unwrap();
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut stream = BufReader::new(tcp);
        let mut line = String::new();
        loop {
            line.clear();
            assert!(stream.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        let start = Instant::now();
        socket.close();
        assert_eq!(
            socket.wait_connected(Duration::from_secs(2)),
            Err(CLOSED.into())
        );
        assert_eq!(stream.read_line(&mut line).unwrap(), 0);
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn socket_rejects_redirect_and_reconnects_to_original_server() {
        let (listener, url) = setup();
        let (trap, other) = setup();
        trap.set_nonblocking(true).unwrap();
        let socket = SyncSocket::connect(url, AUTH.into(), "device-1".into()).unwrap();
        let (mut tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        for line in BufReader::new(&tcp).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(
            tcp,
            "HTTP/1.1 302 Found\r\nLocation: {}?api_key=fake-token\r\nContent-Length: 0\r\n\r\n",
            other.as_str().replace("http:", "ws:")
        )
        .unwrap();
        drop(tcp);
        assert_eq!(
            socket.wait_connected(Duration::from_secs(2)),
            Err(CONNECT_FAILED.into())
        );
        assert_eq!(
            socket.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            SocketEvent::Disconnected(DISCONNECTED.into())
        );
        assert_eq!(trap.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        let ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        assert_eq!(
            socket.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            SocketEvent::Connected
        );
        assert_eq!(
            socket.wait_connected(Duration::ZERO),
            Err(CONNECT_FAILED.into())
        );
        drop(ws);
    }
}
