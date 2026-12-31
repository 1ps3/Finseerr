//! Library playback stays on the authenticated Jellyfin callback. External
//! services receive only public film metadata, never a private client.
use super::*;
use reqwest::{Url, blocking::Client, header, redirect::Policy};
use std::{io::Read, sync::OnceLock};

type Ranked = ((u8, u64), Trailer);

// Only validated local files are reusable. Do not retain signed URLs,
// headers, credentials, or raw extractor output in this process cache.
struct Entry {
    tmdb: u64,
    opening: Day,
    site: Site,
    key: String,
    result: Ranked,
}
static FILES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

pub(super) struct Retry {
    film: Film,
    opening: Day,
    region: String,
    reel: bool,
    blocked: Arc<AtomicBool>,
    skip_apple: bool,
}

impl Retry {
    pub(super) fn resolve(
        &self,
        cancel: &AtomicBool,
        diagnostics: &Diagnostics,
    ) -> Option<Trailer> {
        let screen = Screening {
            verification_required: self.blocked.clone(),
            region: &self.region,
            opening: self.opening,
            until: self.film.release,
            deadline: Deadline::after(Duration::from_secs(45)),
            cancel,
        };
        // A single fresh attempt, without cached results or the failed
        // private stream. If it fails Queue::next resumes the normal queue.
        public(
            &screen,
            &self.film,
            self.reel,
            diagnostics,
            true,
            self.skip_apple,
        )
        .map(|(_, video)| video)
    }
}

/// Resolve a clip for a programme and run a lightweight probe when it streams.
/// Files from yt-dlp are already complete on disk.
pub(super) fn prefetch(
    sources: &Sources,
    screen: &Screening<'_>,
    film: &Film,
    reel: bool,
) -> Option<Ranked> {
    if screen.stopped() {
        return None;
    }
    sources.warm_pending_indexes(screen.cancel);
    let clip = resolve(sources, screen, film, reel)?;
    warm(&clip.1.media, screen);
    Some(clip)
}

pub(super) fn resolve(
    sources: &Sources,
    screen: &Screening<'_>,
    film: &Film,
    reel: bool,
) -> Option<Ranked> {
    let local = sources
        .servers
        .iter()
        .take_while(|_| !screen.stopped())
        .find_map(|(server, index)| {
            server.local_trailer_indexed(index.as_deref(), film.tmdb, &film.title)
        });
    let (rank, mut video) = if let Some(stream) = local {
        ((3, 0), film.trailer(Media::Jellyfin(stream)))
    } else {
        public(screen, film, reel, &sources.diagnostics, false, false)?
    };
    let skip_apple = matches!(&video.media, Media::Public { url, .. } if reqwest::Url::parse(url).ok().is_some_and(|u| u.host_str().is_some_and(|h| h.ends_with(".apple.com"))));
    video.retry = Some(Arc::new(Retry {
        film: film.clone(),
        opening: screen.opening,
        region: screen.region.to_owned(),
        blocked: screen.verification_required.clone(),
        reel,
        skip_apple,
    }));
    Some((rank, video))
}

fn public(
    screen: &Screening<'_>,
    film: &Film,
    reel: bool,
    diagnostics: &Diagnostics,
    fresh: bool,
    skip_apple: bool,
) -> Option<Ranked> {
    let attempt = |cut: &Cut| {
        if screen.stopped() {
            return None;
        }
        if !fresh
            && let Ok(cache) = FILES.lock()
            && let Some(entry) = cache.iter().rev().find(|e| {
                e.tmdb == film.tmdb
                    && e.opening == screen.opening
                    && e.site == cut.site
                    && e.key == cut.key
                    && (!reel || e.result.0.0 >= 2)
                    && helper::cached(&e.result.1.media)
            })
        {
            helper::touch(&entry.result.1.media);
            return Some(entry.result.clone());
        }
        if cut.site == Site::Youtube && screen.verification_required.load(Ordering::Acquire) {
            return None;
        }
        let result = helper::download(cut, film, screen, diagnostics)?;
        if reel && result.0.0 < 2 {
            return None;
        }
        if matches!(result.1.media, Media::Files { .. })
            && let Ok(mut cache) = FILES.lock()
        {
            while cache.len() >= 128 {
                cache.pop_front();
            }
            cache.push_back(Entry {
                tmdb: film.tmdb,
                opening: screen.opening,
                site: cut.site,
                key: cut.key.clone(),
                result: result.clone(),
            });
        }
        Some(result)
    };
    if let Some(video) = film
        .cuts
        .iter()
        .filter(|c| c.site == Site::Vimeo)
        .find_map(attempt)
    {
        return Some(video);
    }
    if !skip_apple
        && !screen.stopped()
        && let Some(video) = apple::resolve(screen, film, diagnostics)
    {
        return Some(((3, 0), video));
    }
    let mut youtube = film
        .cuts
        .iter()
        .filter(|c| c.site == Site::Youtube)
        .peekable();
    if youtube.peek().is_some() {
        return youtube.find_map(attempt);
    }
    // Search only for missing catalogue links. At most one search result
    // is extracted, never a cascade after a failed download.
    if screen.stopped() || screen.verification_required.load(Ordering::Acquire) {
        return None;
    }
    let found = helper::search(film, screen, diagnostics)?;
    search_cuts(&found, film).first().and_then(attempt)
}

const WARM_TIME: Duration = Duration::from_secs(2);
const WARM_BYTES: usize = 32 << 10;
const WARM_AUDIO_BYTES: usize = 8 << 10;
const PLAYLIST_BYTES: usize = 512 << 10;

fn warm_client() -> Option<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Some(client);
    }
    let built = Client::builder()
        .redirect(Policy::none())
        .referer(false)
        .no_gzip()
        .no_deflate()
        .timeout(Duration::from_secs(2))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(8)
        .build()
        .ok()?;
    Some(CLIENT.get_or_init(|| built))
}

/// Best effort. Sends a lightweight bounded range probe (at most `WARM_BYTES`)
/// so DNS, the CDN edge, or the Jellyfin origin/disk cache is ready without
/// downloading megabytes of media segments. A failure or timeout never rejects
/// the clip. Nothing is stored, logged or recorded.
fn warm(media: &Media, screen: &Screening<'_>) {
    if matches!(media, Media::Files { .. }) {
        return;
    }
    let media = media.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let (done, finished) = mpsc::sync_channel::<()>(1);
    let until = Instant::now() + WARM_TIME;
    let flag = stop.clone();
    // A blocked read cannot be interrupted, so wait for it from here and leave
    // at once on cancel. The thread then ends within one short read timeout.
    let worker = std::thread::Builder::new()
        .name("trailer-warm-up".into())
        .spawn(move || {
            let _done = done;
            if let Some(mut head) = Head::new(&media, until, flag) {
                head.run(&media);
            }
        });
    while worker.is_ok() && !screen.stopped() && Instant::now() < until {
        // Disconnects when the thread ends, however it ends.
        if finished.recv_timeout(Duration::from_millis(25)) != Err(mpsc::RecvTimeoutError::Timeout)
        {
            break;
        }
    }
    stop.store(true, Ordering::Release);
}

type Range = Option<(u64, u64)>;

struct Head {
    client: &'static Client,
    headers: header::HeaderMap,
    left: usize,
    until: Instant,
    stop: Arc<AtomicBool>,
}

impl Head {
    fn new(media: &Media, until: Instant, stop: Arc<AtomicBool>) -> Option<Self> {
        let mut headers = header::HeaderMap::new();
        match media {
            Media::Files { .. } => return None,
            Media::Jellyfin(stream) => {
                let mut value = header::HeaderValue::from_str(&stream.authorization).ok()?;
                value.set_sensitive(true);
                headers.insert(header::AUTHORIZATION, value);
            }
            // Already reduced to public playback fields by the selection.
            Media::Public {
                headers: fields, ..
            } => {
                for (name, value) in fields {
                    headers.insert(
                        header::HeaderName::from_bytes(name.as_bytes()).ok()?,
                        header::HeaderValue::from_str(value).ok()?,
                    );
                }
            }
        }
        // Without compression the byte limit also bounds what is held in memory.
        headers.insert(
            header::ACCEPT_ENCODING,
            header::HeaderValue::from_static("identity"),
        );
        Some(Self {
            client: warm_client()?,
            headers,
            left: WARM_BYTES,
            until,
            stop,
        })
    }

    fn run(&mut self, media: &Media) {
        match media {
            Media::Files { .. } => {}
            // Only ever this one URL. The header must not reach another address.
            Media::Jellyfin(stream) => {
                if let Ok(url) = Url::parse(&stream.url) {
                    self.skim(&url, None, WARM_BYTES);
                }
            }
            Media::Public { url, audio, .. } => {
                if let Some(audio) = audio.as_ref().and_then(|a| Url::parse(a).ok()) {
                    self.stream(&audio, WARM_AUDIO_BYTES);
                }
                if let Ok(url) = Url::parse(url) {
                    self.stream(&url, WARM_BYTES);
                }
            }
        }
    }

    fn stream(&mut self, url: &Url, limit: usize) {
        if !url.path().ends_with(".m3u8") {
            self.skim(url, None, limit);
            return;
        }
        let Some(text) = self.playlist(url) else {
            return;
        };
        let lists = renditions(&text, url);
        if lists.is_empty() {
            self.segments(&text, url, limit);
        }
        for (list, limit) in lists {
            if let Some(text) = self.playlist(&list) {
                self.segments(&text, &list, limit);
            }
        }
    }

    fn segments(&mut self, text: &str, base: &Url, limit: usize) {
        let floor = self.left.saturating_sub(limit);
        for (url, range) in first_segments(text, base) {
            self.skim(&url, range, self.left.saturating_sub(floor));
        }
    }

    fn playlist(&mut self, url: &Url) -> Option<String> {
        let mut body = Vec::new();
        self.read_bytes(url, None, PLAYLIST_BYTES, false, |bytes| {
            body.extend_from_slice(bytes);
        });
        String::from_utf8(body)
            .ok()
            .filter(|text| text.starts_with("#EXTM3U"))
    }

    fn skim(&mut self, url: &Url, range: Range, limit: usize) {
        let limit = limit.min(self.left);
        let (from, len) = range.unwrap_or((0, limit as u64));
        let len = len.min(limit as u64);
        if len > 0 {
            self.read_bytes(url, Some((from, len)), len as usize, true, |_| {});
        }
    }

    fn read_bytes(
        &mut self,
        url: &Url,
        range: Range,
        limit: usize,
        count_media: bool,
        mut sink: impl FnMut(&[u8]),
    ) {
        let mut limit = if count_media {
            limit.min(self.left)
        } else {
            limit
        };
        if limit == 0 || self.stopped() {
            return;
        }
        let mut request = self.client.get(url.clone()).headers(self.headers.clone());
        if let Some((from, len)) = range {
            let last = from.saturating_add(len - 1);
            request = request.header(header::RANGE, format!("bytes={from}-{last}"));
        }
        let Ok(mut response) = request.send() else {
            return;
        };
        // Never follow a redirect, even one the player would accept.
        if !matches!(response.status().as_u16(), 200 | 206) {
            return;
        }
        let mut buffer = [0; 16 << 10];
        while limit > 0 && !self.stopped() {
            let size = limit.min(buffer.len());
            match response.read(&mut buffer[..size]) {
                Ok(n) if n > 0 => {
                    sink(&buffer[..n]);
                    limit -= n;
                    if count_media {
                        self.left -= n;
                    }
                }
                _ => break,
            }
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || Instant::now() >= self.until
    }
}

/// Resolve a playlist entry, staying on the playlist's origin or its provider.
fn entry(base: &Url, raw: &str) -> Option<Url> {
    const PROVIDERS: [&str; 3] = [".apple.com", ".googlevideo.com", ".vimeocdn.com"];
    let url = base.join(raw.trim()).ok()?;
    let sibling = || {
        base.scheme() == "https"
            && url.scheme() == "https"
            && url.port().is_none()
            && PROVIDERS.iter().any(|provider| {
                [base, &url]
                    .iter()
                    .all(|u| u.host_str().is_some_and(|host| host.ends_with(provider)))
            })
    };
    (url.username().is_empty()
        && url.password().is_none()
        && (url.origin() == base.origin() || sibling()))
    .then_some(url)
}

/// An HLS attribute, allowing commas inside quoted values.
fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = line.split_once(':')?.1;
    while let Some((key, tail)) = rest.split_once('=') {
        let (value, next) = if let Some(quoted) = tail.strip_prefix('"') {
            quoted.split_once('"')?
        } else {
            tail.find(',').map_or((tail, ""), |at| tail.split_at(at))
        };
        if key.trim() == name {
            return Some(value.trim());
        }
        rest = next.trim_start_matches(',');
    }
    None
}

/// The audio and video playlists mpv opens from a master playlist: the highest
/// non-Dolby-Vision bitrate (preferring SDR), with its English or default soundtrack.
/// Empty for a media playlist.
fn renditions(text: &str, base: &Url) -> Vec<(Url, usize)> {
    type VariantRank = (bool, bool, u64);
    let mut lines = text.lines().map(str::trim);
    let mut best: Option<(VariantRank, &str, Option<&str>)> = None;
    while let Some(line) = lines.next() {
        if line.starts_with("#EXT-X-STREAM-INF:")
            && let Some(uri) = lines.find(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let non_dv = !apple::is_dolby_vision_codecs(attribute(line, "CODECS"))
                && !apple::is_dolby_vision_codecs(attribute(line, "SUPPLEMENTAL-CODECS"));
            let sdr = apple::is_sdr_range(attribute(line, "VIDEO-RANGE"));
            let rate = attribute(line, "BANDWIDTH")
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let rank = (non_dv, sdr, rate);
            if best.is_none_or(|(top, ..)| rank > top) {
                best = Some((rank, uri, attribute(line, "AUDIO")));
            }
        }
    }
    let Some((_, video, group)) = best else {
        return Vec::new();
    };
    let audio = text
        .lines()
        .filter(|line| {
            line.starts_with("#EXT-X-MEDIA:")
                && attribute(line, "TYPE") == Some("AUDIO")
                && group.is_some()
                && attribute(line, "GROUP-ID") == group
        })
        .filter_map(|line| Some((line, attribute(line, "URI")?)))
        .max_by_key(|(line, _)| {
            (
                apple::is_english_language(attribute(line, "LANGUAGE")),
                !apple::is_audio_description(attribute(line, "CHARACTERISTICS")),
                attribute(line, "DEFAULT") == Some("YES"),
            )
        })
        .and_then(|(_, uri)| entry(base, uri));
    // Audio is small, so warm it before video can use up the byte limit.
    let audio = audio.map(|url| (url, WARM_AUDIO_BYTES));
    let video = entry(base, video).map(|url| (url, WARM_BYTES));
    audio.into_iter().chain(video).collect()
}

/// The initialisation section and the first media segment only, so warming
/// primes DNS/CDN edge/origin without downloading megabytes of segments.
fn first_segments(text: &str, base: &Url) -> Vec<(Url, Range)> {
    let bytes = |value: &str| {
        let (len, from) = value.split_once('@').unwrap_or((value, ""));
        let len = len.trim().parse::<u64>().ok().filter(|n| *n > 0)?;
        Some((from.trim().parse().unwrap_or(0), len))
    };
    let mut found = Vec::new();
    let mut range = None;
    for line in text.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = bytes(value);
        } else if line.starts_with("#EXT-X-MAP:") {
            if let Some(url) = attribute(line, "URI").and_then(|uri| entry(base, uri)) {
                let part = attribute(line, "BYTERANGE").and_then(bytes);
                found.push((url, part));
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some(url) = entry(base, line) {
                found.push((url, range.take()));
            }
            break;
        }
    }
    found
}

fn search_cuts(raw: &Value, film: &Film) -> Vec<Cut> {
    let mut seen: HashSet<_> = film
        .cuts
        .iter()
        .filter(|cut| cut.site == Site::Youtube)
        .map(|c| c.key.as_str())
        .collect();
    let mut hits = Vec::new();
    for e in raw["entries"].as_array().into_iter().flatten() {
        let Some(key) = e["id"].as_str() else {
            continue;
        };
        let title = e["title"].as_str().unwrap_or("");
        if !selection::valid_key(key)
            || !seen.insert(key)
            || selection::unwanted(title, e["description"].as_str().unwrap_or(""))
            || e["duration"]
                .as_f64()
                .is_some_and(|d| !(28.0..=330.0).contains(&d))
        {
            continue;
        }
        let low = title.to_lowercase();
        let score = 100 * u16::from(low.contains(&film.title.to_lowercase()))
            + 40 * u16::from(low.contains("trailer"))
            + 40 * u16::from(low.contains("official trailer"))
            + 25 * u16::from(low.contains(&film.release.year.to_string()));
        hits.push((
            selection::channel(e),
            score,
            Cut {
                site: Site::Youtube,
                key: key.into(),
                name: title.into(),
                advertised_height: 0,
            },
        ));
    }
    hits.sort_by_key(|(tier, score, _)| Reverse((*tier, *score)));
    hits.into_iter().map(|(_, _, cut)| cut).collect()
}

#[test]
fn search_excludes_tried_and_signed_cuts_and_prefers_studios() {
    let film = Film {
        tmdb: 1,
        release: Day::parse("2001-01-02").unwrap(),
        title: "Test".into(),
        poster: None,
        cuts: vec![Cut {
            site: Site::Youtube,
            key: "00000000000".into(),
            name: "Trailer".into(),
            advertised_height: 0,
        }],
    };
    let hits = search_cuts(
        &serde_json::json!({"entries":[
        {"id":"00000000000","title":"Test official trailer"},
        {"id":"11111111111","title":"Test official trailer ASL"},
        {"id":"22222222222","title":"Test official trailer","channel":"Movieclips"},
        {"id":"33333333333","title":"Test Trailer","channel":"Universal Pictures"}]}),
        &film,
    );
    assert_eq!(
        hits.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
        ["33333333333", "22222222222"]
    );
}

#[test]
fn retry_after_a_challenge_never_reuses_the_expired_stream() {
    let opening = Day::parse("2001-01-02").unwrap();
    let blocked = Arc::new(AtomicBool::new(false));
    let mut failed = Trailer::new(
        "Expired".into(),
        Media::Public {
            url: "https://play-edge.itunes.apple.com/expired.m3u8".into(),
            audio: None,
            headers: vec![],
        },
    );
    failed.retry = Some(Arc::new(Retry {
        film: Film {
            tmdb: 42,
            title: "Film".into(),
            release: opening,
            poster: None,
            cuts: vec![],
        },
        opening,
        region: "AU".into(),
        reel: true,
        blocked: blocked.clone(),
        skip_apple: true,
    }));
    // The prefetch encountered a sign-in challenge after the first trailer started.
    blocked.store(true, Ordering::Release);
    let mut queue = Queue::fixture([Ok(Trailer::fixture("Next"))]);
    queue.retry(failed, Arc::default(), Diagnostics::default());
    assert!(matches!(queue.wait(), Next::Play(video, false) if video.title == "Next"));
}

#[cfg(test)]
mod warm_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    type Reply = (u16, &'static str, Vec<u8>);

    /// Serves replies in order, returning each request head. A client may hang
    /// up as soon as it has read enough.
    fn serve(replies: Vec<Reply>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for (code, headers, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = String::new();
                let mut reader = BufReader::new(&mut stream);
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).unwrap(), 0);
                }
                heads.push(head.to_ascii_lowercase());
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} Mock\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
            heads
        });
        (address, worker)
    }

    fn head(media: &Media) -> Head {
        Head::new(media, Instant::now() + WARM_TIME, Arc::default()).unwrap()
    }

    fn private(url: String) -> Media {
        Media::Jellyfin(crate::jellyfin::LocalTrailer {
            url,
            authorization: "MediaBrowser Token=private".into(),
        })
    }

    #[test]
    fn jellyfin_warm_up_is_capped_and_never_follows_a_redirect_with_the_token() {
        const {
            assert!(WARM_BYTES <= 64 << 10);
            assert!(WARM_AUDIO_BYTES <= 16 << 10);
        }
        let (address, server) = serve(vec![(200, "", vec![0; WARM_BYTES + (1 << 20)])]);
        let media = private(format!("{address}/Videos/clip/stream?Static=true"));
        let mut job = head(&media);
        assert!(std::ptr::eq(job.client, warm_client().unwrap()));
        job.run(&media);
        assert_eq!(job.left, 0);
        let heads = server.join().unwrap();
        assert!(heads[0].contains("authorization: mediabrowser token=private"));
        assert!(heads[0].contains(&format!("range: bytes=0-{}", WARM_BYTES - 1)));

        let trap = TcpListener::bind("127.0.0.1:0").unwrap();
        trap.set_nonblocking(true).unwrap();
        let location: &'static str = Box::leak(
            format!("Location: http://{}/steal\r\n", trap.local_addr().unwrap()).into_boxed_str(),
        );
        let (address, server) = serve(vec![(302, location, vec![1; 64])]);
        let media = private(format!("{address}/Videos/clip/stream"));
        let mut job = head(&media);
        job.run(&media);
        assert_eq!(job.left, WARM_BYTES);
        assert_eq!(server.join().unwrap().len(), 1);
        assert!(trap.accept().is_err(), "the redirect target was contacted");
    }

    #[test]
    fn hls_warm_up_probes_only_first_segment_of_best_variant_and_soundtrack() {
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"hi\",LANGUAGE=\"fr\",DEFAULT=YES,URI=\"fr.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"hi\",NAME=\"A, B\",LANGUAGE=\"en\",URI=\"en.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=900,CODECS=\"avc1,mp4a\",AUDIO=\"lo\"\nlow.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=9000,CODECS=\"avc1,mp4a\",AUDIO=\"hi\"\nhigh.m3u8\n";
        let list = |name: &str| {
            format!("#EXTM3U\n#EXTINF:6,\n{name}1\n#EXTINF:6,\n{name}2\n#EXTINF:6,\n{name}3\n")
                .into_bytes()
        };
        let ok = |body: Vec<u8>| (200, "", body);
        let (address, server) = serve(vec![
            ok(master.into()),
            ok(list("a")),
            ok(vec![0; 10]),
            ok(list("v")),
            ok(vec![0; 10]),
        ]);
        let media = Media::Public {
            url: format!("{address}/clip/master.m3u8"),
            audio: None,
            headers: vec![("user-agent".into(), "Player".into())],
        };
        let mut job = head(&media);
        job.run(&media);
        // Playlist bytes do not consume the media probe budget; only the two 10-byte segment probes count.
        assert_eq!(job.left, WARM_BYTES - 20);
        let heads = server.join().unwrap();
        let paths: Vec<_> = heads
            .iter()
            .map(|head| head.split(' ').nth(1).unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "/clip/master.m3u8",
                "/clip/en.m3u8",
                "/clip/a1",
                "/clip/high.m3u8",
                "/clip/v1",
            ]
        );
        assert!(heads.iter().all(|head| head.contains("user-agent: player")
            && head.contains("accept-encoding: identity")
            && !head.contains("authorization")));
    }

    #[test]
    fn hls_entries_stay_with_the_provider_and_probe_stops_after_first_segment() {
        let base = Url::parse("https://play-edge.itunes.apple.com/a/list.m3u8").unwrap();
        assert!(entry(&base, "seg.m4s").is_some());
        assert!(entry(&base, "https://cdn.apple.com/seg.m4s").is_some());
        for bad in [
            "https://apple.com.invalid/seg",
            "http://cdn.apple.com/seg",
            "https://user@cdn.apple.com/seg",
            "https://cdn.apple.com:8443/seg",
            "https://rr1.googlevideo.com/seg",
            "http://127.0.0.1/seg",
            "file:///etc/hosts",
        ] {
            assert!(entry(&base, bad).is_none(), "{bad}");
        }
        let text = "#EXTM3U\n#EXT-X-MAP:URI=\"clip.mp4\",BYTERANGE=\"700@0\"\n\
            #EXTINF:5.5,\n#EXT-X-BYTERANGE:1000@700\nclip.mp4\n\
            #EXTINF:5.5,\n#EXT-X-BYTERANGE:2000\nclip.mp4\n\
            #EXTINF:5.5,\n#EXT-X-BYTERANGE:3000\nclip.mp4\n";
        let ranges: Vec<_> = first_segments(text, &base)
            .into_iter()
            .map(|(_, range)| range.unwrap())
            .collect();
        assert_eq!(ranges, [(0, 700), (700, 1000)]);
        assert!(first_segments("#EXTM3U\n#EXTINF:4,\nhttps://bad.invalid/a\n", &base).is_empty());
        let single = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nonly.m3u8\n";
        assert_eq!(renditions(single, &base)[0].1, WARM_BYTES);
    }

    #[test]
    fn a_stalled_warm_up_ends_as_soon_as_the_programme_is_cancelled() {
        // The backlog accepts the connection, but nothing ever answers.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let media = private(format!("http://{}/stream", listener.local_addr().unwrap()));
        let cancel = AtomicBool::new(false);
        let day = Day::parse("2024-01-01").unwrap();
        let screen = Screening {
            verification_required: Arc::default(),
            region: "AU",
            opening: day,
            until: day,
            deadline: Deadline::after(Duration::from_secs(30)),
            cancel: &cancel,
        };
        std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                let start = Instant::now();
                warm(&media, &screen);
                start.elapsed()
            });
            std::thread::sleep(Duration::from_millis(100));
            cancel.store(true, Ordering::Release);
            let waited = job.join().unwrap();
            assert!(waited < Duration::from_millis(1500), "{waited:?}");
        });
    }
}
