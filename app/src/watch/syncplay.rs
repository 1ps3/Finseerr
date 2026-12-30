//! SyncPlay room state. Only poll_events and the command senders run on GPUI.
//! All blocking HTTP requests for the active room share one FIFO worker.
use crate::jellyfin::{
    Server,
    socket::{SocketEvent, SyncSocket},
    syncplay::{
        CommandKind, GroupState, GroupUpdate, PlayQueueUpdate, SyncPlayCommand, SyncPlayGroup,
        format_utc_millis, utc_now_ms,
    },
};
use crate::preferences::SyncPlaySettings;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct ClockSync {
    samples: VecDeque<(u64, i64)>,
    pub(crate) server_offset_ms: i64,
    extra_offset_ms: i32,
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
        utc_now_ms()
            .saturating_add(self.server_offset_ms)
            .saturating_add(i64::from(self.extra_offset_ms))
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
    speed_until: Option<Instant>,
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
        settings: SyncPlaySettings,
    ) -> DriftAction {
        if let Some(until) = self.speed_until {
            if now < until && settings.correction && settings.speed_to_sync {
                return DriftAction::Hold;
            }
            self.speed_until = None;
            return DriftAction::SetSpeed(1.);
        }
        let drift = (expected_secs - current_secs) * 1000.;
        if !settings.correction || !drift.is_finite() || expected_secs < 0. || current_secs < 0. {
            return DriftAction::Hold;
        }
        let delay = drift.abs().round();
        let cooldown = Duration::from_millis(if is_direct_play { 2500 } else { 8000 });
        if delay == 0.
            || self
                .last_seek
                .is_some_and(|t| now.saturating_duration_since(t) < cooldown)
        {
            return DriftAction::Hold;
        }
        if settings.speed_to_sync
            && delay >= f64::from(settings.speed_min_ms)
            && delay < f64::from(settings.speed_max_ms)
        {
            // Use one timed correction. Recomputing the rate on every UI poll
            // stretches the correction indefinitely, especially on a paused frame.
            let duration = settings.speed_duration_ms.max(1);
            let speed = (1. + drift / f64::from(duration)).clamp(0.25, 3.);
            self.speed_until = Some(now + Duration::from_millis(duration as u64));
            return DriftAction::SetSpeed(speed);
        }
        if settings.skip_to_sync && delay >= f64::from(settings.skip_min_ms) {
            self.last_seek = Some(now);
            return DriftAction::Seek(expected_secs);
        }
        DriftAction::Hold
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
    DriftSeek(f64),
    SetSpeed(f64),
    Stop,
    LoadItem {
        item_id: String,
        start_position_secs: f64,
        autoplay: bool,
    },
    FinishPreShow,
    EnterIntermission(f64),
    ResumeFromIntermission,
    Toast(String),
    GroupEnded(String),
}

/// Non-zero start position sent in SetNewQueue when the host starts a movie at 0:00
/// without Cinema Mode, instructing guests to skip their local Cinema pre-show
/// while normalizing actual playback start back to 0.0 s.
pub(crate) const SKIP_CINEMA_SENTINEL_SECS: f64 = 0.001;

pub(crate) fn is_skip_cinema_sentinel(start_position_secs: f64) -> bool {
    start_position_secs > 0. && start_position_secs <= 0.01
}

pub(super) fn same_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || matches!((Uuid::parse_str(a),Uuid::parse_str(b)),(Ok(x),Ok(y)) if x==y)
}

type Job = Box<dyn FnOnce(&Server) -> Result<(), String> + Send>;
enum Request {
    Run(Job),
    SampleTime,
    RefreshGroup(String, u64),
    Rejoin(String),
    Leave,
}
enum Reply {
    Failed(String),
    RejoinFailed(String),
    Sample { rtt: u64, server: i64, local: i64 },
    GroupState { state: GroupState, generation: u64 },
}

#[derive(Default)]
struct WorkerFlags {
    cancelled: AtomicBool,
    ping_in_flight: AtomicBool,
}

fn worker(
    server: Server,
    requests: mpsc::Receiver<Request>,
    replies: mpsc::Sender<Reply>,
    flags: Arc<WorkerFlags>,
) {
    for request in requests {
        if flags.cancelled.load(Ordering::Acquire) && !matches!(request, Request::Leave) {
            continue;
        }
        match request {
            Request::Leave => {
                let _ = server.syncplay_leave();
                break;
            }
            Request::Rejoin(id) => {
                if let Err(message) = server.syncplay_join(&id) {
                    let _ = replies.send(Reply::RejoinFailed(message));
                }
            }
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
                flags.ping_in_flight.store(false, Ordering::Release);
            }
            Request::RefreshGroup(group_id, generation) => {
                if let Ok(groups) = server.syncplay_list()
                    && let Some(group) =
                        groups.into_iter().find(|g| same_id(&g.group_id, &group_id))
                {
                    let _ = replies.send(Reply::GroupState {
                        state: group.state,
                        generation,
                    });
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SeekWait {
    Player {
        target: f64,
        since: Instant,
    },
    Group {
        position: f64,
        retry_at: Option<Instant>,
    },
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
    seek_wait: Option<SeekWait>,
    pub(crate) clock: ClockSync,
    settings: SyncPlaySettings,
    drift: DriftController,
    pub(crate) intermission: IntermissionReady,
    pub(crate) trailer_hold: TrailerHold,
    pub(crate) local_buffering: bool,
    last_ping: Instant,
    requests: mpsc::Sender<Request>,
    replies: mpsc::Receiver<Reply>,
    worker_flags: Arc<WorkerFlags>,
    ended: bool,
    reconnecting: bool,
    rejoining: bool,
    force_queue_reconcile: bool,
    state_changed: bool,
    intermission_done: bool,
    start_position: f64,
    last_command_ms: Option<i64>,
    pending_break_pause: Option<(f64, Instant)>,
    pub(crate) initiated_trailer_pause_item: Option<String>,
    pub(crate) paused_for_trailers: bool,
    pub(crate) trailer_start_requested: bool,
    last_pause_pos: Option<f64>,
    ready_reconcile_at: Option<Instant>,
    authoritative_unpause: bool,
    play_seek_deferred: bool,
    seek_failed: bool,
    fresh_screening: bool,
    state_generation: u64,
    last_queue_skip_cinema: bool,
}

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
            seek_wait: None,
            clock: ClockSync::default(),
            settings: SyncPlaySettings::default(),
            drift: DriftController::default(),
            intermission: IntermissionReady::Inactive,
            trailer_hold: TrailerHold::Inactive,
            local_buffering: false,
            last_ping: Instant::now(),
            requests,
            replies,
            worker_flags: Arc::default(),
            ended: false,
            reconnecting: false,
            rejoining: false,
            force_queue_reconcile: false,
            state_changed: false,
            intermission_done: false,
            start_position: 0.,
            last_command_ms: None,
            pending_break_pause: None,
            initiated_trailer_pause_item: None,
            paused_for_trailers: false,
            trailer_start_requested: false,
            last_pause_pos: None,
            ready_reconcile_at: None,
            authoritative_unpause: false,
            play_seek_deferred: false,
            seek_failed: false,
            fresh_screening: false,
            state_generation: 0,
            last_queue_skip_cinema: false,
        };
        let client = room.server.clone();
        let flags = room.worker_flags.clone();
        thread::spawn(move || worker(client, rx, tx, flags));
        room
    }

    pub(crate) fn set_settings(&mut self, settings: SyncPlaySettings) {
        let shift_ms = i64::from(settings.extra_offset_ms) - i64::from(self.clock.extra_offset_ms);
        if let Some((_, start)) = &mut self.expected_anchor {
            *start += shift_ms as f64 / 1000.;
        }
        if let Some((at, _)) = &mut self.scheduled_play {
            let shift = Duration::from_millis(shift_ms.unsigned_abs());
            *at = if shift_ms < 0 {
                *at + shift
            } else {
                *at - shift
            };
        }
        self.clock.extra_offset_ms = settings.extra_offset_ms;
        self.settings = settings;
        if self.drift.speed_until.is_some() {
            self.drift.speed_until = Some(Instant::now());
        }
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "Consumed by the room poller"))]
    pub(crate) fn take_state_changed(&mut self) -> bool {
        std::mem::take(&mut self.state_changed)
    }

    pub(crate) fn is_holding_playback(&self) -> bool {
        !self.connected
            || self.trailer_hold != TrailerHold::Inactive
            || self.intermission != IntermissionReady::Inactive
            || self.seek_wait.is_some()
            || self.scheduled_play.is_some()
            || self.group.state != GroupState::Playing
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

    pub(super) fn sync_status(&self) -> Option<&'static str> {
        if !self.connected || self.playlist_item_id.is_empty() {
            None
        } else if self.trailer_hold == TrailerHold::ReadyWaitingForGroup {
            Some(if self.trailer_start_requested {
                "Starting when everyone’s ready…"
            } else {
                "Waiting for the group…"
            })
        } else if matches!(self.seek_wait, Some(SeekWait::Player { .. })) {
            Some("Seeking…")
        } else if self.scheduled_play.is_some() {
            Some("Syncing…")
        } else if self.group.state == GroupState::Waiting || self.seek_wait.is_some() {
            Some("Waiting for group…")
        } else {
            None
        }
    }

    /// Status headline and primary CTA label for the always-visible feature waiting
    /// overlay shown once this member finishes trailers/curtains.
    pub(crate) fn trailer_waiting_banner(&self) -> Option<(&'static str, &'static str)> {
        if !self.connected
            || self.playlist_item_id.is_empty()
            || self.trailer_hold != TrailerHold::ReadyWaitingForGroup
        {
            return None;
        }
        if self.trailer_start_requested {
            Some(("Starting when everyone’s ready…", "Start now anyway"))
        } else {
            Some(("Ready for the feature", "Start movie for everyone"))
        }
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
    #[cfg_attr(not(test), allow(dead_code, reason = "No group stop control yet"))]
    pub(crate) fn stop(&self) {
        self.send(Server::syncplay_stop);
    }
    #[cfg_attr(not(test), allow(dead_code, reason = "No group queue controls yet"))]
    pub(crate) fn next_item(&self) {
        let id = self.playlist_item_id.clone();
        self.send(move |s| s.syncplay_next_item(&id));
    }
    #[cfg_attr(not(test), allow(dead_code, reason = "No group queue controls yet"))]
    pub(crate) fn previous_item(&self) {
        let id = self.playlist_item_id.clone();
        self.send(move |s| s.syncplay_previous_item(&id));
    }
    pub(crate) fn set_new_queue(&mut self, items: Vec<String>, index: usize, start: f64) {
        self.initiated_trailer_pause_item = None;
        self.send(move |s| s.syncplay_set_new_queue(&items, index, start));
    }
    /// Host-only queue launch for a multi-minute Cinema trailer programme.
    /// Sends a pre-queue Pause only when the group is currently Playing (preventing
    /// Jellyfin's PositionTicks += elapsed drift on a second film without triggering
    /// Idle -> Stop), then queues the new item and arms a post-PlayQueue group Pause.
    pub(crate) fn queue_with_trailer_hold(&mut self, items: Vec<String>, index: usize, start: f64) {
        self.initiated_trailer_pause_item = items.get(index).cloned();
        if self.group.state == GroupState::Playing {
            self.pause();
        }
        self.send(move |s| s.syncplay_set_new_queue(&items, index, start));
    }
    pub(crate) fn leave(&mut self) {
        self.end();
    }
    fn end(&mut self) {
        if self.ended {
            return;
        }
        self.worker_flags.cancelled.store(true, Ordering::Release);
        let _ = self.requests.send(Request::Leave);
        self.socket.close();
        self.ended = true;
        self.connected = false;
        self.state_changed = true;
        self.initiated_trailer_pause_item = None;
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
            when_utc: format_utc_millis(self.clock.server_now_ms()),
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

    /// Initiator entry into Ice Cream Break: sends persistent group `Pause`
    /// (avoiding Jellyfin v12.4+'s 30 s Buffering timeout and IgnoreBuffering).
    pub(crate) fn enter_intermission(&mut self, at: f64) -> bool {
        if self.ended
            || self.intermission_done
            || !at.is_finite()
            || at < 0.
            || self.trailer_hold != TrailerHold::Inactive
            || self.playlist_item_id.is_empty()
        {
            return false;
        }
        self.intermission = IntermissionReady::WaitingForMe { at };
        self.intermission_done = true;
        self.state_changed = true;
        self.scheduled_play = None;
        self.expected_anchor = None;
        self.local_buffering = false;
        self.pending_break_pause = None;
        self.pause();
        true
    }

    /// Peer entry into Ice Cream Break after receiving a remote `Pause` near `at`.
    /// Does NOT send a second `Pause`.
    pub(crate) fn enter_intermission_from_peer(&mut self, at: f64) -> bool {
        if self.ended
            || self.intermission_done
            || !at.is_finite()
            || at < 0.
            || self.trailer_hold != TrailerHold::Inactive
            || self.playlist_item_id.is_empty()
        {
            return false;
        }
        self.intermission = IntermissionReady::WaitingForMe { at };
        self.intermission_done = true;
        self.state_changed = true;
        self.scheduled_play = None;
        self.expected_anchor = None;
        self.local_buffering = false;
        self.pending_break_pause = None;
        true
    }

    /// Resumes the group from Ice Cream Break ("Resume for everyone").
    /// Sends `Ready` as well when the group is in `Waiting` (e.g. mixed with an older peer).
    pub(crate) fn resume_from_intermission(&mut self, pos: f64) {
        if self.ended
            || self.trailer_hold != TrailerHold::Inactive
            || self.playlist_item_id.is_empty()
        {
            return;
        }
        let at = match self.intermission {
            IntermissionReady::WaitingForMe { at }
            | IntermissionReady::ReadyWaitingForGroup { at } => at,
            IntermissionReady::Inactive if pos.is_finite() && pos >= 0. => pos,
            IntermissionReady::Inactive => return,
        };
        self.intermission = IntermissionReady::ReadyWaitingForGroup { at };
        self.intermission_done = true;
        self.expected_anchor = None;
        self.scheduled_play = None;
        self.seek_wait = None;
        self.local_buffering = false;
        self.state_changed = true;
        if self.group.state == GroupState::Waiting {
            self.status(false, at, false);
        }
        self.unpause();
    }

    pub(crate) fn has_authoritative_start(&self) -> bool {
        self.authoritative_unpause
            || self.scheduled_play.is_some()
            || self.expected_anchor.is_some()
    }

    pub(crate) fn begin_trailer_hold(&mut self) {
        if self.ended
            || self.trailer_hold != TrailerHold::Inactive
            || self.intermission != IntermissionReady::Inactive
            || self.has_authoritative_start()
        {
            return;
        }
        // Preserve any same-poll Seek target that arrived after a queue restart
        // before the UI re-asserted the pre-show hold.
        if let Some(SeekWait::Player { target, .. }) = self.seek_wait.take() {
            self.start_position = target;
        }
        self.trailer_hold = TrailerHold::PlayingTrailers;
        self.state_changed = true;
        if self.group.state == GroupState::Paused || self.last_pause_pos.is_some() {
            self.paused_for_trailers = true;
        }
        if !self.local_buffering && !self.paused_for_trailers {
            self.status(true, self.start_position, false);
        }
        self.local_buffering = !self.paused_for_trailers;
        self.expected_anchor = None;
        self.scheduled_play = None;
    }

    /// Updates the deferred feature target when a Seek arrives during pre-show
    /// trailers so `finish_trailers_or_seek` seeks to `target` once trailers end.
    pub(crate) fn set_pre_show_seek_target(&mut self, target: f64) {
        if self.ended || !target.is_finite() || target < 0. {
            return;
        }
        self.start_position = target;
        self.state_changed = true;
        if self.trailer_hold == TrailerHold::PlayingTrailers {
            self.seek_wait = None;
            if !self.paused_for_trailers {
                self.status(true, target, false);
            }
        }
    }

    pub(crate) fn mark_trailers_ready(&mut self) {
        if self.trailer_hold == TrailerHold::PlayingTrailers {
            self.trailer_hold = TrailerHold::ReadyWaitingForGroup;
            self.state_generation = self.state_generation.wrapping_add(1);
            self.state_changed = true;
            self.seek_wait = None;
            self.seek_failed = false;
            self.local_buffering = false;
            self.status(false, self.start_position, false);
            if !matches!(self.group.state, GroupState::Paused | GroupState::Playing) {
                self.ready_reconcile_at = Some(Instant::now() + Duration::from_millis(1500));
            }
        }
    }

    /// Completes trailer hold when the feature player is ready. If the group sought
    /// to another position while trailers were playing, arms a confirmed seek wait
    /// and returns that target instead of sending a premature `Ready`.
    pub(crate) fn finish_trailers_or_seek(&mut self, current_pos: f64) -> Option<f64> {
        if self.trailer_hold != TrailerHold::PlayingTrailers {
            return None;
        }
        if (current_pos - self.start_position).abs() > 0.5 {
            self.trailer_hold = TrailerHold::ReadyWaitingForGroup;
            self.state_generation = self.state_generation.wrapping_add(1);
            self.state_changed = true;
            self.seek_wait = Some(SeekWait::Player {
                target: self.start_position,
                since: Instant::now(),
            });
            self.local_buffering = true;
            self.ready_reconcile_at = None;
            return Some(self.start_position);
        }
        self.mark_trailers_ready();
        None
    }

    /// Records a failed synchronized seek so neither the 6-second keyframe
    /// fallback, the next unbuffered tick, nor a same-position reconnect can
    /// report false readiness at an unreached target. Ordinary manual quality or
    /// drift switches (where no `seek_wait` is pending) keep `local_buffering`
    /// intact so the next unbuffered tick sends `Ready` and unblocks the group.
    pub(crate) fn abort_seek_wait(&mut self) {
        // Clear any pending peer-break pause candidate tied to the aborted seek so
        // releasing the transcode guard cannot reinterpret it as a delayed peer break.
        self.pending_break_pause = None;
        if matches!(self.seek_wait, Some(SeekWait::Player { .. })) {
            self.seek_wait = None;
            self.seek_failed = true;
            self.local_buffering = false;
            self.ready_reconcile_at = None;
            self.state_changed = true;
        }
    }

    /// Marks a failed SyncPlay-guarded transcode relocation (such as `PlayAt` or
    /// `DriftSeek` where no `SeekWait::Player` was armed) so the pre-tick room poll
    /// cannot initiate a false intermission on the stale stream position, without
    /// altering `local_buffering`.
    pub(crate) fn mark_seek_failed(&mut self) {
        self.seek_failed = true;
    }

    /// Tracks player confirmation for an already-loaded `LoadItem` or `PauseAt`
    /// reconciliation seek so readiness is not reported before the player reaches
    /// `target` (or if it fails), without overwriting a newer same-poll `Seek`,
    /// resurrecting a wait already cleared by a newer `Unpause`, or arming a
    /// wait during an active intermission or trailer pre-show.
    pub(crate) fn expect_seek_confirmation(&mut self, target: f64) {
        if self.ended
            || self.playlist_item_id.is_empty()
            || self.seek_wait.is_some()
            || self.scheduled_play.is_some()
            || self.expected_anchor.is_some()
            || self.intermission != IntermissionReady::Inactive
            || self.trailer_hold == TrailerHold::PlayingTrailers
        {
            return;
        }
        self.seek_failed = false;
        self.seek_wait = Some(SeekWait::Player {
            target,
            since: Instant::now(),
        });
        self.local_buffering = true;
        self.state_changed = true;
    }

    pub(crate) fn has_pending_seek_wait(&self) -> bool {
        self.seek_wait.is_some()
    }

    pub(crate) fn has_expected_anchor(&self) -> bool {
        self.expected_anchor.is_some()
    }

    #[cfg(test)]
    pub(crate) fn clear_seek_wait_for_test(&mut self) {
        self.seek_wait = None;
    }

    #[cfg(test)]
    pub(crate) fn seek_wait_target(&self) -> Option<f64> {
        match self.seek_wait {
            Some(SeekWait::Player { target, .. }) => Some(target),
            Some(SeekWait::Group { position, .. }) => Some(position),
            None => None,
        }
    }

    pub(crate) fn has_scheduled_play(&self) -> bool {
        self.scheduled_play.is_some()
    }

    pub(crate) fn scheduled_play_position(&self) -> Option<f64> {
        self.scheduled_play.map(|(_, pos)| pos)
    }

    pub(crate) fn take_fresh_screening(&mut self) -> bool {
        std::mem::take(&mut self.fresh_screening)
    }

    #[cfg(test)]
    pub(crate) fn force_reconcile_for_test(&mut self) {
        self.force_queue_reconcile = true;
    }

    pub(crate) fn can_defer_play_for_seek(&self) -> bool {
        !self.play_seek_deferred
    }

    /// Re-arms `scheduled_play` once per `Unpause` when a `PlayAt` arrives before
    /// duration is known and must wait for a deferred seek to settle.
    pub(crate) fn defer_play_for_seek(&mut self, target: f64) {
        if self.play_seek_deferred {
            return;
        }
        self.play_seek_deferred = true;
        self.scheduled_play = self
            .expected_anchor
            .take()
            .or_else(|| Some((Instant::now(), target)));
        self.state_changed = true;
    }

    /// Clears `scheduled_play` only when it was re-armed by `defer_play_for_seek`,
    /// preserving any newer authoritative `Unpause` that has not fired yet.
    pub(crate) fn clear_deferred_play(&mut self) {
        if self.play_seek_deferred && self.scheduled_play.take().is_some() {
            self.state_changed = true;
        }
    }

    pub(crate) fn start_feature_for_group(&mut self) {
        if self.ended || self.playlist_item_id.is_empty() {
            return;
        }
        if let Some(pause_pos) = self.last_pause_pos.take()
            && (pause_pos - self.start_position).abs() > 0.5
        {
            self.seek(self.start_position);
        }
        self.trailer_start_requested = true;
        self.state_generation = self.state_generation.wrapping_add(1);
        self.state_changed = true;
        self.unpause();
    }

    pub(crate) fn clear_trailer_hold(&mut self) {
        if self.trailer_hold != TrailerHold::Inactive {
            self.trailer_hold = TrailerHold::Inactive;
            self.paused_for_trailers = false;
            self.trailer_start_requested = false;
            self.ready_reconcile_at = None;
            self.state_changed = true;
            self.local_buffering = true;
        }
    }
    pub(crate) fn set_ignore_wait(&self, ignore: bool) {
        self.send(move |s| s.syncplay_set_ignore_wait(ignore));
    }

    fn clear_item(&mut self) {
        self.playlist_item_id.clear();
        self.playing_item_id = None;
        self.expected_anchor = None;
        self.scheduled_play = None;
        self.seek_wait = None;
        self.intermission = IntermissionReady::Inactive;
        self.trailer_hold = TrailerHold::Inactive;
        self.intermission_done = false;
        self.local_buffering = false;
        self.start_position = 0.;
        self.last_command_ms = None;
        self.pending_break_pause = None;
        self.paused_for_trailers = false;
        self.trailer_start_requested = false;
        self.last_pause_pos = None;
        self.ready_reconcile_at = None;
        self.authoritative_unpause = false;
        self.play_seek_deferred = false;
        self.seek_failed = false;
        self.fresh_screening = false;
        self.last_queue_skip_cinema = false;
        self.state_generation = self.state_generation.wrapping_add(1);
        self.drift.reset();
    }

    fn reset_playback(&mut self, out: &mut Vec<SyncDirective>) {
        self.expected_anchor = None;
        self.scheduled_play = None;
        if self.drift.speed_until.is_some() {
            out.push(SyncDirective::SetSpeed(1.));
        }
        self.drift.reset();
    }

    fn queue(&mut self, queue: PlayQueueUpdate, out: &mut Vec<SyncDirective>) {
        let reconcile = std::mem::take(&mut self.force_queue_reconcile);
        self.pending_break_pause = None;
        let Some(item) = queue.playing_item_index.and_then(|i| queue.playlist.get(i)) else {
            let had_item = !self.playlist_item_id.is_empty() || self.playing_item_id.is_some();
            self.reset_playback(out);
            self.clear_item();
            self.group.state = GroupState::Idle;
            if had_item {
                self.initiated_trailer_pause_item = None;
                out.push(SyncDirective::Stop);
            }
            return;
        };
        let raw_start = queue.start_position_secs;
        let skip_cinema = is_skip_cinema_sentinel(raw_start);
        let normalized_start = if skip_cinema { 0. } else { raw_start };
        let initiate_trailer_pause = self
            .initiated_trailer_pause_item
            .as_deref()
            .is_some_and(|id| same_id(id, &item.item_id));
        let unchanged = same_id(&self.playlist_item_id, &item.playlist_item_id)
            && self
                .playing_item_id
                .as_deref()
                .is_some_and(|id| same_id(id, &item.item_id));
        let restart = initiate_trailer_pause
            || (!reconcile
                && (matches!(
                    queue.reason.as_str(),
                    "SetCurrentItem" | "NextItem" | "PreviousItem"
                ) || (queue.reason == "NewPlaylist"
                    && ((normalized_start - self.start_position).abs() > 0.5
                        || skip_cinema != self.last_queue_skip_cinema))));
        if unchanged && !reconcile && !restart {
            return;
        }
        let previous_seek_wait = self.seek_wait;
        let previous_start = self.start_position;
        self.seek_wait = None;
        self.reset_playback(out);
        if !unchanged || restart {
            // Do not carry a prior item's or prior run's trailer hold / readiness
            // generation across a different item or an explicit queue restart.
            self.clear_item();
            self.fresh_screening = true;
            self.playlist_item_id = item.playlist_item_id.clone();
            self.playing_item_id = Some(item.item_id.clone());
        }
        self.initiated_trailer_pause_item = None;
        self.start_position = normalized_start;
        self.last_queue_skip_cinema = skip_cinema;
        if initiate_trailer_pause {
            self.paused_for_trailers = true;
            self.trailer_hold = TrailerHold::PlayingTrailers;
            self.local_buffering = false;
            self.pause();
            out.push(SyncDirective::LoadItem {
                item_id: item.item_id.clone(),
                start_position_secs: raw_start,
                autoplay: false,
            });
            return;
        }
        if unchanged && !restart {
            // Reassert a local hold without restarting the break or trailers.
            if self.intermission != IntermissionReady::Inactive {
                if let IntermissionReady::ReadyWaitingForGroup { at } = self.intermission
                    && self.group.state == GroupState::Waiting
                {
                    self.status(false, at, false);
                }
                return;
            }
            if self.trailer_hold != TrailerHold::Inactive {
                match self.trailer_hold {
                    TrailerHold::PlayingTrailers if !self.paused_for_trailers => {
                        self.status(true, self.start_position, false);
                    }
                    TrailerHold::ReadyWaitingForGroup => {
                        let pending_seek = match previous_seek_wait {
                            Some(SeekWait::Player { target, since }) => Some((target, since)),
                            _ => None,
                        };
                        let position_changed = (normalized_start - previous_start).abs() > 0.5;
                        if let Some((prev_target, prev_since)) = pending_seek {
                            let target_changed = (normalized_start - prev_target).abs() > 0.5;
                            self.seek_wait = Some(SeekWait::Player {
                                target: self.start_position,
                                since: if target_changed {
                                    Instant::now()
                                } else {
                                    prev_since
                                },
                            });
                            self.local_buffering = true;
                            self.ready_reconcile_at = None;
                            if !self.paused_for_trailers {
                                self.status(true, self.start_position, false);
                            }
                            if target_changed {
                                out.push(SyncDirective::Seek(self.start_position));
                            }
                        } else if position_changed || self.seek_failed {
                            // Server moved while disconnected or a prior seek failed:
                            // retry seeking and require player confirmation before Ready.
                            self.seek_failed = false;
                            self.seek_wait = Some(SeekWait::Player {
                                target: self.start_position,
                                since: Instant::now(),
                            });
                            self.local_buffering = true;
                            self.ready_reconcile_at = None;
                            if !self.paused_for_trailers {
                                self.status(true, self.start_position, false);
                            }
                            out.push(SyncDirective::Seek(self.start_position));
                        } else {
                            self.status(false, self.start_position, false);
                        }
                    }
                    _ => {}
                }
                return;
            }
        } else {
            self.status(true, self.start_position, false);
        }
        // LoadItem also reconciles an existing player. Its first unbuffered tick sends Ready.
        self.seek_failed = false;
        self.local_buffering = true;
        out.push(SyncDirective::LoadItem {
            item_id: item.item_id.clone(),
            start_position_secs: raw_start,
            autoplay: queue.is_playing && self.trailer_hold != TrailerHold::PlayingTrailers,
        });
    }

    fn joined(&mut self) {
        if self.rejoining {
            self.connected = true;
            self.rejoining = false;
        }
    }

    fn update_group(&mut self, update: GroupUpdate, out: &mut Vec<SyncDirective>) {
        self.state_changed = true;
        match update {
            GroupUpdate::GroupJoined(group) => {
                if same_id(&group.group_id, &self.group.group_id) {
                    self.joined();
                    self.group = group;
                    self.state_generation = self.state_generation.wrapping_add(1);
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
                self.state_generation = self.state_generation.wrapping_add(1);
                if state == GroupState::Idle
                    || (state == GroupState::Paused
                        && matches!(self.seek_wait, Some(SeekWait::Group { .. })))
                {
                    self.seek_wait = None;
                }
                if matches!(
                    state,
                    GroupState::Idle | GroupState::Paused | GroupState::Waiting
                ) {
                    self.reset_playback(out);
                }
            }
            GroupUpdate::PlayQueue(q) => {
                self.joined();
                self.queue(q, out);
            }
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
        if !same_id(&self.group.group_id, &c.group_id)
            || (!self.playlist_item_id.is_empty()
                && c.playlist_item_id
                    .as_deref()
                    .is_some_and(|id| !same_id(id, &self.playlist_item_id)))
        {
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
        self.state_changed = true;
        self.state_generation = self.state_generation.wrapping_add(1);
        self.reset_playback(out);
        match c.command {
            CommandKind::Stop => {
                let had_item = !self.playlist_item_id.is_empty() || self.playing_item_id.is_some();
                self.clear_item();
                self.group.state = GroupState::Idle;
                if had_item {
                    self.initiated_trailer_pause_item = None;
                    out.push(SyncDirective::Stop);
                }
            }
            CommandKind::Pause => {
                self.pending_break_pause = Some((pos, Instant::now()));
                self.last_pause_pos = Some(pos);
                if self.trailer_hold != TrailerHold::Inactive {
                    self.paused_for_trailers = true;
                }
                if self.group.state != GroupState::Waiting {
                    self.group.state = GroupState::Paused;
                    match self.seek_wait {
                        Some(SeekWait::Group { .. }) => self.seek_wait = None,
                        Some(SeekWait::Player { target, .. }) if (target - pos).abs() > 0.5 => {
                            self.seek_wait = Some(SeekWait::Player {
                                target: pos,
                                since: Instant::now(),
                            });
                            self.local_buffering = true;
                            if self.trailer_hold == TrailerHold::ReadyWaitingForGroup {
                                self.start_position = pos;
                                self.ready_reconcile_at = None;
                            }
                        }
                        Some(SeekWait::Player { .. }) | None => {}
                    }
                } else if let Some(SeekWait::Group { retry_at, position }) = &mut self.seek_wait {
                    if (*position - pos).abs() > 0.5 {
                        self.seek_wait = Some(SeekWait::Player {
                            target: pos,
                            since: Instant::now(),
                        });
                        self.local_buffering = true;
                    } else {
                        // Jellyfin acknowledged Ready and is waiting for another member.
                        *retry_at = None;
                    }
                } else if let Some(SeekWait::Player { target, .. }) = self.seek_wait
                    && (target - pos).abs() > 0.5
                {
                    self.seek_wait = Some(SeekWait::Player {
                        target: pos,
                        since: Instant::now(),
                    });
                    self.local_buffering = true;
                    if self.trailer_hold == TrailerHold::ReadyWaitingForGroup {
                        self.start_position = pos;
                        self.ready_reconcile_at = None;
                    }
                }
                out.push(SyncDirective::PauseAt(pos));
            }
            CommandKind::Seek => {
                self.pending_break_pause = None;
                self.last_pause_pos = None;
                self.seek_wait = None;
                self.seek_failed = false;
                if let IntermissionReady::WaitingForMe { at }
                | IntermissionReady::ReadyWaitingForGroup { at } = self.intermission
                    && (pos - at).abs() > 5.
                {
                    self.intermission = IntermissionReady::Inactive;
                    out.push(SyncDirective::ResumeFromIntermission);
                }
                // Handle Seek received during an active intermission or trailer hold
                // without stranding the group waiting for an unreachable Ready.
                match self.intermission {
                    IntermissionReady::WaitingForMe { .. } => {
                        self.intermission = IntermissionReady::WaitingForMe { at: pos };
                        self.group.state = GroupState::Waiting;
                        return;
                    }
                    IntermissionReady::ReadyWaitingForGroup { .. } => {
                        self.intermission = IntermissionReady::ReadyWaitingForGroup { at: pos };
                        self.group.state = GroupState::Waiting;
                        self.status(false, pos, false);
                        return;
                    }
                    IntermissionReady::Inactive => {}
                }
                match self.trailer_hold {
                    TrailerHold::PlayingTrailers => {
                        self.start_position = pos;
                        self.group.state = GroupState::Waiting;
                        self.status(true, pos, false);
                        return;
                    }
                    TrailerHold::ReadyWaitingForGroup => {
                        self.start_position = pos;
                        self.group.state = GroupState::Waiting;
                        self.seek_wait = Some(SeekWait::Player {
                            target: pos,
                            since: Instant::now(),
                        });
                        self.local_buffering = true;
                        self.ready_reconcile_at = None;
                        out.push(SyncDirective::Seek(pos));
                        return;
                    }
                    TrailerHold::Inactive => {}
                }
                self.seek_wait = Some(SeekWait::Player {
                    target: pos,
                    since: Instant::now(),
                });
                self.local_buffering = true;
                self.group.state = GroupState::Waiting;
                // Pause without seeking twice. Seek handles transcode restarts too.
                out.push(SyncDirective::PauseAt(current));
                out.push(SyncDirective::Seek(pos));
            }
            CommandKind::Unpause => {
                self.pending_break_pause = None;
                self.last_pause_pos = None;
                self.ready_reconcile_at = None;
                self.authoritative_unpause = true;
                self.play_seek_deferred = false;
                self.seek_failed = false;
                // Honor every authoritative Unpause matching the active item, even if
                // this member is still watching trailers or opening curtains.
                if self.trailer_hold != TrailerHold::Inactive {
                    self.trailer_hold = TrailerHold::Inactive;
                    self.paused_for_trailers = false;
                    self.trailer_start_requested = false;
                    out.push(SyncDirective::FinishPreShow);
                }
                // A server unpause is authoritative, including a host override
                // while this member is still on the intermission screen.
                if self.intermission != IntermissionReady::Inactive {
                    self.intermission = IntermissionReady::Inactive;
                    out.push(SyncDirective::ResumeFromIntermission);
                }
                self.seek_wait = None;
                self.local_buffering = false;
                self.group.state = GroupState::Playing;
                let now = self.clock.server_now_ms();
                // Do not artificially clamp lateness to 10 minutes: Jellyfin resends its
                // original Play command timestamp when resuming mid-film.
                let delta = c
                    .when_utc_ms
                    .unwrap_or(now)
                    .saturating_sub(now)
                    .clamp(-86_400_000, 300_000);
                let at = Instant::now() + Duration::from_millis(delta.max(0) as u64);
                let position = (pos + (-delta).max(0) as f64 / 1000.).max(0.);
                self.scheduled_play = Some((at, position));
            }
        }
    }

    fn event(&mut self, event: SocketEvent, current: f64, out: &mut Vec<SyncDirective>) {
        match event {
            SocketEvent::Connected => {
                self.state_changed = true;
                if self.reconnecting {
                    self.force_queue_reconcile = true;
                    self.rejoining = true;
                    let _ = self
                        .requests
                        .send(Request::Rejoin(self.group.group_id.clone()));
                    self.reconnecting = false;
                }
                self.connected = !self.rejoining;
                self.sample_time();
            }
            SocketEvent::Disconnected(message) => {
                self.state_changed = true;
                if !self.reconnecting {
                    out.push(SyncDirective::Toast(message));
                }
                self.connected = false;
                self.rejoining = false;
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
        if self.ended
            || self
                .worker_flags
                .ping_in_flight
                .swap(true, Ordering::AcqRel)
        {
            return;
        }
        self.last_ping = Instant::now();
        if self.requests.send(Request::SampleTime).is_err() {
            self.worker_flags
                .ping_in_flight
                .store(false, Ordering::Release);
        }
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
                Reply::RejoinFailed(message) => {
                    if self.rejoining {
                        self.end();
                        out.push(SyncDirective::GroupEnded(message));
                        return out;
                    }
                }
                Reply::Sample { rtt, server, local } => {
                    self.state_changed = true;
                    self.clock.observe_ping(rtt, server, local);
                    let median = self.clock.rtt_ms();
                    self.send(move |s| s.syncplay_ping(median));
                }
                Reply::GroupState { state, generation } => {
                    if generation != self.state_generation
                        || self.trailer_hold != TrailerHold::ReadyWaitingForGroup
                    {
                        continue;
                    }
                    if self.group.state != state {
                        self.group.state = state;
                        self.state_changed = true;
                    }
                    if state == GroupState::Paused {
                        self.paused_for_trailers = true;
                        self.state_changed = true;
                    }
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
        if self
            .pending_break_pause
            .is_some_and(|(_, since)| since.elapsed() > Duration::from_secs(2))
        {
            self.pending_break_pause = None;
        }
        // This snapshot belongs to the old stream or seek position.
        if out.iter().any(|d| {
            matches!(
                d,
                SyncDirective::LoadItem { .. }
                    | SyncDirective::Seek(_)
                    | SyncDirective::DriftSeek(_)
                    | SyncDirective::Stop
            )
        }) {
            return;
        }
        // Keep the timer here so a later pause, stop or queue change cancels it.
        if let Some((at, start)) = self.scheduled_play {
            // A replacement stream can still be starting when the server
            // unpauses. Keep the command until the matching player can use it.
            if now >= at && !buffering {
                self.state_changed = true;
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
            if self.drift.speed_until.is_some() {
                self.reset_playback(out);
            }
            if self.trailer_hold == TrailerHold::ReadyWaitingForGroup {
                if let Some(SeekWait::Player { target, since }) = self.seek_wait {
                    if !paused
                        || buffering
                        || out.iter().any(|d| matches!(d, SyncDirective::PauseAt(_)))
                    {
                        return;
                    }
                    let landed = (pos - target).abs() <= 0.5;
                    if !landed && since.elapsed() < Duration::from_secs(6) {
                        return;
                    }
                    let ready = if landed { pos } else { target };
                    self.seek_wait = None;
                    self.local_buffering = false;
                    self.state_changed = true;
                    self.status(false, ready, false);
                    if !matches!(self.group.state, GroupState::Paused | GroupState::Playing) {
                        self.ready_reconcile_at = Some(now + Duration::from_millis(1500));
                    }
                    return;
                }
                if !matches!(self.group.state, GroupState::Paused | GroupState::Playing)
                    && self.ready_reconcile_at.is_some_and(|at| now >= at)
                {
                    self.ready_reconcile_at = None;
                    let _ = self.requests.send(Request::RefreshGroup(
                        self.group.group_id.clone(),
                        self.state_generation,
                    ));
                }
            }
            return;
        }
        if self.playlist_item_id.is_empty() {
            return;
        }
        if let Some(SeekWait::Player { target, since }) = self.seek_wait {
            if !paused || buffering || out.iter().any(|d| matches!(d, SyncDirective::PauseAt(_))) {
                return;
            }
            // Allow a keyframe mismatch only after the player has settled.
            let landed = (pos - target).abs() <= 0.5;
            if !landed && since.elapsed() < Duration::from_secs(6) {
                return;
            }
            let ready = if landed { pos } else { target };
            self.local_buffering = false;
            self.state_changed = true;
            self.seek_wait = if self.group.state == GroupState::Paused {
                None
            } else {
                Some(SeekWait::Group {
                    position: ready,
                    retry_at: Some(now + Duration::from_secs(3)),
                })
            };
            self.status(false, ready, false);
            return;
        }
        if let Some(SeekWait::Group { position, retry_at }) = self.seek_wait {
            if buffering {
                return;
            }
            if self.group.state == GroupState::Playing {
                // Recover if Playing reached us without the timed Unpause.
                self.seek_wait = None;
                self.expected_anchor = Some((now, position));
                self.state_changed = true;
                out.push(SyncDirective::PlayAt {
                    position_secs: position,
                    delay: Duration::ZERO,
                });
            } else if retry_at.is_some_and(|at| now >= at) {
                // Ask for the current command again if the Ready or its reply
                // was lost. Unpause would force other members out of their wait.
                self.seek_wait = Some(SeekWait::Group {
                    position,
                    retry_at: None,
                });
                self.status(false, position, false);
            }
            return;
        }
        if !self.intermission_done
            && let Some(at) = intermission_at
            && at > 0.
        {
            let peer_break_pause =
                self.pending_break_pause.is_some_and(|(p, since)| {
                    since.elapsed() <= Duration::from_secs(2) && (at - 1.0..=at + 5.0).contains(&p)
                }) && matches!(self.group.state, GroupState::Paused | GroupState::Waiting);
            if peer_break_pause {
                self.pending_break_pause = None;
                self.reset_playback(out);
                if self.enter_intermission_from_peer(at) {
                    out.push(SyncDirective::EnterIntermission(at));
                }
                return;
            }
            if !paused
                && !buffering
                && !self.seek_failed
                && (self.group.state == GroupState::Playing || self.expected_anchor.is_some())
                && pos >= at
                && pos - at < 3.0
                && !out.iter().any(|d| matches!(d, SyncDirective::PauseAt(_)))
            {
                self.reset_playback(out);
                if self.enter_intermission(at) {
                    out.push(SyncDirective::EnterIntermission(at));
                }
                return;
            }
        }
        if !buffering
            && out
                .iter()
                .any(|d| matches!(d, SyncDirective::PauseAt(p) if (p - pos).abs() > 0.5))
        {
            return;
        }
        if buffering != self.local_buffering {
            self.state_changed = true;
            self.local_buffering = buffering;
            self.status(buffering, pos, !paused);
            if buffering {
                self.reset_playback(out);
            }
            return;
        }
        if paused || buffering || self.is_holding_playback() {
            return;
        }
        if let Some((at, start)) = self.expected_anchor {
            let expected = start + now.saturating_duration_since(at).as_secs_f64();
            match self.drift.update(now, expected, pos, direct, self.settings) {
                DriftAction::Hold => {}
                DriftAction::SetSpeed(speed) => out.push(SyncDirective::SetSpeed(speed)),
                DriftAction::Seek(target) => out.push(SyncDirective::DriftSeek(target)),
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
        let settings = SyncPlaySettings::default();
        for (direct, ms) in [(true, 2500), (false, 8000)] {
            let mut d = DriftController::default();
            assert_eq!(
                d.update(now, 0.059, 0., direct, settings),
                DriftAction::Hold
            );
            assert_eq!(
                d.update(now, 0.06, 0., direct, settings),
                DriftAction::SetSpeed(1.06)
            );
            assert_eq!(
                d.update(now + Duration::from_millis(999), 1., 1., direct, settings),
                DriftAction::Hold
            );
            let now = now + Duration::from_secs(1);
            assert_eq!(
                d.update(now, 1., 1., direct, settings),
                DriftAction::SetSpeed(1.)
            );
            assert_eq!(
                d.update(now, 1., 3., direct, settings),
                DriftAction::SetSpeed(0.25)
            );
            d.reset();
            assert_eq!(
                d.update(now, 2.9, 0., direct, settings),
                DriftAction::SetSpeed(3.)
            );
            d.reset();
            assert_eq!(
                d.update(now, 4., 1., direct, settings),
                DriftAction::Seek(4.)
            );
            assert_eq!(
                d.update(
                    now + Duration::from_millis(ms - 1),
                    4.,
                    1.,
                    direct,
                    settings
                ),
                DriftAction::Hold
            );
            assert_eq!(
                d.update(now + Duration::from_millis(ms), 4., 1., direct, settings),
                DriftAction::Seek(4.)
            );
            d.reset();
            assert_eq!(
                d.update(now, 4., 1., direct, settings),
                DriftAction::Seek(4.)
            );
            assert_eq!(
                d.update(now, f64::NAN, 0., direct, settings),
                DriftAction::Hold
            );
        }
    }

    #[test]
    fn correction_switches_thresholds_and_duration_apply_independently() {
        let now = Instant::now();
        let mut d = DriftController::default();
        let mut prefs = SyncPlaySettings {
            speed_duration_ms: 2000,
            speed_min_ms: 100,
            speed_max_ms: 700,
            skip_min_ms: 500,
            ..Default::default()
        };
        assert_eq!(d.update(now, 0.09, 0., true, prefs), DriftAction::Hold);
        assert_eq!(
            d.update(now, 0.5, 0., true, prefs),
            DriftAction::SetSpeed(1.25)
        );
        assert_eq!(
            d.update(now + Duration::from_secs(1), 0.4, 0., true, prefs),
            DriftAction::Hold
        );
        prefs.correction = false;
        assert_eq!(
            d.update(now, 1., 0., true, prefs),
            DriftAction::SetSpeed(1.)
        );
        assert_eq!(d.update(now, 1., 0., true, prefs), DriftAction::Hold);
        prefs.correction = true;
        prefs.skip_to_sync = false;
        assert_eq!(d.update(now, 0.7, 0., true, prefs), DriftAction::Hold);
        prefs.speed_to_sync = false;
        prefs.skip_to_sync = true;
        assert_eq!(d.update(now, 0.499, 0., true, prefs), DriftAction::Hold);
        assert_eq!(d.update(now, 0.5, 0., true, prefs), DriftAction::Seek(0.5));
    }

    #[test]
    fn break_selection_is_consistent_and_skips_passed_chapters() {
        let mut opts = crate::cinema::Options {
            breaks: true,
            threshold: 60,
            fallback_percent: 50,
            ..Default::default()
        };
        // 90-minute movie (5400s) with threshold=60 gets an Ice Cream Break at 50% (2700s).
        assert_eq!(
            crate::cinema::intermission(&[], 5400., 0., &opts),
            Some(2700.)
        );
        // Regular chapter near halfway is respected; named "Intermission" chapter takes precedence.
        let regular = [(2500., "Chapter 4".into()), (1000., "Intro".into())];
        assert_eq!(
            crate::cinema::intermission(&regular, 5400., 0., &opts),
            Some(2500.)
        );
        let named = [(2700., "Scene".into()), (3000., " Intermission ".into())];
        assert_eq!(
            crate::cinema::intermission(&named, 5400., 0., &opts),
            Some(3000.)
        );
        // Passed chapters return None.
        assert_eq!(
            crate::cinema::intermission(&named, 5400., 3100., &opts),
            None
        );
        // Custom fallback_percent is honored when no chapter fits.
        opts.fallback_percent = 60;
        assert_eq!(
            crate::cinema::intermission(&[], 5400., 0., &opts),
            Some(3240.)
        );
        // breaks = false always returns None.
        opts.breaks = false;
        assert_eq!(crate::cinema::intermission(&named, 5400., 0., &opts), None);
        // Non-finite duration returns None.
        opts.breaks = true;
        assert_eq!(
            crate::cinema::intermission(&[], f64::INFINITY, 0., &opts),
            None
        );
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
            playlist_item_id: None,
            command,
            position_secs: Some(3600.),
            when_utc_ms,
            emitted_at_ms: None,
        })
    }

    // Wait for jobs whose effects we want to assert before cancelling the room.
    fn flush(room: &WatchTogether) {
        let (done, rx) = mpsc::channel();
        room.send(move |_| {
            done.send(()).unwrap();
            Ok(())
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    fn group_event(update: GroupUpdate) -> SocketEvent {
        SocketEvent::GroupUpdate {
            group_id: Some("room".into()),
            update,
        }
    }

    fn queue_event(item: &str, playlist_id: &str) -> SocketEvent {
        group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: item.into(),
                playlist_item_id: playlist_id.into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 15.,
            is_playing: false,
        }))
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn syncplay_settings_open_from_watch_together_and_apply_to_the_active_room(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let (room, _tx, requests) = room(1);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(crate::WindowSpec::DESKTOP_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.library.push_account_for_test(room.server.clone());
                v.watch_together.room = Some(room);
                v.open_watch_together_dialog(w, cx);
            });
        });
        draw(cx);
        let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("Missing {id}"));
            cx.simulate_click(
                gpui::point(bounds.left() + gpui::px(10.), bounds.center().y),
                Default::default(),
            );
            draw(cx);
        };
        click(cx, "wt-settings");
        assert!(cx.debug_bounds("watch-together-dialog").is_none());
        click(cx, "sync-correction");
        click(cx, "sync-speed");
        click(cx, "sync-speed-min");
        cx.simulate_keystrokes("up");
        draw(cx);
        view.read_with(cx, |v, app| {
            assert_eq!(v.settings.read(app).selected(), Some("syncplay"));
            let prefs = v.preferences.snapshot().syncplay;
            assert!(!prefs.correction && !prefs.speed_to_sync);
            assert_eq!(prefs.speed_min_ms, 70);
            assert_eq!(v.watch_together.room.as_ref().unwrap().settings, prefs);
        });
        cx.simulate_keystrokes("pageup");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.preferences.snapshot().syncplay.speed_min_ms),
            70
        );
        cx.simulate_resize(gpui::size(gpui::px(676.), gpui::px(620.)));
        draw(cx);
        cx.update(|w, app| {
            let tree = w.debug_a11y_tree_json().unwrap();
            for label in [
                "Sync correction",
                "SpeedToSync minimum delay (ms)",
                "Enable SkipToSync",
                "Extra time offset (ms)",
            ] {
                assert!(tree.contains(label), "Missing accessible name {label}");
            }
            view.update(app, |v, cx| v.leave_watch_together_group(cx));
        });
        check(requests, &["Leave"]);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    #[ignore = "requires the app-local libmpv runtime beside the test binary"]
    fn native_syncplay_seek_bar_click_and_drag_resume_playback(cx: &mut gpui::TestAppContext) {
        use crate::{
            PageId,
            player::Player,
            trailers::{Media, Trailer},
        };
        use gpui::{MouseButton::Left, VisualTestContext};
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("seek.y4m");
        let mut frames = b"YUV4MPEG2 W160 H90 F24:1 Ip A1:1 C420jpeg\n".to_vec();
        for i in 0..288 {
            frames.extend(b"FRAME\n");
            frames.extend([16 + (i % 200) as u8; 160 * 90]);
            frames.extend([128; 160 * 90 / 2]);
        }
        std::fs::write(&video, frames).unwrap();
        let (view, cx) = crate::tests::setup(cx);
        let (mut room, tx, requests) = room(5);
        let item = Uuid::new_v4();
        room.playing_item_id = Some(item.hyphenated().to_string());
        cx.simulate_resize(crate::WindowSpec::DESKTOP_SIZE);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.identity = Some((room.server.id.clone(), item.simple().to_string()));
                v.watch_together.room = Some(room);
                // Use a synthetic file as the feature, with real libmpv decoding.
                v.watch.engine = Some(Player::trailer(Trailer::new(
                    "Test".into(),
                    Media::Files { video, audio: None },
                )));
                v.watch.active_direct_play = true;
                v.watch.show();
                cx.notify();
            })
        });
        let wait = |cx: &mut VisualTestContext, ready: &dyn Fn(&crate::Session) -> bool| {
            let start = Instant::now();
            loop {
                let done = cx.update(|w, app| {
                    view.update(app, |v, cx| {
                        assert!(v.watch.tick(w, cx), "{:?}", v.watch.state.error);
                        v.poll_watch_together_once(w, cx);
                        assert!(
                            start.elapsed() < Duration::from_secs(6),
                            "Player at {}, paused {}, buffering {}, seeking {}",
                            v.watch.state.position,
                            v.watch.state.paused,
                            v.watch.state.buffering,
                            v.watch.state.seeking
                        );
                        ready(v)
                    })
                });
                if done {
                    cx.update(|w, app| w.draw(app).clear(app));
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
        };
        // Only start polling the room after the initial frame is ready.
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                let start = Instant::now();
                while v.watch.image.is_none()
                    || v.watch.state.buffering
                    || v.watch.state.position <= 0.
                {
                    assert!(v.watch.tick(w, cx), "{:?}", v.watch.state.error);
                    assert!(start.elapsed() < Duration::from_secs(6));
                    thread::sleep(Duration::from_millis(10));
                }
            })
        });
        wait(cx, &|v| v.watch.state.position > 0.);
        for drag in [false, true] {
            let bounds = cx.debug_bounds("timeline").unwrap();
            let mut point = bounds.center();
            cx.simulate_mouse_down(point, Left, Default::default());
            if drag {
                point.x += bounds.size.width * 0.2;
                cx.simulate_mouse_move(point, Left, Default::default());
            }
            cx.simulate_mouse_up(point, Left, Default::default());
            let target = view.read_with(cx, |v, app| v.watch.seek.read(app).value());
            assert!((target - if drag { 8.4 } else { 6. }).abs() < 0.2);
            let command = |kind| {
                SocketEvent::Command(SyncPlayCommand {
                    group_id: "room".into(),
                    playlist_item_id: Some("playlist".into()),
                    command: kind,
                    position_secs: Some(target),
                    when_utc_ms: Some(utc_now_ms()),
                    emitted_at_ms: None,
                })
            };
            tx.send(command(CommandKind::Seek)).unwrap();
            wait(cx, &|v| {
                matches!(
                    v.watch_together.room.as_ref().unwrap().seek_wait,
                    Some(SeekWait::Group { .. })
                )
            });
            assert!(cx.debug_bounds("buffer").is_some());
            tx.send(command(CommandKind::Unpause)).unwrap();
            wait(cx, &|v| {
                !v.watch.state.paused && v.watch.state.position > target + 0.15
            });
            assert!(cx.debug_bounds("buffer").is_none());
        }
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                flush(v.watch_together.room.as_ref().unwrap());
                v.leave_watch_together_group(cx);
            })
        });
        check(requests, &["Seek", "Ready", "Seek", "Ready", "Leave"]);
    }

    fn check(requests: Requests, paths: &[&str]) {
        let r = requests.join().unwrap();
        assert_eq!(r.len(), paths.len() + 2);
        let actual: Vec<_> = r[2..]
            .iter()
            .map(|(head, _)| head.split_whitespace().nth(1).unwrap())
            .collect();
        for ((head, body), path) in r[2..].iter().zip(paths) {
            if *path == "GetUtcTime" {
                assert!(head.starts_with("GET /base/GetUtcTime "));
                continue;
            }
            assert!(
                head.starts_with(&format!("POST /base/SyncPlay/{path} ")),
                "expected {paths:?}, got {actual:?}"
            );
            if matches!(*path, "Buffering" | "Ready") {
                assert!(parse_utc_millis(body["When"].as_str().unwrap()).is_some());
                assert_eq!(body["PlaylistItemId"], "playlist");
            }
        }
    }

    #[test]
    fn stale_playlist_command_cannot_stop_or_supersede_the_current_item() {
        let (mut room, tx, requests) = room(1);
        let SocketEvent::Command(mut stale) = cmd(CommandKind::Stop, None) else {
            unreachable!()
        };
        stale.playlist_item_id = Some("previous".into());
        stale.emitted_at_ms = Some(100);
        tx.send(SocketEvent::Command(stale)).unwrap();
        assert!(room.poll_events(2., false, false, true, None).is_empty());
        assert_eq!(room.playlist_item_id, "playlist");
        assert_eq!(room.last_command_ms, None);
        assert!(!room.take_state_changed());
        let SocketEvent::Command(mut current) = cmd(CommandKind::Pause, None) else {
            unreachable!()
        };
        current.playlist_item_id = Some("PLAYLIST".into());
        current.emitted_at_ms = Some(99);
        tx.send(SocketEvent::Command(current)).unwrap();
        assert_eq!(
            room.poll_events(2., false, false, true, None),
            [SyncDirective::PauseAt(3600.)]
        );
        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn seek_pauses_then_reports_ready_once_after_buffering_or_keyframe_fallback() {
        for settled in [3600.5, 3595.] {
            let (mut room, tx, requests) = room(2);
            tx.send(cmd(CommandKind::Seek, None)).unwrap();
            assert_eq!(
                room.poll_events(10., false, false, true, None),
                [SyncDirective::PauseAt(10.), SyncDirective::Seek(3600.)]
            );
            assert_eq!(room.group.state, GroupState::Waiting);
            assert!(room.local_buffering && room.is_holding_playback());
            room.poll_events(10., true, false, true, None);
            let Some(SeekWait::Player { since, .. }) = &mut room.seek_wait else {
                panic!("Released the group before seeking");
            };
            if settled == 3595. {
                *since -= Duration::from_secs(6);
            }
            room.poll_events(settled, true, true, true, None);
            assert!(matches!(room.seek_wait, Some(SeekWait::Player { .. })));
            room.poll_events(settled, true, false, true, None);
            assert!(matches!(room.seek_wait, Some(SeekWait::Group { .. })));
            assert!(!room.local_buffering);
            assert!(room.is_holding_playback());
            room.poll_events(settled, true, false, true, None);
            flush(&room);
            room.leave();
            let r = requests.join().unwrap();
            assert!(r[2].0.starts_with("POST /base/SyncPlay/Ready "));
            assert_eq!(r[2].1["IsPlaying"], false);
            let expected_pos = if settled == 3595. { 3600. } else { settled };
            assert_eq!(r[2].1["PositionTicks"], (expected_pos * 10_000_000.) as i64);
            assert!(r[3].0.starts_with("POST /base/SyncPlay/Leave "));
        }
    }

    #[test]
    fn seek_resumes_on_playing_update_but_respects_a_paused_group() {
        for state in [GroupState::Playing, GroupState::Paused] {
            let (mut room, tx, requests) = room(2);
            room.set_settings(SyncPlaySettings {
                correction: false,
                ..Default::default()
            });
            tx.send(cmd(CommandKind::Seek, None)).unwrap();
            room.poll_events(10., false, false, true, None);
            // Old position and pause snapshots must not release the group.
            room.poll_events(3600., false, false, true, None);
            assert!(matches!(room.seek_wait, Some(SeekWait::Player { .. })));
            room.poll_events(3600., true, false, true, None);
            assert!(room.is_holding_playback());
            tx.send(group_event(GroupUpdate::StateUpdate {
                state,
                reason: "Ready".into(),
            }))
            .unwrap();
            let result = room.poll_events(3600., true, false, true, None);
            if state == GroupState::Playing {
                assert_eq!(
                    result,
                    [SyncDirective::PlayAt {
                        position_secs: 3600.,
                        delay: Duration::ZERO
                    }]
                );
            } else {
                assert!(result.is_empty());
            }
            assert!(room.poll_events(3600., true, false, true, None).is_empty());
            flush(&room);
            room.leave();
            check(requests, &["Ready", "Leave"]);
        }
    }

    #[test]
    fn retry_ready_once_without_forcing_the_group_to_play() {
        for acknowledged in [false, true] {
            let (mut room, tx, requests) = room(if acknowledged { 2 } else { 3 });
            tx.send(cmd(CommandKind::Seek, None)).unwrap();
            room.poll_events(5., false, false, true, None);
            room.poll_events(3600., true, false, true, None);
            let Some(SeekWait::Group { retry_at, .. }) = &mut room.seek_wait else {
                panic!("Expected to wait for the other viewer");
            };
            *retry_at = Some(Instant::now());
            if acknowledged {
                tx.send(cmd(CommandKind::Pause, None)).unwrap();
            }
            room.poll_events(3600., true, false, true, None);
            assert!(room.poll_events(3600., true, false, true, None).is_empty());
            assert!(room.is_holding_playback());
            tx.send(cmd(CommandKind::Unpause, Some(utc_now_ms() + 5000)))
                .unwrap();
            assert!(room.poll_events(3600., true, false, true, None).is_empty());
            assert!(room.scheduled_play.is_some());
            room.set_settings(SyncPlaySettings {
                extra_offset_ms: 5100,
                ..Default::default()
            });
            assert!(matches!(
                room.poll_events(3600., true, false, true, None).as_slice(),
                [SyncDirective::PlayAt { .. }]
            ));
            flush(&room);
            room.leave();
            check(
                requests,
                if acknowledged {
                    &["Ready", "Leave"]
                } else {
                    &["Ready", "Ready", "Leave"]
                },
            );
        }
    }

    #[test]
    fn unpause_during_transcode_waits_for_the_replacement_and_applies_offset() {
        let (mut room, tx, requests) = room(1);
        room.set_settings(SyncPlaySettings {
            extra_offset_ms: 2000,
            ..Default::default()
        });
        tx.send(cmd(CommandKind::Seek, None)).unwrap();
        room.poll_events(30., false, false, false, None);
        tx.send(cmd(CommandKind::Unpause, Some(utc_now_ms())))
            .unwrap();
        assert!(room.poll_events(30., true, true, false, None).is_empty());
        assert!(room.is_holding_playback());
        let out = room.poll_events(3600., true, false, false, None);
        assert!(
            matches!(out.as_slice(), [SyncDirective::PlayAt { position_secs, .. }] if *position_secs >= 3602.)
        );
        assert!(!room.is_holding_playback());
        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn reconnect_waits_for_membership_and_reconciles_the_same_queue_once() {
        for joined_first in [true, false] {
            let (mut room, tx, requests) = room(4);
            tx.send(SocketEvent::Disconnected("lost".into())).unwrap();
            tx.send(SocketEvent::Connected).unwrap();
            room.poll_events(2., true, false, true, None);
            assert!(!room.connected && room.rejoining && room.take_state_changed());
            if joined_first {
                tx.send(group_event(GroupUpdate::GroupJoined(room.group.clone())))
                    .unwrap();
                room.poll_events(2., true, false, true, None);
                assert!(room.connected && room.take_state_changed());
            }
            tx.send(queue_event("item", "playlist")).unwrap();
            assert_eq!(
                room.poll_events(2., true, false, true, None),
                [SyncDirective::LoadItem {
                    item_id: "item".into(),
                    start_position_secs: 15.,
                    autoplay: false
                }]
            );
            assert!(room.connected && !room.rejoining && room.local_buffering);
            tx.send(queue_event("item", "playlist")).unwrap();
            assert!(room.poll_events(15., true, false, true, None).is_empty());
            assert!(!room.local_buffering);
            flush(&room);
            room.leave();
            check(requests, &["Join", "GetUtcTime", "Ready", "Leave"]);
        }
    }

    #[test]
    fn failed_rejoin_ends_the_room() {
        let (mut room, tx, requests) = room(2);
        // Force the real worker's Join to fail validation without an HTTP request.
        room.group.group_id = "../invalid".into();
        tx.send(SocketEvent::Disconnected("lost".into())).unwrap();
        tx.send(SocketEvent::Connected).unwrap();
        room.poll_events(2., true, false, true, None);
        flush(&room);
        assert!(matches!(
            room.poll_events(2., true, false, true, None).as_slice(),
            [SyncDirective::GroupEnded(_)]
        ));
        assert!(room.ended && !room.connected);
        check(requests, &["GetUtcTime", "Leave"]);
    }

    fn block_worker(room: &WatchTogether) -> mpsc::Sender<()> {
        let (started, wait) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        room.send(move |_| {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        release
    }

    #[test]
    fn leave_skips_queued_jobs_even_if_the_worker_is_busy() {
        let (mut room, _, requests) = room(1);
        let release = block_worker(&room);
        room.seek(30.);
        room.sample_time();
        room.status(true, 30., false);
        room.send(|s| s.syncplay_ping(100));
        room.leave();
        room.leave();
        release.send(()).unwrap();
        check(requests, &["Leave"]);
    }

    #[test]
    fn clock_samples_coalesce_and_can_retry_after_a_bad_response() {
        let (mut room, _, requests) = room(3);
        let release = block_worker(&room);
        room.sample_time();
        room.sample_time();
        release.send(()).unwrap();
        flush(&room);
        room.sample_time();
        flush(&room);
        room.leave();
        check(requests, &["GetUtcTime", "GetUtcTime", "Leave"]);
    }

    #[test]
    fn participant_and_clock_changes_are_observable_without_directives() {
        let (mut room, tx, requests) = room(2);
        for update in [
            GroupUpdate::UserJoined("Sam".into()),
            GroupUpdate::UserLeft("Sam".into()),
        ] {
            tx.send(group_event(update)).unwrap();
            assert!(room.poll_events(0., true, false, true, None).is_empty());
            assert!(room.take_state_changed());
            assert!(!room.take_state_changed());
        }
        let (replies, rx) = mpsc::channel();
        room.replies = rx;
        replies
            .send(Reply::Sample {
                rtt: 72,
                server: 100,
                local: 136,
            })
            .unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert_eq!(room.clock.rtt_ms(), 72);
        assert!(room.take_state_changed());
        assert!(!room.take_state_changed());
        flush(&room);
        room.leave();
        check(requests, &["Ping", "Leave"]);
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
            assert!(!room.local_buffering);
            assert!(room.poll_events(at, true, false, true, Some(at)).is_empty());
            if !override_wait {
                room.resume_from_intermission(at);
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
            flush(&room);
            room.leave();
            check(
                requests,
                if override_wait {
                    &["Pause", "Leave"]
                } else {
                    &["Pause", "Unpause", "Leave"]
                },
            );
        }
    }

    #[test]
    fn second_movie_keeps_its_trailer_hold_and_catches_up_to_a_late_start() {
        let (mut room, tx, requests) = room(3);
        assert!(!room.is_holding_playback());
        tx.send(queue_event("second", "next-playlist")).unwrap();
        assert!(matches!(
            room.poll_events(10., true, false, true, None).as_slice(),
            [SyncDirective::LoadItem { .. }]
        ));
        room.begin_trailer_hold();
        assert!(room.take_state_changed());
        assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
        room.mark_trailers_ready();
        assert!(room.take_state_changed() && room.is_holding_playback());
        tx.send(cmd(CommandKind::Unpause, Some(utc_now_ms() - 125_000)))
            .unwrap();
        assert!(matches!(
            room.poll_events(15., true, false, true, None).as_slice(),
            [
                SyncDirective::FinishPreShow,
                SyncDirective::PlayAt { position_secs, .. }
            ] if *position_secs >= 3725.
        ));
        assert!(!room.is_holding_playback());
        flush(&room);
        room.leave();
        let r = requests.join().unwrap();
        assert!(r[2].0.starts_with("POST /base/SyncPlay/Buffering "));
        assert!(r[3].0.starts_with("POST /base/SyncPlay/Ready "));
        assert_eq!(r[3].1["PlaylistItemId"], "next-playlist");
        assert_eq!(r[3].1["PositionTicks"], 150_000_000);
    }

    #[test]
    fn a_local_break_can_report_ready_and_a_distant_seek_dismisses_it() {
        let (mut room, tx, requests) = room(4);
        room.group.state = GroupState::Waiting;
        room.resume_from_intermission(f64::NAN);
        assert_eq!(room.intermission, IntermissionReady::Inactive);
        room.resume_from_intermission(120.);
        assert_eq!(
            room.intermission,
            IntermissionReady::ReadyWaitingForGroup { at: 120. }
        );
        assert!(room.take_state_changed() && room.is_holding_playback());
        tx.send(cmd(CommandKind::Seek, None)).unwrap();
        assert_eq!(
            room.poll_events(120., true, false, true, None),
            [
                SyncDirective::ResumeFromIntermission,
                SyncDirective::PauseAt(120.),
                SyncDirective::Seek(3600.)
            ]
        );
        assert_eq!(room.intermission, IntermissionReady::Inactive);
        room.poll_events(3600., true, false, true, None);
        flush(&room);
        room.leave();
        check(requests, &["Ready", "Unpause", "Ready", "Leave"]);
    }

    #[test]
    fn a_seek_near_the_intermission_still_waits_for_the_viewer() {
        let (mut room, tx, requests) = room(4);
        assert!(room.enter_intermission(3599.));
        assert!(room.take_state_changed());
        tx.send(cmd(CommandKind::Seek, None)).unwrap();
        let out = room.poll_events(3599., true, false, true, None);
        assert!(!out.contains(&SyncDirective::ResumeFromIntermission));
        assert_eq!(
            room.intermission,
            IntermissionReady::WaitingForMe { at: 3600. }
        );
        room.poll_events(3600., true, false, true, None);
        room.resume_from_intermission(3600.);
        assert_eq!(
            room.intermission,
            IntermissionReady::ReadyWaitingForGroup { at: 3600. }
        );
        flush(&room);
        room.leave();
        check(requests, &["Pause", "Ready", "Unpause", "Leave"]);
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
            [SyncDirective::FinishPreShow, SyncDirective::PlayAt { .. }]
        ));
        assert_eq!(room.trailer_hold, TrailerHold::Inactive);
        room.pause();
        room.seek(1.);
        room.unpause();
        room.next_item();
        room.previous_item();
        room.stop();
        room.pause();
        flush(&room);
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
        let (mut room, tx, requests) = room(3);
        room.playlist_item_id.clear();
        tx.send(queue_event("new", "playlist")).unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::LoadItem {
                item_id: "new".into(),
                start_position_secs: 15.,
                autoplay: false
            }]
        );
        tx.send(queue_event("new", "playlist")).unwrap();
        assert!(room.poll_events(15., true, true, true, None).is_empty());
        assert!(room.poll_events(15., true, false, true, None).is_empty());
        flush(&room);
        tx.send(group_event(GroupUpdate::GroupLeft)).unwrap();
        assert!(matches!(
            room.poll_events(15., true, false, true, None).as_slice(),
            [SyncDirective::GroupEnded(_)]
        ));
        drop(room);
        check(requests, &["Buffering", "Ready", "Leave"]);
    }

    #[test]
    fn late_unpause_does_not_clamp_at_ten_minutes() {
        let (mut room, tx, requests) = room(1);
        // Server started 45 minutes (2700 s) ago at position 3600 s -> should target ~6300 s.
        tx.send(cmd(CommandKind::Unpause, Some(utc_now_ms() - 2_700_000)))
            .unwrap();
        let out = room.poll_events(0., true, false, true, None);
        let [SyncDirective::PlayAt { position_secs, .. }] = out.as_slice() else {
            panic!("expected PlayAt, got {out:?}");
        };
        assert!(
            (*position_secs - 6300.).abs() < 5.,
            "expected ~6300s, got {position_secs}"
        );
        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn seek_during_intermission_and_trailer_ready_reanswers_ready() {
        let (mut room, tx, requests) = room(8);
        assert!(room.enter_intermission(4500.));
        room.group.state = GroupState::Waiting;
        room.resume_from_intermission(4500.);
        // Corrective server Seek within 5s of intermission mark while ReadyWaitingForGroup.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(4498.5),
        }))
        .unwrap();
        assert!(room.poll_events(4500., true, false, true, None).is_empty());
        assert_eq!(
            room.intermission,
            IntermissionReady::ReadyWaitingForGroup { at: 4498.5 }
        );
        // Now test Seek during TrailerHold::ReadyWaitingForGroup: it must NOT send
        // Ready before the player confirms landing at 30s.
        room.intermission = IntermissionReady::Inactive;
        room.group.state = GroupState::Playing;
        room.begin_trailer_hold();
        room.mark_trailers_ready();
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(30.),
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(30.)]
        );
        // Still at 0s -> must NOT report Ready yet.
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert!(room.local_buffering);
        // Once player lands at 30s -> sends Ready(30s).
        assert!(room.poll_events(30., true, false, true, None).is_empty());
        assert!(!room.local_buffering);
        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        let ready_ticks: Vec<i64> = sent
            .iter()
            .filter(|(req, _)| req.contains("/SyncPlay/Ready"))
            .map(|(_, body)| body["PositionTicks"].as_i64().unwrap())
            .collect();
        assert_eq!(
            ready_ticks.len(),
            4,
            "expected 4 Ready reports, got {sent:?}"
        );
        assert_eq!(*ready_ticks.last().unwrap(), 300_000_000_i64);
    }

    #[test]
    fn switching_item_during_trailers_clears_trailer_hold() {
        let (mut room, tx, requests) = room(3);
        room.begin_trailer_hold();
        assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
        tx.send(queue_event("episode-2", "pl-2")).unwrap();
        let out = room.poll_events(0., true, false, true, None);
        assert_eq!(room.trailer_hold, TrailerHold::Inactive);
        assert!(matches!(
            out.as_slice(),
            [SyncDirective::LoadItem {
                item_id,
                ..
            }] if item_id == "episode-2"
        ));
        flush(&room);
        room.leave();
        let _ = requests.join();
    }

    #[test]
    fn seek_waits_for_500ms_accuracy_and_restart_reason_reconciles_same_item() {
        let (mut room, tx, requests) = room(3);
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(120.),
        }))
        .unwrap();
        let out = room.poll_events(10., false, false, true, None);
        assert_eq!(
            out,
            [SyncDirective::PauseAt(10.), SyncDirective::Seek(120.)]
        );
        // Stale position (10s) must NOT send Ready while target is 120s.
        assert!(room.poll_events(10., true, false, true, None).is_empty());
        assert!(matches!(room.seek_wait, Some(SeekWait::Player { .. })));
        // Once position lands within 500ms of 120s, Ready is sent.
        assert!(room.poll_events(119.7, true, false, true, None).is_empty());
        assert!(matches!(room.seek_wait, Some(SeekWait::Group { .. })));
        // M3: SetCurrentItem restart of the exact same item/playlist ID emits LoadItem.
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "SetCurrentItem".into(),
            playlist: vec![crate::jellyfin::syncplay::PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 0.,
            is_playing: true,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(120., true, false, true, None),
            [SyncDirective::LoadItem {
                item_id: "item".into(),
                start_position_secs: 0.,
                autoplay: true,
            }]
        );
        flush(&room);
        room.leave();
        let _ = requests.join();
    }

    #[test]
    fn peer_break_pause_enters_without_duplicate_pause_and_ignores_early_pause() {
        let pause_at = |pos: f64| {
            SocketEvent::Command(SyncPlayCommand {
                group_id: "room".into(),
                playlist_item_id: Some("playlist".into()),
                command: CommandKind::Pause,
                when_utc_ms: None,
                emitted_at_ms: None,
                position_secs: Some(pos),
            })
        };
        let at = 3600.;

        // Pause arriving BEFORE StateUpdate(Paused) within [at - 1.0, at + 5.0]:
        // peer enters break and sends NO second Pause.
        {
            let (mut room, tx, requests) = room(1);
            tx.send(pause_at(at + 1.5)).unwrap();
            assert_eq!(
                room.poll_events(at + 0.1, false, false, true, Some(at)),
                [
                    SyncDirective::PauseAt(at + 1.5),
                    SyncDirective::EnterIntermission(at)
                ]
            );
            assert_eq!(room.intermission, IntermissionReady::WaitingForMe { at });
            tx.send(group_event(GroupUpdate::StateUpdate {
                state: GroupState::Paused,
                reason: "Pause".into(),
            }))
            .unwrap();
            assert!(room.poll_events(at, true, false, true, Some(at)).is_empty());
            flush(&room);
            room.leave();
            check(requests, &["Leave"]);
        }

        // StateUpdate(Waiting) followed by Pause at at - 0.5 (mixed older peer):
        // peer enters break without sending a duplicate Pause.
        {
            let (mut room, tx, requests) = room(1);
            tx.send(group_event(GroupUpdate::StateUpdate {
                state: GroupState::Waiting,
                reason: "Buffer".into(),
            }))
            .unwrap();
            assert!(
                room.poll_events(at - 0.5, false, false, true, Some(at))
                    .is_empty()
            );
            tx.send(pause_at(at - 0.5)).unwrap();
            assert_eq!(
                room.poll_events(at - 0.5, false, false, true, Some(at)),
                [
                    SyncDirective::PauseAt(at - 0.5),
                    SyncDirective::EnterIntermission(at)
                ]
            );
            assert_eq!(room.intermission, IntermissionReady::WaitingForMe { at });
            flush(&room);
            room.leave();
            check(requests, &["Leave"]);
        }

        // Early buffering pause at at - 4.0 must NOT trigger a false break.
        {
            let (mut room, tx, requests) = room(1);
            tx.send(pause_at(at - 4.0)).unwrap();
            assert_eq!(
                room.poll_events(at - 4.0, false, false, true, Some(at)),
                [SyncDirective::PauseAt(at - 4.0)]
            );
            assert_eq!(room.intermission, IntermissionReady::Inactive);
            flush(&room);
            room.leave();
            check(requests, &["Leave"]);
        }

        // Local crossing within widened [at, at + 3.0) window sends initiator Pause.
        {
            let (mut room, _tx, requests) = room(2);
            assert_eq!(
                room.poll_events(at + 2.5, false, false, true, Some(at)),
                [SyncDirective::EnterIntermission(at)]
            );
            assert_eq!(room.intermission, IntermissionReady::WaitingForMe { at });
            flush(&room);
            room.leave();
            check(requests, &["Pause", "Leave"]);
        }
    }

    #[test]
    fn drift_correction_emits_drift_seek_distinct_from_server_seek() {
        let (mut room, tx, requests) = room(1);
        room.expected_anchor = Some((Instant::now() - Duration::from_secs(10), 100.));
        let out = room.poll_events(100., false, false, true, None);
        assert!(
            matches!(out.as_slice(), [SyncDirective::DriftSeek(t)] if *t >= 109.),
            "expected DriftSeek, got {out:?}"
        );
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(200.),
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(100., false, false, true, None),
            [SyncDirective::PauseAt(100.), SyncDirective::Seek(200.)]
        );
        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn opening_only_cinema_holds_until_feature_then_starts_near_zero() {
        let (mut room, tx, requests) = room(3);
        room.playlist_item_id.clear();
        room.playing_item_id = None;
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: "movie".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 0.,
            is_playing: true,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, true, true, None),
            [SyncDirective::LoadItem {
                item_id: "movie".into(),
                start_position_secs: 0.,
                autoplay: true,
            }]
        );
        // Opening-only cinema asserts trailer_hold during Opening curtains.
        room.begin_trailer_hold();
        assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
        // Polling during Opening must NOT release the hold or send Ready.
        assert!(room.poll_events(0., true, true, true, None).is_empty());
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
        // Once Phase::Feature is reached, mark_trailers_ready sends Ready once.
        room.mark_trailers_ready();
        room.mark_trailers_ready();
        assert_eq!(room.trailer_hold, TrailerHold::ReadyWaitingForGroup);
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Unpause,
            when_utc_ms: Some(utc_now_ms()),
            emitted_at_ms: None,
            position_secs: Some(0.),
        }))
        .unwrap();
        let out = room.poll_events(0., true, false, true, None);
        assert!(
            matches!(
                out.as_slice(),
                [
                    SyncDirective::FinishPreShow,
                    SyncDirective::PlayAt { position_secs, .. }
                ] if *position_secs < 1.0
            ),
            "expected FinishPreShow + PlayAt near 0.0, got {out:?}"
        );
        flush(&room);
        room.leave();
        check(requests, &["Buffering", "Ready", "Leave"]);
    }

    #[test]
    fn host_only_trailer_pause_from_idle_playing_and_guest_never_pauses() {
        let play_queue = |item: &str, is_playing: bool| {
            group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
                reason: "NewPlaylist".into(),
                playlist: vec![PlayQueueItem {
                    item_id: item.into(),
                    playlist_item_id: "playlist".into(),
                }],
                playing_item_index: Some(0),
                start_position_secs: 0.,
                is_playing,
            }))
        };

        // Host from Idle: SetNewQueue, then Pause on PlayQueue (no pre-queue Pause).
        {
            let (mut room, tx, requests) = room(3);
            room.group.state = GroupState::Idle;
            room.playlist_item_id.clear();
            room.playing_item_id = None;
            room.queue_with_trailer_hold(vec!["film-1".into()], 0, 0.);
            tx.send(play_queue("film-1", false)).unwrap();
            assert_eq!(
                room.poll_events(0., true, true, true, None),
                [SyncDirective::LoadItem {
                    item_id: "film-1".into(),
                    start_position_secs: 0.,
                    autoplay: false,
                }]
            );
            assert!(room.paused_for_trailers);
            assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
            flush(&room);
            room.leave();
            check(requests, &["SetNewQueue", "Pause", "Leave"]);
        }

        // Host from Playing: Pause -> SetNewQueue -> Pause on PlayQueue.
        {
            let (mut room, tx, requests) = room(4);
            room.group.state = GroupState::Playing;
            room.queue_with_trailer_hold(vec!["film-2".into()], 0, 0.);
            tx.send(play_queue("film-2", true)).unwrap();
            assert_eq!(
                room.poll_events(0., true, true, true, None),
                [SyncDirective::LoadItem {
                    item_id: "film-2".into(),
                    start_position_secs: 0.,
                    autoplay: false,
                }]
            );
            assert!(room.paused_for_trailers);
            assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
            flush(&room);
            room.leave();
            check(requests, &["Pause", "SetNewQueue", "Pause", "Leave"]);
        }

        // Guest NEVER sends trailer Pause; observes host's Command::Pause instead.
        {
            let (mut room, tx, requests) = room(2);
            room.playlist_item_id.clear();
            room.playing_item_id = None;
            tx.send(play_queue("film-2", false)).unwrap();
            assert!(matches!(
                room.poll_events(0., true, true, true, None).as_slice(),
                [SyncDirective::LoadItem { item_id, .. }] if item_id == "film-2"
            ));
            room.begin_trailer_hold();
            tx.send(SocketEvent::Command(SyncPlayCommand {
                group_id: "room".into(),
                playlist_item_id: Some("playlist".into()),
                command: CommandKind::Pause,
                when_utc_ms: None,
                emitted_at_ms: None,
                position_secs: Some(0.),
            }))
            .unwrap();
            assert_eq!(
                room.poll_events(0., true, true, true, None),
                [SyncDirective::PauseAt(0.)]
            );
            assert!(room.paused_for_trailers);
            assert_eq!(room.group.state, GroupState::Paused);
            flush(&room);
            room.leave();
            check(requests, &["Buffering", "Leave"]);
        }
    }

    #[test]
    fn unpause_during_playing_trailers_emits_finish_pre_show_before_play_at() {
        for state in [GroupState::Waiting, GroupState::Paused] {
            let (mut room, tx, requests) = room(if state == GroupState::Waiting { 2 } else { 1 });
            room.group.state = state;
            room.begin_trailer_hold();
            assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);
            tx.send(SocketEvent::Command(SyncPlayCommand {
                group_id: "room".into(),
                playlist_item_id: Some("playlist".into()),
                command: CommandKind::Unpause,
                when_utc_ms: Some(utc_now_ms()),
                emitted_at_ms: None,
                position_secs: Some(0.),
            }))
            .unwrap();
            let out = room.poll_events(0., true, false, true, None);
            assert!(
                matches!(
                    out.as_slice(),
                    [SyncDirective::FinishPreShow, SyncDirective::PlayAt { .. }]
                ),
                "expected FinishPreShow before PlayAt in {state:?}, got {out:?}"
            );
            assert_eq!(room.trailer_hold, TrailerHold::Inactive);
            assert!(!room.paused_for_trailers);
            assert!(!room.trailer_start_requested);
            flush(&room);
            room.leave();
            check(
                requests,
                if state == GroupState::Waiting {
                    &["Buffering", "Leave"]
                } else {
                    &["Leave"]
                },
            );
        }
    }

    #[test]
    fn unassigned_stop_and_empty_queue_do_not_emit_stop_directive() {
        let (mut room, tx, requests) = room(1);
        room.playlist_item_id.clear();
        room.playing_item_id = None;

        // Command::Stop with no assigned item emits no Stop directive.
        tx.send(cmd(CommandKind::Stop, None)).unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());

        // Empty PlayQueue with no assigned item emits no Stop directive.
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![],
            playing_item_index: None,
            start_position_secs: 0.,
            is_playing: false,
        })))
        .unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());

        // With an assigned item, both Command::Stop and empty PlayQueue emit Stop.
        room.playlist_item_id = "playlist".into();
        room.playing_item_id = Some("item".into());
        tx.send(cmd(CommandKind::Stop, None)).unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Stop]
        );

        room.playlist_item_id = "playlist".into();
        room.playing_item_id = Some("item".into());
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![],
            playing_item_index: None,
            start_position_secs: 0.,
            is_playing: false,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Stop]
        );

        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn skip_cinema_sentinel_normalizes_start_position_and_passes_raw_to_load_item() {
        assert!(is_skip_cinema_sentinel(SKIP_CINEMA_SENTINEL_SECS));
        assert!(!is_skip_cinema_sentinel(0.));
        assert!(!is_skip_cinema_sentinel(1.));

        let (mut room, tx, requests) = room(3);
        room.playlist_item_id.clear();
        room.playing_item_id = None;
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: "film".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: SKIP_CINEMA_SENTINEL_SECS,
            is_playing: true,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, true, true, None),
            [SyncDirective::LoadItem {
                item_id: "film".into(),
                start_position_secs: SKIP_CINEMA_SENTINEL_SECS,
                autoplay: true,
            }]
        );
        // Normalized locally to 0.0 for seek/drift and Buffering/Ready ticks.
        assert_eq!(room.start_position, 0.);
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        assert!(sent[2].0.starts_with("POST /base/SyncPlay/Buffering "));
        assert_eq!(sent[2].1["PositionTicks"], 0);
        assert!(sent[3].0.starts_with("POST /base/SyncPlay/Ready "));
        assert_eq!(sent[3].1["PositionTicks"], 0);
    }

    #[test]
    fn ready_waiting_for_group_exposes_start_button_and_seeks_if_pause_drifted() {
        let (mut room, _tx, requests) = room(5);
        room.group.participants = vec!["SameUser".into()];
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        room.mark_trailers_ready();
        // Never auto-unpauses on participants.len() == 1, even without StateUpdate(Paused).
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert_eq!(room.trailer_hold, TrailerHold::ReadyWaitingForGroup);
        assert_eq!(
            room.trailer_waiting_banner(),
            Some(("Ready for the feature", "Start movie for everyone"))
        );
        // If Jellyfin's Pause position drifted > 0.5 s from start_position, seek back first.
        room.last_pause_pos = Some(2.5);
        room.start_feature_for_group();
        assert!(room.trailer_start_requested);
        assert_eq!(
            room.trailer_waiting_banner(),
            Some(("Starting when everyone’s ready…", "Start now anyway"))
        );
        // Bounded state reconciliation reply marks the room Paused when generation matches.
        let (reply_tx, reply_rx) = mpsc::channel();
        room.replies = reply_rx;
        let current_gen = room.state_generation;
        reply_tx
            .send(Reply::GroupState {
                state: GroupState::Paused,
                generation: current_gen,
            })
            .unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert_eq!(room.group.state, GroupState::Paused);
        assert!(room.paused_for_trailers);

        flush(&room);
        room.leave();
        check(
            requests,
            &["Buffering", "Ready", "Seek", "Unpause", "Leave"],
        );
    }

    #[test]
    fn delayed_group_state_reply_cannot_overwrite_newer_unpause_or_item() {
        let (mut room, tx, requests) = room(3);
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        room.mark_trailers_ready();
        let stale_gen = room.state_generation;

        // Authoritative Unpause arrives before the delayed RefreshGroup reply returns.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: None,
            command: CommandKind::Unpause,
            position_secs: Some(0.),
            when_utc_ms: None,
            emitted_at_ms: None,
        }))
        .unwrap();
        let directives = room.poll_events(0., true, false, true, None);
        assert_eq!(directives[0], SyncDirective::FinishPreShow);
        assert!(matches!(directives[1], SyncDirective::PlayAt { .. }));
        assert_eq!(room.group.state, GroupState::Playing);
        assert_ne!(room.state_generation, stale_gen);

        // Stale Paused reply from the pre-Unpause RefreshGroup must be rejected.
        let (reply_tx, reply_rx) = mpsc::channel();
        room.replies = reply_rx;
        reply_tx
            .send(Reply::GroupState {
                state: GroupState::Paused,
                generation: stale_gen,
            })
            .unwrap();
        assert!(room.poll_events(0., false, false, true, None).is_empty());
        assert_eq!(room.group.state, GroupState::Playing);
        assert!(!room.paused_for_trailers);

        flush(&room);
        room.leave();
        check(requests, &["Buffering", "Ready", "Leave"]);
    }

    #[test]
    fn begin_trailer_hold_preserves_authoritative_unpause_received_during_guest_load() {
        let (mut room, tx, requests) = room(1);
        room.group.state = GroupState::Waiting;
        // Guest is still negotiating stream (buffering=true) when Unpause arrives.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: None,
            command: CommandKind::Unpause,
            position_secs: Some(4.),
            when_utc_ms: None,
            emitted_at_ms: None,
        }))
        .unwrap();
        assert!(room.poll_events(0., true, true, true, None).is_empty());
        assert!(room.has_authoritative_start());
        assert_eq!(room.group.state, GroupState::Playing);

        // Calling begin_trailer_hold after Unpause must be a no-op and preserve scheduled_play.
        room.begin_trailer_hold();
        assert_eq!(room.trailer_hold, TrailerHold::Inactive);
        assert!(room.has_authoritative_start());

        // Once guest finishes buffering, PlayAt fires immediately without entering trailers.
        let directives = room.poll_events(0., true, false, true, None);
        assert!(matches!(
            directives.as_slice(),
            [SyncDirective::PlayAt { position_secs, .. }] if *position_secs >= 4.
        ));

        room.leave();
        check(requests, &["Leave"]);
    }

    #[test]
    fn reconnecting_while_ready_and_paused_still_resends_ready() {
        let (mut room, tx, requests) = room(3);
        room.group.state = GroupState::Paused;
        room.begin_trailer_hold();
        assert!(room.paused_for_trailers);
        room.mark_trailers_ready();
        assert_eq!(room.trailer_hold, TrailerHold::ReadyWaitingForGroup);

        // Simulate reconnect reconciliation for the same item while paused_for_trailers is true.
        room.force_queue_reconcile = true;
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 0.,
            is_playing: false,
        })))
        .unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());

        flush(&room);
        room.leave();
        check(requests, &["Ready", "Ready", "Leave"]);
    }

    #[test]
    fn same_item_restart_while_ready_clears_hold_resends_ready_and_rejects_stale_refresh() {
        let (mut room, tx, requests) = room(5);
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        room.mark_trailers_ready();
        assert_eq!(room.trailer_hold, TrailerHold::ReadyWaitingForGroup);
        let pre_restart_gen = room.state_generation;

        // Same-item SetCurrentItem restart arrives while already ReadyWaitingForGroup.
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "SetCurrentItem".into(),
            playlist: vec![PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 0.,
            is_playing: true,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, true, true, None),
            [SyncDirective::LoadItem {
                item_id: "item".into(),
                start_position_secs: 0.,
                autoplay: true,
            }]
        );
        assert_eq!(room.trailer_hold, TrailerHold::Inactive);
        assert_ne!(room.state_generation, pre_restart_gen);

        // Stale RefreshGroup reply from before the restart must be rejected.
        let (reply_tx, reply_rx) = mpsc::channel();
        room.replies = reply_rx;
        reply_tx
            .send(Reply::GroupState {
                state: GroupState::Paused,
                generation: pre_restart_gen,
            })
            .unwrap();
        // Once the restarted item finishes buffering, Ready is sent cleanly (not stranded).
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert_eq!(room.group.state, GroupState::Waiting);
        assert!(!room.paused_for_trailers);

        flush(&room);
        room.leave();
        check(
            requests,
            &["Buffering", "Ready", "Buffering", "Ready", "Leave"],
        );
    }

    #[test]
    fn same_item_new_playlist_sentinel_change_restarts_and_emits_load_item() {
        let (mut room, tx, requests) = room(4);
        room.playlist_item_id.clear();
        room.playing_item_id = None;

        // Initial NewPlaylist at 0.0 (cinema eligible).
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: 0.,
            is_playing: true,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, true, true, None),
            [SyncDirective::LoadItem {
                item_id: "item".into(),
                start_position_secs: 0.,
                autoplay: true,
            }]
        );

        // Same-item NewPlaylist changing from 0.0 to SKIP_CINEMA_SENTINEL_SECS must NOT
        // early-return despite both normalizing to 0.0; it must emit LoadItem with the sentinel.
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "NewPlaylist".into(),
            playlist: vec![PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
            playing_item_index: Some(0),
            start_position_secs: SKIP_CINEMA_SENTINEL_SECS,
            is_playing: true,
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, true, true, None),
            [SyncDirective::LoadItem {
                item_id: "item".into(),
                start_position_secs: SKIP_CINEMA_SENTINEL_SECS,
                autoplay: true,
            }]
        );
        assert_eq!(room.start_position, 0.);
        assert!(room.last_queue_skip_cinema);

        // Ready is still reported once buffering completes.
        assert!(room.poll_events(0., true, false, true, None).is_empty());

        flush(&room);
        room.leave();
        check(requests, &["Buffering", "Buffering", "Ready", "Leave"]);
    }

    #[test]
    fn pause_at_changed_position_in_same_poll_blocks_premature_ready() {
        let (mut room, tx, requests) = room(2);
        room.group.state = GroupState::Waiting;
        room.local_buffering = true;

        // Buffering clears (true -> false) in the same poll that receives PauseAt(900.)
        // while the player's cached position is still 0.0. Ready must NOT be sent at 0.0.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: None,
            command: CommandKind::Pause,
            position_secs: Some(900.),
            when_utc_ms: None,
            emitted_at_ms: None,
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::PauseAt(900.)]
        );
        assert!(room.local_buffering);

        // Once the player actually lands at 900. and buffering is false, Ready is sent at 900.
        assert!(room.poll_events(900., true, false, true, None).is_empty());
        assert!(!room.local_buffering);

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        assert_eq!(sent.len(), 4);
        assert!(sent[2].0.starts_with("POST /base/SyncPlay/Ready "));
        assert_eq!(sent[2].1["PositionTicks"], 9_000_000_000_i64);
        assert!(sent[3].0.starts_with("POST /base/SyncPlay/Leave "));
    }

    #[test]
    fn pause_at_changed_position_while_waiting_retargets_seek_wait() {
        let (mut room, tx, requests) = room(2);
        room.group.state = GroupState::Waiting;
        room.seek_wait = Some(SeekWait::Player {
            target: 900.,
            since: Instant::now() - Duration::from_secs(7),
        });
        room.local_buffering = true;

        // A changed Pause(0.) while Waiting must retarget SeekWait::Player from 900. to 0.
        // instead of letting the old 6s timeout send a stale Ready(900.).
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: None,
            command: CommandKind::Pause,
            position_secs: Some(0.),
            when_utc_ms: None,
            emitted_at_ms: None,
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(900., true, false, true, None),
            [SyncDirective::PauseAt(0.)]
        );
        assert!(room.local_buffering);
        // Even on the next poll while player is still at 900., Ready must NOT fire.
        assert!(room.poll_events(900., true, false, true, None).is_empty());
        assert!(room.local_buffering);
        // Once the player lands at 0., Ready(0.) is reported.
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert!(!room.local_buffering);

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        assert_eq!(sent.len(), 4);
        assert!(sent[2].0.starts_with("POST /base/SyncPlay/Ready "));
        assert_eq!(sent[2].1["PositionTicks"], 0);
        assert!(sent[3].0.starts_with("POST /base/SyncPlay/Leave "));
    }

    #[test]
    fn seek_during_playing_trailers_defers_ready_until_feature_seeks() {
        let (mut room, tx, requests) = room(4);
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        assert_eq!(room.trailer_hold, TrailerHold::PlayingTrailers);

        // Remote member seeks to 300s while trailers are playing.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(300.),
        }))
        .unwrap();
        assert!(room.poll_events(0., true, true, true, None).is_empty());
        assert_eq!(room.start_position, 300.);

        // Trailers finish with feature player still at 0s: must request a seek to 300s
        // instead of reporting Ready(300s) while still at 0s.
        assert_eq!(room.finish_trailers_or_seek(0.), Some(300.));
        assert_eq!(room.trailer_hold, TrailerHold::ReadyWaitingForGroup);
        assert!(room.local_buffering);
        // Polling while still at 0s must not send Ready.
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert!(room.local_buffering);
        // Once feature player lands at 300s, Ready(300s) is sent.
        assert!(room.poll_events(300., true, false, true, None).is_empty());
        assert!(!room.local_buffering);

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        let ready: Vec<i64> = sent
            .iter()
            .filter(|(req, _)| req.contains("/SyncPlay/Ready"))
            .map(|(_, body)| body["PositionTicks"].as_i64().unwrap())
            .collect();
        assert_eq!(ready, vec![3_000_000_000_i64]);
    }

    #[test]
    fn reconnect_during_pending_trailer_seek_preserves_wait_without_premature_ready() {
        let (mut room, tx, requests) = room(6);
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        room.mark_trailers_ready();

        // Seek to 300s arms SeekWait::Player without sending Ready yet.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(300.),
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(300.)]
        );
        assert!(room.local_buffering);

        // Reconnect and reconcile the same item while still seeking to 300s:
        // must preserve SeekWait::Player and NOT send a premature Ready(300s).
        room.force_queue_reconcile = true;
        let mut q = PlayQueueUpdate {
            reason: "Rejoin".into(),
            playing_item_index: Some(0),
            start_position_secs: 300.,
            is_playing: false,
            playlist: vec![PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
        };
        tx.send(SocketEvent::GroupUpdate {
            group_id: Some("room".into()),
            update: GroupUpdate::PlayQueue(q.clone()),
        })
        .unwrap();
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert!(room.local_buffering);
        assert!(matches!(
            room.seek_wait,
            Some(SeekWait::Player { target, .. }) if (target - 300.).abs() < 0.01
        ));

        // If another reconnect shows the group moved to 450s, retarget and emit Seek(450s).
        room.force_queue_reconcile = true;
        q.start_position_secs = 450.;
        tx.send(SocketEvent::GroupUpdate {
            group_id: Some("room".into()),
            update: GroupUpdate::PlayQueue(q),
        })
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(450.)]
        );
        assert!(room.local_buffering);

        // Once the player actually lands at 450s, Ready(450s) is sent.
        assert!(room.poll_events(450., true, false, true, None).is_empty());
        assert!(!room.local_buffering);

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        let ready: Vec<i64> = sent
            .iter()
            .filter(|(req, _)| req.contains("/SyncPlay/Ready"))
            .map(|(_, body)| body["PositionTicks"].as_i64().unwrap())
            .collect();
        // First Ready was mark_trailers_ready (0s), second Ready only after landing at 450s.
        assert_eq!(ready, vec![0, 4_500_000_000_i64]);
    }

    #[test]
    fn failed_trailer_seek_reconnect_rearms_seek_instead_of_false_ready() {
        let (mut room, tx, requests) = room(5);
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        room.mark_trailers_ready();

        // Seek to 300s arms SeekWait::Player; then transcode negotiation fails.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(300.),
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(300.)]
        );
        room.abort_seek_wait();
        assert!(!room.has_pending_seek_wait());

        // Same-item reconnect at the failed 300s target must NOT report Ready(300s);
        // it must retry Seek(300s) and require player confirmation first.
        room.force_queue_reconcile = true;
        tx.send(SocketEvent::GroupUpdate {
            group_id: Some("room".into()),
            update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                reason: "Rejoin".into(),
                playing_item_index: Some(0),
                start_position_secs: 300.,
                is_playing: false,
                playlist: vec![PlayQueueItem {
                    item_id: "item".into(),
                    playlist_item_id: "playlist".into(),
                }],
            }),
        })
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(300.)]
        );
        assert!(room.local_buffering);
        assert!(room.has_pending_seek_wait());
        // Still at 0s -> must NOT send Ready.
        assert!(room.poll_events(0., true, false, true, None).is_empty());
        assert!(room.local_buffering);
        // Once the retry lands at 300s -> sends Ready(300s).
        assert!(room.poll_events(300., true, false, true, None).is_empty());
        assert!(!room.local_buffering);

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        let ready: Vec<i64> = sent
            .iter()
            .filter(|(req, _)| req.contains("/SyncPlay/Ready"))
            .map(|(_, body)| body["PositionTicks"].as_i64().unwrap())
            .collect();
        // First Ready was mark_trailers_ready (0s), second Ready only after retry landed at 300s.
        assert_eq!(ready, vec![0, 3_000_000_000_i64]);
    }

    #[test]
    fn trailer_seek_paused_then_failed_does_not_send_false_ready_on_reconnect() {
        let (mut room, tx, requests) = room(4);
        room.group.state = GroupState::Waiting;
        room.begin_trailer_hold();
        room.mark_trailers_ready();

        // 1. Seek(300.) arms SeekWait::Player.
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Seek,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(300.),
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(300.)]
        );
        assert!(room.has_pending_seek_wait());

        // 2. Group transitions to Paused and sends Pause(300.) while transcode is still in flight.
        tx.send(group_event(GroupUpdate::StateUpdate {
            state: GroupState::Paused,
            reason: "Pause".into(),
        }))
        .unwrap();
        tx.send(SocketEvent::Command(SyncPlayCommand {
            group_id: "room".into(),
            playlist_item_id: Some("playlist".into()),
            command: CommandKind::Pause,
            when_utc_ms: None,
            emitted_at_ms: None,
            position_secs: Some(300.),
        }))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, true, true, None),
            [SyncDirective::PauseAt(300.)]
        );
        // Pending player confirmation must survive Pause.
        assert!(room.has_pending_seek_wait());

        // 3. Transcode negotiation fails -> abort_seek_wait records seek_failed.
        room.abort_seek_wait();
        assert!(!room.has_pending_seek_wait());

        // 4. Same-position reconnect at 300s must NOT send false Ready(300s);
        //    it must re-arm SeekWait::Player and emit Seek(300s).
        room.force_queue_reconcile = true;
        tx.send(SocketEvent::GroupUpdate {
            group_id: Some("room".into()),
            update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                reason: "Rejoin".into(),
                playing_item_index: Some(0),
                start_position_secs: 300.,
                is_playing: false,
                playlist: vec![PlayQueueItem {
                    item_id: "item".into(),
                    playlist_item_id: "playlist".into(),
                }],
            }),
        })
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::Seek(300.)]
        );
        assert!(room.has_pending_seek_wait());

        // 5. Retry lands at 300s even while local group state is still Paused -> Ready(300s) is sent.
        assert!(room.poll_events(300., true, false, true, None).is_empty());
        assert!(!room.has_pending_seek_wait());

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        let ready: Vec<i64> = sent
            .iter()
            .filter(|(req, _)| req.contains("/SyncPlay/Ready"))
            .map(|(_, body)| body["PositionTicks"].as_i64().unwrap())
            .collect();
        assert_eq!(ready, vec![0, 3_000_000_000_i64]);
    }

    #[test]
    fn rejoin_paused_group_with_seek_sends_ready_without_state_update() {
        let (mut room, tx, requests) = room(2);
        room.rejoining = true;
        room.force_queue_reconcile = true;

        // Jellyfin sends GroupJoined { state: Paused } followed by PlayQueue(300s)
        // without sending StateUpdate(Waiting) to the joining session.
        tx.send(group_event(GroupUpdate::GroupJoined(SyncPlayGroup {
            group_id: "room".into(),
            group_name: "Movie night".into(),
            state: GroupState::Paused,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        })))
        .unwrap();
        tx.send(group_event(GroupUpdate::PlayQueue(PlayQueueUpdate {
            reason: "Rejoin".into(),
            playing_item_index: Some(0),
            start_position_secs: 300.,
            is_playing: false,
            playlist: vec![PlayQueueItem {
                item_id: "item".into(),
                playlist_item_id: "playlist".into(),
            }],
        })))
        .unwrap();
        assert_eq!(
            room.poll_events(0., true, false, true, None),
            [SyncDirective::LoadItem {
                item_id: "item".into(),
                start_position_secs: 300.,
                autoplay: false,
            }]
        );
        assert_eq!(room.group.state, GroupState::Paused);

        // UI arms confirmation for the reconciliation seek to 300s.
        room.expect_seek_confirmation(300.);
        assert!(room.has_pending_seek_wait());

        // Once the player lands at 300s, Ready(300s) MUST be sent even though local
        // group.state is still Paused, and seek_wait must clear (no SeekWait::Group retries).
        assert!(room.poll_events(300., true, false, true, None).is_empty());
        assert!(!room.has_pending_seek_wait());
        assert!(!room.local_buffering);

        flush(&room);
        room.leave();
        let sent = requests.join().unwrap();
        assert_eq!(sent.len(), 4);
        assert!(sent[2].0.starts_with("POST /base/SyncPlay/Ready "));
        assert_eq!(sent[2].1["PositionTicks"], 3_000_000_000_i64);
        assert!(sent[3].0.starts_with("POST /base/SyncPlay/Leave "));
    }
}
