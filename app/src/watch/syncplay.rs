//! SyncPlay room state. Only poll_events and the command senders run on GPUI.
//! All blocking HTTP requests for the active room share one FIFO worker.
use crate::jellyfin::{
    Server,
    socket::{SocketEvent, SyncSocket},
    syncplay::{
        CommandKind, GroupState, GroupUpdate, PlayQueueUpdate, SyncPlayCommand, SyncPlayGroup,
        format_utc_millis, format_utc_now, utc_now_ms,
    },
};
use std::{
    collections::VecDeque,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct ClockSync {
    samples: VecDeque<(u64, i64)>,
    pub(crate) server_offset_ms: i64,
    rtt: u64,
}

impl ClockSync {
    /// local_utc_ms is sampled at receipt, server_utc_ms at transmission.
    pub(crate) fn observe_ping(&mut self, rtt_ms: u64, server_utc_ms: i64, local_utc_ms: i64) {
        let offset = server_utc_ms
            .saturating_sub(local_utc_ms)
            .saturating_add((rtt_ms / 2) as i64);
        if self.samples.len() == 5 {
            self.samples.pop_front();
        }
        self.samples.push_back((rtt_ms, offset));
        let (mut rtts, mut offsets): (Vec<_>, Vec<_>) = self.samples.iter().copied().unzip();
        rtts.sort_unstable();
        offsets.sort_unstable();
        let lo = (rtts.len() - 1) / 2;
        let hi = rtts.len() / 2;
        self.rtt = rtts[lo].midpoint(rtts[hi]);
        self.server_offset_ms = offsets[lo].midpoint(offsets[hi]);
    }
    pub(crate) fn server_now_ms(&self) -> i64 {
        utc_now_ms().saturating_add(self.server_offset_ms)
    }
    pub(crate) fn rtt_ms(&self) -> u64 {
        self.rtt
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum DriftAction {
    Hold,
    SetSpeed(f64),
    Seek(f64),
}

#[derive(Default)]
pub(crate) struct DriftController {
    speed: Option<f64>,
    last_seek: Option<Instant>,
}

impl DriftController {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
    pub(crate) fn update(
        &mut self,
        now: Instant,
        expected_secs: f64,
        current_secs: f64,
        is_direct_play: bool,
    ) -> DriftAction {
        let drift = expected_secs - current_secs;
        if !drift.is_finite() || expected_secs < 0. || current_secs < 0. {
            return DriftAction::Hold;
        }
        if drift.abs() > 0.5 {
            let cooldown = Duration::from_millis(if is_direct_play { 2500 } else { 8000 });
            if self
                .last_seek
                .is_some_and(|t| now.saturating_duration_since(t) < cooldown)
            {
                return DriftAction::Hold;
            }
            self.last_seek = Some(now);
            self.speed = None;
            return DriftAction::Seek(expected_secs);
        }
        let target = if drift.abs() < 0.08 {
            1.
        } else {
            (1. + drift * 0.1).clamp(0.95, 1.05)
        };
        if (target - self.speed.unwrap_or(1.)).abs() < 0.001 {
            return DriftAction::Hold;
        }
        self.speed = Some(target);
        DriftAction::SetSpeed(target)
    }
}

#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub(crate) enum IntermissionReady {
    #[default]
    Inactive,
    WaitingForMe {
        at: f64,
    },
    ReadyWaitingForGroup {
        at: f64,
    },
}
#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub(crate) enum TrailerHold {
    #[default]
    Inactive,
    PlayingTrailers,
    ReadyWaitingForGroup,
}

#[derive(Debug, PartialEq, Clone)]
pub(crate) struct PlaybackStatus {
    pub position_secs: f64,
    pub is_playing: bool,
    pub playlist_item_id: String,
    pub when_utc: String,
}

#[derive(Debug, PartialEq, Clone)]
pub(crate) enum SyncDirective {
    PlayAt {
        position_secs: f64,
        delay: Duration,
    },
    PauseAt(f64),
    Seek(f64),
    SetSpeed(f64),
    Stop,
    LoadItem {
        item_id: String,
        start_position_secs: f64,
        autoplay: bool,
    },
    EnterIntermission(f64),
    ResumeFromIntermission,
    Toast(String),
    GroupEnded(String),
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Called by the Watch Together screening integration"
    )
)]
pub(crate) fn group_intermission_at(
    chapters: &[(f64, String)],
    duration: f64,
    resume: f64,
) -> Option<f64> {
    if !duration.is_finite() || duration <= 0. || !resume.is_finite() || resume < 0. {
        return None;
    }
    let named = chapters
        .iter()
        .filter(|(at, name)| {
            *at > 0. && *at < duration && name.trim().eq_ignore_ascii_case("Intermission")
        })
        .map(|(at, _)| *at)
        .min_by(f64::total_cmp);
    let mid = duration / 2.;
    match named {
        Some(at) => (resume < at).then_some(at),
        None => (duration >= 7200. && resume < mid - 300.).then_some(mid),
    }
}

fn same_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || matches!((Uuid::parse_str(a),Uuid::parse_str(b)),(Ok(x),Ok(y)) if x==y)
}

type Job = Box<dyn FnOnce(&Server) -> Result<(), String> + Send>;
enum Request {
    Run(Job),
    SampleTime,
}
enum Reply {
    Failed(String),
    Sample { rtt: u64, server: i64, local: i64 },
}

fn worker(server: Server, requests: mpsc::Receiver<Request>, replies: mpsc::Sender<Reply>) {
    for request in requests {
        match request {
            Request::Run(job) => {
                if let Err(message) = job(&server) {
                    let _ = replies.send(Reply::Failed(message));
                }
            }
            Request::SampleTime => {
                let start = Instant::now();
                if let Ok(server) = server.syncplay_server_time() {
                    let local = utc_now_ms();
                    let rtt = start.elapsed().as_millis() as u64;
                    let _ = replies.send(Reply::Sample { rtt, server, local });
                }
            }
        }
    }
}

pub(crate) struct WatchTogether {
    pub(crate) server: Server,
    pub(crate) group: SyncPlayGroup,
    socket: SyncSocket,
    pub(crate) connected: bool,
    pub(crate) playlist_item_id: String,
    pub(crate) playing_item_id: Option<String>,
    expected_anchor: Option<(Instant, f64)>,
    scheduled_play: Option<(Instant, f64)>,
    pub(crate) clock: ClockSync,
    drift: DriftController,
    pub(crate) intermission: IntermissionReady,
    pub(crate) trailer_hold: TrailerHold,
    pub(crate) local_buffering: bool,
    last_ping: Instant,
    requests: mpsc::Sender<Request>,
    replies: mpsc::Receiver<Reply>,
    ended: bool,
    reconnecting: bool,
    intermission_done: bool,
    start_position: f64,
    last_command_ms: Option<i64>,
}

#[cfg_attr(
    not(test),
    allow(dead_code, reason = "Room controls pending integration with watch.rs")
)]
impl WatchTogether {
    pub(crate) fn connect(server: Server, group: SyncPlayGroup, socket: SyncSocket) -> Self {
        let (requests, rx) = mpsc::channel();
        let (tx, replies) = mpsc::channel();
        let room = Self {
            server,
            group,
            socket,
            connected: false,
            playlist_item_id: String::new(),
            playing_item_id: None,
            expected_anchor: None,
            scheduled_play: None,
            clock: ClockSync::default(),
            drift: DriftController::default(),
            intermission: IntermissionReady::Inactive,
            trailer_hold: TrailerHold::Inactive,
            local_buffering: false,
            last_ping: Instant::now(),
            requests,
            replies,
            ended: false,
            reconnecting: false,
            intermission_done: false,
            start_position: 0.,
            last_command_ms: None,
        };
        let client = room.server.clone();
        thread::spawn(move || worker(client, rx, tx));
        room
    }

    pub(crate) fn trailer_seed(&self, tmdb: u64) -> u64 {
        let id = &self.group.group_id;
        let canonical = Uuid::parse_str(id)
            .map(|u| u.simple().to_string())
            .unwrap_or_else(|_| id.clone());
        canonical
            .bytes()
            .chain(tmdb.to_le_bytes())
            .fold(0xcbf29ce484222325, |hash, b| {
                (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
            })
    }

    pub(crate) fn status_label(&self) -> String {
        if self.ended {
            "Group ended"
        } else if !self.connected {
            "Reconnecting…"
        } else if self.intermission != IntermissionReady::Inactive
            || self.trailer_hold != TrailerHold::Inactive
            || self.local_buffering
            || self.group.state == GroupState::Waiting
            || self.scheduled_play.is_some()
        {
            "Waiting for group…"
        } else {
            match self.group.state {
                GroupState::Idle => "In group",
                GroupState::Paused => "Paused",
                _ => "In sync",
            }
        }
        .into()
    }

    fn send(&self, job: impl FnOnce(&Server) -> Result<(), String> + Send + 'static) {
        if !self.ended {
            let _ = self.requests.send(Request::Run(Box::new(job)));
        }
    }
    pub(crate) fn pause(&self) {
        self.send(Server::syncplay_pause);
    }
    pub(crate) fn unpause(&self) {
        self.send(Server::syncplay_unpause);
    }
    pub(crate) fn seek(&self, position_secs: f64) {
        self.send(move |s| s.syncplay_seek(position_secs));
    }
    pub(crate) fn stop(&self) {
        self.send(Server::syncplay_stop);
    }
    pub(crate) fn next_item(&self) {
        let id = self.playlist_item_id.clone();
        self.send(move |s| s.syncplay_next_item(&id));
    }
    pub(crate) fn previous_item(&self) {
        let id = self.playlist_item_id.clone();
        self.send(move |s| s.syncplay_previous_item(&id));
    }
    pub(crate) fn set_new_queue(&self, items: Vec<String>, index: usize, start: f64) {
        self.send(move |s| s.syncplay_set_new_queue(&items, index, start));
    }
    pub(crate) fn leave(&mut self) {
        self.send(Server::syncplay_leave);
        self.end();
    }
    fn end(&mut self) {
        self.socket.close();
        self.ended = true;
        self.connected = false;
        self.clear_item();
    }

    fn status(&self, buffering: bool, pos: f64, playing: bool) -> Option<PlaybackStatus> {
        if self.playlist_item_id.is_empty() {
            return None;
        }
        let status = PlaybackStatus {
            position_secs: pos,
            is_playing: playing,
            playlist_item_id: self.playlist_item_id.clone(),
            when_utc: if self.clock.samples.is_empty() {
                format_utc_now()
            } else {
                format_utc_millis(self.clock.server_now_ms())
            },
        };
        let payload = status.clone();
        self.send(move |s| {
            let report = if buffering {
                Server::syncplay_buffering
            } else {
                Server::syncplay_ready
            };
            report(
                s,
                payload.position_secs,
                payload.is_playing,
                &payload.playlist_item_id,
                &payload.when_utc,
            )
        });
        Some(status)
    }

    /// Returns the Buffering payload already queued on the room worker.
    pub(crate) fn enter_intermission(&mut self, at: f64) -> Option<PlaybackStatus> {
        if self.ended
            || self.intermission_done
            || !at.is_finite()
            || at < 0.
            || self.trailer_hold != TrailerHold::Inactive
        {
            return None;
        }
        self.intermission = IntermissionReady::WaitingForMe { at };
        self.intermission_done = true;
        self.scheduled_play = None;
        self.expected_anchor = None;
        self.local_buffering = true;
        self.status(true, at, true)
    }
    /// Returns the Ready payload already queued on the room worker.
    pub(crate) fn mark_intermission_ready(&mut self) -> Option<PlaybackStatus> {
        if let IntermissionReady::WaitingForMe { at } = self.intermission {
            self.intermission = IntermissionReady::ReadyWaitingForGroup { at };
            self.local_buffering = false;
            return self.status(false, at, false);
        }
        None
    }
    pub(crate) fn begin_trailer_hold(&mut self) {
        if self.ended
            || self.trailer_hold != TrailerHold::Inactive
            || self.intermission != IntermissionReady::Inactive
        {
            return;
        }
        self.trailer_hold = TrailerHold::PlayingTrailers;
        if !self.local_buffering {
            self.status(true, self.start_position, false);
        }
        self.local_buffering = true;
        self.expected_anchor = None;
        self.scheduled_play = None;
    }
    pub(crate) fn mark_trailers_ready(&mut self) {
        if self.trailer_hold == TrailerHold::PlayingTrailers {
            self.trailer_hold = TrailerHold::ReadyWaitingForGroup;
            self.local_buffering = false;
            self.status(false, self.start_position, false);
        }
    }

    fn clear_item(&mut self) {
        self.playlist_item_id.clear();
        self.playing_item_id = None;
        self.expected_anchor = None;
        self.scheduled_play = None;
        self.intermission = IntermissionReady::Inactive;
        self.trailer_hold = TrailerHold::Inactive;
        self.intermission_done = false;
        self.local_buffering = false;
        self.start_position = 0.;
        self.last_command_ms = None;
        self.drift.reset();
    }

    fn reset_playback(&mut self, out: &mut Vec<SyncDirective>) {
        self.expected_anchor = None;
        self.scheduled_play = None;
        if self.drift.speed.unwrap_or(1.) != 1. {
            out.push(SyncDirective::SetSpeed(1.));
        }
        self.drift.reset();
    }

    fn queue(&mut self, queue: PlayQueueUpdate, out: &mut Vec<SyncDirective>) {
        let Some(item) = queue.playing_item_index.and_then(|i| queue.playlist.get(i)) else {
            self.reset_playback(out);
            self.clear_item();
            self.group.state = GroupState::Idle;
            out.push(SyncDirective::Stop);
            return;
        };
        if same_id(&self.playlist_item_id, &item.playlist_item_id)
            && self.playing_item_id.as_deref() == Some(&item.item_id)
        {
            return;
        }
        let pre_show =
            self.playing_item_id.is_none() && self.trailer_hold == TrailerHold::PlayingTrailers;
        self.reset_playback(out);
        self.clear_item();
        self.playlist_item_id = item.playlist_item_id.clone();
        self.playing_item_id = Some(item.item_id.clone());
        self.start_position = queue.start_position_secs;
        self.local_buffering = true;
        if pre_show {
            self.trailer_hold = TrailerHold::PlayingTrailers;
        }
        self.status(true, self.start_position, false);
        out.push(SyncDirective::LoadItem {
            item_id: item.item_id.clone(),
            start_position_secs: self.start_position,
            autoplay: queue.is_playing && !pre_show,
        });
    }

    fn update_group(&mut self, update: GroupUpdate, out: &mut Vec<SyncDirective>) {
        match update {
            GroupUpdate::GroupJoined(group) => {
                if same_id(&group.group_id, &self.group.group_id) {
                    self.group = group;
                }
            }
            GroupUpdate::UserJoined(user) => {
                if !self.group.participants.contains(&user) {
                    self.group.participants.push(user);
                }
            }
            GroupUpdate::UserLeft(user) => self.group.participants.retain(|u| u != &user),
            GroupUpdate::StateUpdate { state, .. } => {
                self.group.state = state;
                if matches!(
                    state,
                    GroupState::Idle | GroupState::Paused | GroupState::Waiting
                ) {
                    self.reset_playback(out);
                }
            }
            GroupUpdate::PlayQueue(q) => self.queue(q, out),
            GroupUpdate::GroupDoesNotExist
            | GroupUpdate::GroupLeft
            | GroupUpdate::NotInGroup
            | GroupUpdate::LibraryAccessDenied => {
                let message = if matches!(update, GroupUpdate::LibraryAccessDenied) {
                    "Jellyfin denied access to this library."
                } else {
                    "You’re no longer in the group."
                };
                self.reset_playback(out);
                self.end();
                out.push(SyncDirective::GroupEnded(message.into()));
            }
        }
    }

    fn command(&mut self, c: SyncPlayCommand, current: f64, out: &mut Vec<SyncDirective>) {
        if !same_id(&self.group.group_id, &c.group_id) {
            return;
        }
        if let Some(stamp) = c.emitted_at_ms {
            if self
                .last_command_ms
                .is_some_and(|previous| stamp < previous)
            {
                return;
            }
            self.last_command_ms = Some(stamp);
        }
        let pos = c.position_secs.unwrap_or(current);
        let was_playing = self.expected_anchor.is_some() || self.group.state == GroupState::Playing;
        self.reset_playback(out);
        match c.command {
            CommandKind::Stop => {
                self.clear_item();
                self.group.state = GroupState::Idle;
                out.push(SyncDirective::Stop);
            }
            CommandKind::Pause => {
                if self.group.state != GroupState::Waiting {
                    self.group.state = GroupState::Paused;
                }
                out.push(SyncDirective::PauseAt(pos));
            }
            CommandKind::Seek => {
                if was_playing {
                    self.expected_anchor = Some((Instant::now(), pos));
                }
                out.push(SyncDirective::Seek(pos));
            }
            CommandKind::Unpause => {
                // A start may already be in flight when the pre-show begins.
                // Reassert the hold until the feature is actually ready.
                if self.trailer_hold == TrailerHold::PlayingTrailers {
                    self.status(true, self.start_position, false);
                    return;
                }
                // A server unpause is authoritative, including a host override
                // while this member is still on the intermission screen.
                if self.intermission != IntermissionReady::Inactive {
                    self.intermission = IntermissionReady::Inactive;
                    out.push(SyncDirective::ResumeFromIntermission);
                }
                self.trailer_hold = TrailerHold::Inactive;
                self.local_buffering = false;
                self.group.state = GroupState::Playing;
                let now = self.clock.server_now_ms();
                let delta = c
                    .when_utc_ms
                    .unwrap_or(now)
                    .saturating_sub(now)
                    .clamp(-60_000, 60_000);
                let at = Instant::now() + Duration::from_millis(delta.max(0) as u64);
                let position = pos + (-delta).max(0) as f64 / 1000.;
                self.scheduled_play = Some((at, position));
            }
        }
    }

    fn event(&mut self, event: SocketEvent, current: f64, out: &mut Vec<SyncDirective>) {
        match event {
            SocketEvent::Connected => {
                self.connected = true;
                if self.reconnecting {
                    let group_id = self.group.group_id.clone();
                    self.send(move |s| s.syncplay_join(&group_id));
                    self.reconnecting = false;
                }
                self.sample_time();
            }
            SocketEvent::Disconnected(message) => {
                if !self.reconnecting {
                    out.push(SyncDirective::Toast(message));
                }
                self.connected = false;
                self.reconnecting = true;
                self.reset_playback(out);
            }
            SocketEvent::Command(c) => self.command(c, current, out),
            SocketEvent::GroupUpdate { group_id, update } => {
                if group_id
                    .as_ref()
                    .is_none_or(|id| same_id(id, &self.group.group_id))
                    || matches!(
                        update,
                        GroupUpdate::NotInGroup | GroupUpdate::GroupDoesNotExist
                    )
                {
                    self.update_group(update, out);
                }
            }
        }
    }

    fn sample_time(&mut self) {
        self.last_ping = Instant::now();
        let _ = self.requests.send(Request::SampleTime);
    }

    /// While a LoadItem directive is being resolved, pass current_buffering=true
    /// until the new player has loaded and can report its own buffering state.
    pub(crate) fn poll_events(
        &mut self,
        current_pos: f64,
        current_paused: bool,
        current_buffering: bool,
        is_direct_play: bool,
        intermission_at: Option<f64>,
    ) -> Vec<SyncDirective> {
        let mut out = Vec::new();
        if self.ended {
            return out;
        }
        let pos = if current_pos.is_finite() {
            current_pos.max(0.)
        } else {
            0.
        };
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                Reply::Failed(message) => out.push(SyncDirective::Toast(message)),
                Reply::Sample { rtt, server, local } => {
                    self.clock.observe_ping(rtt, server, local);
                    let median = self.clock.rtt_ms();
                    self.send(move |s| s.syncplay_ping(median));
                }
            }
        }
        // Limit work per GPUI tick even if the server floods the socket.
        for _ in 0..32 {
            let Some(event) = self.socket.try_recv() else {
                break;
            };
            self.event(event, pos, &mut out);
            if self.ended {
                return out;
            }
        }
        if !self.connected {
            return out;
        }
        if self.last_ping.elapsed() >= Duration::from_secs(10) {
            self.sample_time();
        }
        self.tick(
            pos,
            current_paused,
            current_buffering,
            is_direct_play,
            intermission_at,
            &mut out,
        );
        out
    }

    fn tick(
        &mut self,
        pos: f64,
        paused: bool,
        buffering: bool,
        direct: bool,
        intermission_at: Option<f64>,
        out: &mut Vec<SyncDirective>,
    ) {
        let now = Instant::now();
        // Keep the timer here so a later pause, stop or queue change cancels it.
        if let Some((at, start)) = self.scheduled_play {
            if now >= at {
                self.scheduled_play = None;
                self.expected_anchor = Some((at, start));
                out.push(SyncDirective::PlayAt {
                    position_secs: start + now.duration_since(at).as_secs_f64(),
                    delay: Duration::ZERO,
                });
            }
            return;
        }
        if self.intermission != IntermissionReady::Inactive
            || self.trailer_hold != TrailerHold::Inactive
        {
            if self.drift.speed.unwrap_or(1.) != 1. {
                self.reset_playback(out);
            }
            return;
        }
        if self.playlist_item_id.is_empty()
            || out.iter().any(|d| {
                matches!(
                    d,
                    SyncDirective::LoadItem { .. } | SyncDirective::Seek(_) | SyncDirective::Stop
                )
            })
        {
            return;
        }
        if !self.intermission_done
            && let Some(at) = intermission_at
            && at > 0.
            && ((!paused && !buffering && pos >= at && pos - at < 2.)
                || out
                    .iter()
                    .any(|d| matches!(d,SyncDirective::PauseAt(p) if (p-at).abs()<0.5)))
        {
            self.reset_playback(out);
            self.enter_intermission(at);
            out.push(SyncDirective::EnterIntermission(at));
            return;
        }
        if buffering != self.local_buffering {
            self.local_buffering = buffering;
            self.status(buffering, pos, !paused);
            if buffering {
                self.reset_playback(out);
            }
            return;
        }
        if paused || buffering || self.group.state != GroupState::Playing {
            return;
        }
        if let Some((at, start)) = self.expected_anchor {
            let expected = start + now.saturating_duration_since(at).as_secs_f64();
            let previous = self.drift.speed.unwrap_or(1.);
            match self.drift.update(now, expected, pos, direct) {
                DriftAction::Hold => {}
                DriftAction::SetSpeed(speed) => out.push(SyncDirective::SetSpeed(speed)),
                DriftAction::Seek(target) => {
                    if previous != 1. {
                        out.push(SyncDirective::SetSpeed(1.));
                    }
                    out.push(SyncDirective::Seek(target));
                }
            }
        }
    }
}

impl Drop for WatchTogether {
    fn drop(&mut self) {
        if !self.ended {
            self.leave();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::syncplay::{PlayQueueItem, mock_room_server, parse_utc_millis};
    use serde_json::Value;

    #[test]
    fn rolling_median_rejects_spikes_and_expires_samples() {
        let mut clock = ClockSync::default();
        for (rtt, offset) in [(10, 20), (20, 30), (30, 40), (40, 50), (5000, 9999)] {
            clock.observe_ping(rtt, 10000 + offset - rtt as i64 / 2, 10000);
        }
        assert_eq!(clock.rtt_ms(), 30);
        assert_eq!(clock.server_offset_ms, 40);
        clock.observe_ping(50, 10035, 10000);
        assert_eq!(clock.rtt_ms(), 40);
        assert_eq!(clock.server_offset_ms, 50);
        let mut negative = ClockSync::default();
        negative.observe_ping(100, 900, 1000);
        negative.observe_ping(200, 800, 1000);
        assert_eq!(negative.server_offset_ms, -75);
    }

    #[test]
    fn drift_deadband_bounded_speed_and_seek_cooldowns() {
        let now = Instant::now();
        for (direct, ms) in [(true, 2500), (false, 8000)] {
            let mut d = DriftController::default();
            assert_eq!(d.update(now, 0.079, 0., direct), DriftAction::Hold);
            assert_eq!(
                d.update(now, 0.08, 0., direct),
                DriftAction::SetSpeed(1.008)
            );
            assert_eq!(d.update(now, 1.5, 1., direct), DriftAction::SetSpeed(1.05));
            assert_eq!(d.update(now, 1., 1.5, direct), DriftAction::SetSpeed(0.95));
            assert_eq!(d.update(now, 1., 1., direct), DriftAction::SetSpeed(1.));
            assert_eq!(d.update(now, 1.501, 1., direct), DriftAction::Seek(1.501));
            assert_eq!(
                d.update(now + Duration::from_millis(ms - 1), 4., 1., direct),
                DriftAction::Hold
            );
            assert_eq!(
                d.update(now + Duration::from_millis(ms), 4., 1., direct),
                DriftAction::Seek(4.)
            );
            d.reset();
            assert_eq!(d.update(now, 4., 1., direct), DriftAction::Seek(4.));
            assert_eq!(d.update(now, f64::NAN, 0., direct), DriftAction::Hold);
        }
    }

    #[test]
    fn break_selection_is_consistent_and_skips_passed_chapters() {
        let chapters = [(3000., " Intermission ".into()), (1500., "Scene".into())];
        assert_eq!(group_intermission_at(&chapters, 6000., 0.), Some(3000.));
        assert_eq!(group_intermission_at(&chapters, 8000., 3100.), None);
        assert_eq!(group_intermission_at(&[], 7199., 0.), None);
        assert_eq!(group_intermission_at(&[], 7200., 3299.), Some(3600.));
        assert_eq!(group_intermission_at(&[], 7200., 3300.), None);
        assert_eq!(group_intermission_at(&[], f64::INFINITY, 0.), None);
    }

    type Requests = thread::JoinHandle<Vec<(String, Value)>>;
    fn room(count: usize) -> (WatchTogether, mpsc::SyncSender<SocketEvent>, Requests) {
        let (server, requests) = mock_room_server(count);
        let (socket, tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "room".into(),
            group_name: "Movie night".into(),
            state: GroupState::Playing,
            participants: vec![],
            last_updated_at: None,
        };
        let mut room = WatchTogether::connect(server, group, socket);
        room.connected = true;
        room.playlist_item_id = "playlist".into();
        room.playing_item_id = Some("item".into());
        (room, tx, requests)
    }

    fn cmd(command: CommandKind, when_utc_ms: Option<i64>) -> SocketEvent {
        SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            command,
            position_secs: Some(3600.),
            when_utc_ms,
            emitted_at_ms: None,
        })
    }

    fn check(requests: Requests, paths: &[&str]) {
        let r = requests.join().unwrap();
        assert_eq!(r.len(), paths.len() + 2);
        for ((head, body), path) in r[2..].iter().zip(paths) {
            assert!(head.starts_with(&format!("POST /base/SyncPlay/{path} ")));
            if matches!(*path, "Buffering" | "Ready") {
                assert!(parse_utc_millis(body["When"].as_str().unwrap()).is_some());
                assert_eq!(body["PlaylistItemId"], "playlist");
            }
        }
    }

    #[test]
    fn intermission_wait_ready_and_server_override() {
        for override_wait in [false, true] {
            let (mut room, tx, requests) = room(if override_wait { 2 } else { 3 });
            let at = 3600.;
            assert_eq!(
                room.poll_events(at, false, false, true, Some(at)),
                [SyncDirective::EnterIntermission(at)]
            );
            assert_eq!(room.intermission, IntermissionReady::WaitingForMe { at });
            assert!(room.poll_events(at, true, false, true, Some(at)).is_empty());
            if !override_wait {
                let ready = room.mark_intermission_ready().unwrap();
                assert_eq!(ready.position_secs, at);
                assert!(!ready.is_playing);
                assert_eq!(ready.playlist_item_id, "playlist");
                assert!(room.mark_intermission_ready().is_none());
                assert_eq!(
                    room.intermission,
                    IntermissionReady::ReadyWaitingForGroup { at }
                );
                assert_eq!(room.status_label(), "Waiting for group…");
            }
            tx.send(cmd(CommandKind::Unpause, None)).unwrap();
            let out = room.poll_events(at, true, false, true, Some(at));
            assert!(matches!(
                out.as_slice(),
                [
                    SyncDirective::ResumeFromIntermission,
                    SyncDirective::PlayAt { .. }
                ]
            ));
            assert_eq!(room.intermission, IntermissionReady::Inactive);
            assert!(
                room.poll_events(at, false, false, true, Some(at))
                    .is_empty()
            );
            room.leave();
            check(
                requests,
                if override_wait {
                    &["Buffering", "Leave"]
                } else {
                    &["Buffering", "Ready", "Leave"]
                },
            );
        }
    }

    #[test]
    fn trailer_hold_and_ordered_commands() {
        let (mut room, tx, requests) = room(11);
        assert_eq!(room.server.id, "main:me");
        room.set_new_queue(vec!["item".into()], 0, 0.);
        room.begin_trailer_hold();
        room.begin_trailer_hold();
        assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        room.mark_trailers_ready();
        room.mark_trailers_ready();
        assert_eq!(room.trailer_hold, TrailerHold::ReadyWaitingForGroup);
        tx.send(cmd(CommandKind::Unpause, None)).unwrap();
        assert!(matches!(
            room.poll_events(0., true, false, true, None).as_slice(),
            [SyncDirective::PlayAt { .. }]
        ));
        assert_eq!(room.trailer_hold, TrailerHold::Inactive);
        room.pause();
        room.seek(1.);
        room.unpause();
        room.next_item();
        room.previous_item();
        room.stop();
        room.pause();
        drop(room);
        check(
            requests,
            &[
                "SetNewQueue",
                "Buffering",
                "Ready",
                "Pause",
                "Seek",
                "Unpause",
                "NextItem",
                "PreviousItem",
                "Stop",
                "Pause",
                "Leave",
            ],
        );
    }

    #[test]
    fn deterministic_trailer_seed_and_cancel_scheduled_start() {
        let (mut room, tx, requests) = room(1);
        let seed = room.trailer_seed(12);
        assert_eq!(seed, room.trailer_seed(12));
        assert_ne!(seed, room.trailer_seed(13));
        room.group.group_id = "another".into();
        assert_ne!(seed, room.trailer_seed(12));
        tx.send(cmd(CommandKind::Stop, None)).unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        room.group.group_id = "room".into();
        tx.send(cmd(CommandKind::Unpause, Some(utc_now_ms() + 5000)))
            .unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert!(room.scheduled_play.is_some());
        tx.send(cmd(CommandKind::Pause, None)).unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::PauseAt(3600.)]
        );
        assert!(room.scheduled_play.is_none());
        assert_eq!(room.status_label(), "Paused");
        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn queue_change_reports_buffering_and_ready_once_then_ends() {
        let (mut room, tx, requests) = room(2);
        room.playlist_item_id.clear();
        let queue = PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: "new".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 15.,
            is_playing: false,
        };
        let emit = |update| {
            tx.send(SocketEvent::GroupUpdate {
                group_id: Some("room".into()),
                update,
            })
            .unwrap()
        };
        emit(GroupUpdate::PlayQueue(queue.clone()));
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::LoadItem {
                item_id: "new".into(),
                start_position_secs: 15.,
                autoplay: false
            }]
        );
        emit(GroupUpdate::PlayQueue(queue));
        assert!(room.poll_events(15., true, true, true, None).is_empty());
        assert!(room.poll_events(15., true, false, true, None).is_empty());
        emit(GroupUpdate::GroupLeft);
        assert!(matches!(
            room.poll_events(15., true, false, true, None).as_slice(),
            [SyncDirective::GroupEnded(_)]
        ));
        drop(room);
        check(requests, &["Buffering", "Ready"]);
    }
}
