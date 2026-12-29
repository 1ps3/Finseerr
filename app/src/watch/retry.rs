//! Friendly in-player playback recovery with same-account safety, explicit
//! cross-server switching, source/quality picker integration, and bounded
//! on-demand reconnect/wake without background polling or first-frame timeouts.
use super::*;
use gpui::{Role, ScrollHandle};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_REASON_CHARS: usize = 240;
const WAKE_RETRY_DELAY: Duration = Duration::from_millis(1200);
const CANCEL_POLL_SLICE: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FailureKind {
    /// Server declined HTTP byte-range resume; saved position was protected.
    ResumeUnsupported,
    /// Session expired, revoked, disconnected, or denied (401/403).
    AuthRequired,
    /// Server unreachable, waking, timed out, or connection dropped.
    Connection,
    /// Player runtime, decoder, renderer, or stream failure.
    Playback,
}

#[derive(Clone)]
struct PlaybackTarget {
    server: Server,
    movie: Movie,
    source: jellyfin::Source,
    quality_mode: jellyfin::QualityMode,
    allow_conversion: bool,
    initial_resume: f64,
    art: Option<artwork::Artwork>,
}

impl PlaybackTarget {
    fn is_valid_feature(&self) -> bool {
        !self.movie.series
            && jellyfin::valid_id(&self.movie.id)
            && jellyfin::valid_id(&self.source.id)
            && jellyfin::valid_id(self.server.server_id())
            && jellyfin::valid_id(self.server.user_id())
            && self.movie.sources.iter().any(|s| s.id == self.source.id)
    }
}

impl Retry {
    pub(crate) fn active_target(
        &self,
    ) -> Option<(Server, Movie, jellyfin::Source, Option<artwork::Artwork>)> {
        let t = self.captured.as_ref()?;
        Some((
            t.server.clone(),
            t.movie.clone(),
            t.source.clone(),
            t.art.clone(),
        ))
    }

    pub(crate) fn on_jellyfin_account_removed(&mut self, server_id: &str) {
        let Some(failure) = self.failure.as_mut() else {
            return;
        };
        if failure
            .conversion
            .as_ref()
            .is_some_and(|pending| pending.server.id == server_id)
        {
            failure.conversion = None;
            failure.reason = "The selected server is no longer connected.".into();
        }
        if let CrossServerState::Ready { copies, .. } = &mut failure.cross_server {
            copies.retain(|copy| copy.server.id != server_id);
        }
    }
}

struct PendingConversion {
    server: Server,
    movie: Movie,
    source: jellyfin::Source,
    stream: Box<jellyfin::Stream>,
    explanation: String,
    resume_position: f64,
    cross_server: bool,
}

#[derive(Clone)]
struct CrossServerCopy {
    server: Server,
    movie: Movie,
}

#[derive(Default)]
enum CrossServerState {
    #[default]
    Idle,
    Searching,
    Ready {
        copies: Vec<CrossServerCopy>,
        errors: Vec<String>,
    },
}

struct FailureState {
    kind: FailureKind,
    reason: String,
    resume_position: f64,
    retrying: bool,
    retry_status: Option<String>,
    conversion: Option<PendingConversion>,
    cross_server: CrossServerState,
    source_picker_open: bool,
    cancel_retry: Arc<AtomicBool>,
    cancel_servers: Arc<AtomicBool>,
    retry_token: u64,
    servers_token: u64,
}

impl FailureState {
    fn new(kind: FailureKind, reason: String, resume_position: f64) -> Self {
        Self {
            kind,
            reason,
            resume_position,
            retrying: false,
            retry_status: None,
            conversion: None,
            cross_server: CrossServerState::Idle,
            source_picker_open: false,
            cancel_retry: Arc::new(AtomicBool::new(false)),
            cancel_servers: Arc::new(AtomicBool::new(false)),
            retry_token: 0,
            servers_token: 0,
        }
    }

    fn cancel_in_flight(&mut self) {
        self.cancel_retry.store(true, Ordering::Release);
        self.cancel_servers.store(true, Ordering::Release);
        self.retry_token = self.retry_token.wrapping_add(1);
        self.servers_token = self.servers_token.wrapping_add(1);
        self.retrying = false;
        self.retry_status = None;
        if matches!(self.cross_server, CrossServerState::Searching) {
            self.cross_server = CrossServerState::Idle;
        }
    }

    fn heading(&self) -> &'static str {
        match self.kind {
            FailureKind::ResumeUnsupported => "Can’t resume this copy",
            FailureKind::AuthRequired => "Sign-in required to continue",
            FailureKind::Connection => "Connection interrupted",
            FailureKind::Playback => "Playback stopped",
        }
    }

    fn summary_title(&self, target: &PlaybackTarget) -> String {
        match self.kind {
            FailureKind::ResumeUnsupported => "Saved position protected".into(),
            FailureKind::AuthRequired => format!("{} rejected this session", target.server.name),
            FailureKind::Connection => format!("Lost contact with {}", target.server.name),
            FailureKind::Playback => "Could not keep playing this stream".into(),
        }
    }

    fn description(&self, target: &PlaybackTarget, compact: bool) -> String {
        let base = if self.reason.is_empty() {
            "Playback stopped unexpectedly. Retry or choose another source.".to_string()
        } else {
            self.reason.clone()
        };
        if compact {
            return base;
        }
        match self.kind {
            FailureKind::ResumeUnsupported if self.resume_position > 0. => {
                format!(
                    "{base} Switch to another source or server to resume at {}, or start from the beginning.",
                    time(self.resume_position)
                )
            }
            FailureKind::AuthRequired => {
                format!(
                    "{base} FinSeerr will not switch accounts automatically. Reconnect {} in Settings or choose another server.",
                    target.server.name
                )
            }
            FailureKind::Connection if self.resume_position > 0. => {
                format!(
                    "{base} Retry to reconnect and resume at {}, or switch source or server.",
                    time(self.resume_position)
                )
            }
            FailureKind::Playback if self.resume_position > 0. => {
                format!(
                    "{base} Retry to resume at {}, or choose another source or quality.",
                    time(self.resume_position)
                )
            }
            _ => base,
        }
    }
}

pub(crate) struct Retry {
    captured: Option<PlaybackTarget>,
    failure: Option<FailureState>,
    generation: u64,
    scroll: ScrollHandle,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            captured: None,
            failure: None,
            generation: 0,
            scroll: ScrollHandle::new(),
        }
    }
}

impl Drop for Retry {
    fn drop(&mut self) {
        self.cancel_pending();
    }
}

impl Retry {
    /// Retain the exact Jellyfin feature server, movie, source, quality mode and
    /// artwork when playback starts. Trailers and invalid targets are ignored.
    pub(super) fn capture(
        &mut self,
        server: &Server,
        movie: &Movie,
        source: &jellyfin::Source,
        stream: &jellyfin::Stream,
        art: Option<artwork::Artwork>,
    ) {
        self.cancel_pending();
        self.failure = None;
        let target = PlaybackTarget {
            server: server.clone(),
            movie: movie.clone(),
            source: source.clone(),
            quality_mode: stream.quality,
            allow_conversion: stream.method != "DirectPlay",
            initial_resume: sanitize_position(movie.resume, movie.duration),
            art,
        };
        self.captured = target.is_valid_feature().then_some(target);
    }

    /// Abort any in-flight reconnect/wake or cross-server lookup without
    /// discarding the captured feature target.
    pub(super) fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(failure) = &mut self.failure {
            failure.cancel_in_flight();
        }
    }

    /// Fully clear recovery and captured target state on playback stop/exit.
    pub(super) fn clear(&mut self) {
        self.cancel_pending();
        self.failure = None;
        self.captured = None;
    }

    /// True while the friendly recovery UI is active for a failed feature.
    pub(crate) fn is_active(&self) -> bool {
        self.failure.is_some() && self.captured.is_some()
    }

    /// True while a background recovery retry or cross-server search is in flight.
    pub(crate) fn has_pending_work(&self) -> bool {
        self.failure
            .as_ref()
            .is_some_and(|f| f.retrying || matches!(f.cross_server, CrossServerState::Searching))
    }

    pub(crate) fn sign_in_target(&self) -> Option<&Server> {
        let failure = self.failure.as_ref()?;
        if failure.kind != FailureKind::AuthRequired || failure.retrying {
            return None;
        }
        Some(&self.captured.as_ref()?.server)
    }

    pub(crate) fn accepts_sign_in(&self, server: &Server) -> bool {
        self.sign_in_target()
            .is_some_and(|target| is_same_account(server, target))
    }

    pub(crate) fn signed_in(&mut self, server: &Server) {
        self.cancel_pending();
        if let (Some(target), Some(failure)) = (&mut self.captured, &mut self.failure) {
            target.server = server.clone();
            *failure = FailureState::new(
                FailureKind::Playback,
                "Signed in again. Choose Retry to continue from your saved position.".into(),
                failure.resume_position,
            );
        }
    }

    /// Clear source-picker recovery binding when the picker closes without starting playback.
    pub(crate) fn end_source_picker(&mut self) {
        if let Some(failure) = &mut self.failure {
            failure.source_picker_open = false;
        }
    }

    /// Preserve the failed feature's resume position when the viewer explicitly
    /// opens the source picker from recovery and chooses either a version on the
    /// same account/item or a verified provider-ID match of the same movie on
    /// another server.
    pub(crate) fn override_resume(&self, server: &Server, movie: &Movie) -> Option<f64> {
        let target = self.captured.as_ref()?;
        let failure = self.failure.as_ref()?;
        if !failure.source_picker_open || failure.resume_position <= 0. {
            return None;
        }
        let same_item = is_same_account(server, &target.server) && movie.id == target.movie.id;
        let verified_other_server =
            is_other_server(server, &target.server) && same_verified_movie(&target.movie, movie);
        if !same_item && !verified_other_server {
            return None;
        }
        resume_for_target(failure.resume_position, movie.duration)
    }

    fn has_valid_target(&self) -> bool {
        self.captured
            .as_ref()
            .is_some_and(PlaybackTarget::is_valid_feature)
    }
}

enum RetryOutcome {
    Ready(Box<(Server, jellyfin::StreamOffer, bool)>),
    AuthRequired { message: String, revoked: bool },
    Failed { kind: FailureKind, message: String },
    Cancelled,
}

fn sanitize_reason(raw: &str) -> String {
    const FALLBACK: &str = "Playback stopped unexpectedly. Retry or choose another source.";
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .take(MAX_REASON_CHARS)
        .collect();
    if cleaned.is_empty() {
        return FALLBACK.into();
    }
    let lower = cleaned.to_ascii_lowercase();
    for forbidden in [
        "http://",
        "https://",
        "token=",
        "api_key=",
        "apikey=",
        "access_token=",
        "authorization:",
        "mediabrowser ",
    ] {
        if lower.contains(forbidden) {
            return FALLBACK.into();
        }
    }
    cleaned
}

fn classify_failure(reason: &str) -> FailureKind {
    let lower = reason.to_ascii_lowercase();
    if lower.contains("byte ranges") || lower.contains("byte-range") {
        return FailureKind::ResumeUnsupported;
    }
    if lower.contains("rejected the sign-in")
        || lower.contains("denied access")
        || lower.contains("expired")
        || lower.contains("revoked")
        || lower.contains("valid playback session")
        || lower.contains("no longer connected")
        || lower.contains("http 401")
        || lower.contains("http 403")
    {
        return FailureKind::AuthRequired;
    }
    if lower.contains("couldn’t reach")
        || lower.contains("couldn't reach")
        || lower.contains("too long")
        || lower.contains("timed out")
        || lower.contains("interrupted")
        || lower.contains("offline")
        || lower.contains("connection")
        || lower.contains("http 5")
    {
        return FailureKind::Connection;
    }
    FailureKind::Playback
}

fn is_non_retryable_negotiate_error(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("did not return this version")
        || lower.contains("declined direct play")
        || lower.contains("compatible progressive stream")
        || lower.contains("couldn’t find this item")
        || lower.contains("couldn't find this item")
        || lower.contains("redirected the request")
        || lower.contains("select a copy from the current library")
        || lower.contains("http 400")
        || lower.contains("http 404")
}

fn sanitize_position(seconds: f64, duration: f64) -> f64 {
    if !seconds.is_finite() || seconds <= 0. {
        return 0.;
    }
    if duration.is_finite() && duration > 0. {
        if duration <= 1. {
            return 0.;
        }
        if seconds >= duration {
            return (duration - 1.).max(0.);
        }
    }
    seconds
}

fn resolve_resume_position(
    live_position: f64,
    live_duration: f64,
    target_duration: f64,
    initial_resume: f64,
    had_frame: bool,
    in_pre_show: bool,
    resume_unsupported: bool,
) -> f64 {
    let duration = if live_duration.is_finite() && live_duration > 0. {
        live_duration
    } else if target_duration.is_finite() && target_duration > 0. {
        target_duration
    } else {
        0.
    };
    if in_pre_show || resume_unsupported {
        return sanitize_position(initial_resume, duration);
    }
    if had_frame {
        if live_position.is_finite() && live_position >= 0. {
            return sanitize_position(live_position, duration);
        }
        return sanitize_position(initial_resume, duration);
    }
    if live_position.is_finite() && live_position > 0. {
        sanitize_position(live_position, duration)
    } else {
        sanitize_position(initial_resume, duration)
    }
}

/// Compute a safe resume position for a target copy. Refuses to seek past EOF
/// when another server has a significantly shorter cut.
fn resume_for_target(resume_position: f64, target_duration: f64) -> Option<f64> {
    if !resume_position.is_finite() || resume_position <= 0. {
        return None;
    }
    if target_duration.is_finite() && target_duration > 0. {
        if resume_position < target_duration - 0.5 {
            Some(resume_position)
        } else if resume_position <= target_duration + 2.0 && target_duration > 2.0 {
            Some((target_duration - 1.0).max(0.0))
        } else {
            None
        }
    } else {
        Some(resume_position)
    }
}

/// Strict same-account check: identical composite account ID, server ID, and user ID.
fn is_same_account(candidate: &Server, target: &Server) -> bool {
    candidate.id == target.id
        && candidate.server_id() == target.server_id()
        && candidate.user_id() == target.user_id()
}

/// True only for a genuinely different Jellyfin server, never another user on the same server.
fn is_other_server(candidate: &Server, target: &Server) -> bool {
    candidate.server_id() != target.server_id() && candidate.id != target.id
}

fn has_reliable_provider_key(movie: &Movie) -> bool {
    if movie.series {
        return false;
    }
    match movie
        .key
        .strip_prefix("movie:")
        .and_then(|rest| rest.split_once(':'))
    {
        Some(("tmdb", id)) => id
            .parse::<u64>()
            .is_ok_and(|n| n != 0 && n.to_string() == id),
        Some(("imdb", id)) => id.strip_prefix("tt").is_some_and(|digits| {
            (7..=12).contains(&digits.len())
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits.bytes().any(|b| b != b'0')
        }),
        _ => false,
    }
}

fn same_verified_movie(a: &Movie, b: &Movie) -> bool {
    !a.series && !b.series && has_reliable_provider_key(a) && a.key == b.key
}

fn sleep_cancellable(duration: Duration, cancel: &AtomicBool) -> bool {
    if cancel.load(Ordering::Acquire) {
        return false;
    }
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(CANCEL_POLL_SLICE));
    }
    !cancel.load(Ordering::Acquire)
}

fn attempt_same_account_retry(
    server: Server,
    target: PlaybackTarget,
    resume_position: f64,
    request: jellyfin::StreamRequest,
    cancel: Arc<AtomicBool>,
) -> RetryOutcome {
    attempt_same_account_retry_with_delay(
        server,
        target,
        resume_position,
        request,
        cancel,
        WAKE_RETRY_DELAY,
    )
}

fn attempt_same_account_retry_with_delay(
    server: Server,
    target: PlaybackTarget,
    resume_position: f64,
    request: jellyfin::StreamRequest,
    cancel: Arc<AtomicBool>,
    wake_delay: Duration,
) -> RetryOutcome {
    if cancel.load(Ordering::Acquire) {
        return RetryOutcome::Cancelled;
    }
    if !target.is_valid_feature() || !is_same_account(&server, &target.server) {
        return RetryOutcome::AuthRequired {
            message: "This Jellyfin account is no longer active for this movie.".into(),
            revoked: false,
        };
    }

    let mut movie = target.movie.clone();
    movie.resume = sanitize_position(resume_position, movie.duration);

    // Fast path: reuse the verified live account for a fresh PlaySessionId & stream route.
    match server.negotiate_stream(&movie, &target.source, request) {
        Ok(offer) => {
            return RetryOutcome::Ready(Box::new((server, offer, false)));
        }
        Err(first_error) => {
            if cancel.load(Ordering::Acquire) {
                return RetryOutcome::Cancelled;
            }
            let first_clean = sanitize_reason(&first_error);
            if classify_failure(&first_clean) == FailureKind::AuthRequired {
                return RetryOutcome::AuthRequired {
                    message: first_clean,
                    revoked: true,
                };
            }
            if is_non_retryable_negotiate_error(&first_clean) {
                return RetryOutcome::Failed {
                    kind: FailureKind::Playback,
                    message: first_clean,
                };
            }
        }
    }

    // Reconnect/wake path: create a fresh HTTP client via Server::restore (verifying
    // server ID + user ID) to recover from OS sleep/wake, dropped sockets, or a waking server.
    // Bounded to at most one wake pause + one follow-up attempt; zero background polling.
    let address = server.address();
    let expected_server_id = server.server_id().to_owned();
    let expected_user_id = server.user_id().to_owned();
    let device_id = server.device_id().to_owned();
    let token = server.token().to_owned();

    let mut last_unavailable =
        "Couldn’t reach Jellyfin. Check the address, network and certificate.".to_string();
    let mut users_me_missing = false;

    for attempt in 0..2 {
        if cancel.load(Ordering::Acquire) {
            return RetryOutcome::Cancelled;
        }
        if attempt == 1 && !sleep_cancellable(wake_delay, &cancel) {
            return RetryOutcome::Cancelled;
        }
        match Server::restore(
            &address,
            &expected_server_id,
            &expected_user_id,
            &device_id,
            &token,
        ) {
            Ok(fresh) => {
                if !is_same_account(&fresh, &target.server) {
                    return RetryOutcome::AuthRequired {
                        message: "This server did not match the signed-in Jellyfin account.".into(),
                        revoked: false,
                    };
                }
                if cancel.load(Ordering::Acquire) {
                    return RetryOutcome::Cancelled;
                }
                match fresh.negotiate_stream(&movie, &target.source, request) {
                    Ok(offer) => {
                        return RetryOutcome::Ready(Box::new((fresh, offer, true)));
                    }
                    Err(err) => {
                        let clean = sanitize_reason(&err);
                        let kind = classify_failure(&clean);
                        if kind == FailureKind::AuthRequired {
                            return RetryOutcome::AuthRequired {
                                message: clean,
                                revoked: true,
                            };
                        }
                        if is_non_retryable_negotiate_error(&clean) || attempt == 1 {
                            return RetryOutcome::Failed {
                                kind,
                                message: clean,
                            };
                        }
                        last_unavailable = clean;
                    }
                }
            }
            Err(jellyfin::RestoreError::Rejected(msg)) => {
                return RetryOutcome::AuthRequired {
                    message: sanitize_reason(&msg),
                    revoked: true,
                };
            }
            Err(jellyfin::RestoreError::Unavailable(msg)) => {
                let clean = sanitize_reason(&msg);
                if clean.contains("HTTP 404") {
                    users_me_missing = true;
                }
                last_unavailable = clean;
            }
        }
    }

    // Minimal servers/fixtures that omit /Users/Me may still accept PlaybackInfo after wake.
    if users_me_missing
        && !cancel.load(Ordering::Acquire)
        && let Ok(offer) = server.negotiate_stream(&movie, &target.source, request)
    {
        return RetryOutcome::Ready(Box::new((server, offer, false)));
    }

    RetryOutcome::Failed {
        kind: FailureKind::Connection,
        message: last_unavailable,
    }
}

fn find_cross_server_copies(
    candidates: Vec<Server>,
    target: PlaybackTarget,
    cancel: Arc<AtomicBool>,
) -> Option<(Vec<CrossServerCopy>, Vec<String>)> {
    if !has_reliable_provider_key(&target.movie) {
        return Some((Vec::new(), Vec::new()));
    }
    let mut copies = Vec::new();
    let mut errors = Vec::new();
    for server in candidates {
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        if !is_other_server(&server, &target.server) {
            continue;
        }
        match server.matching(&target.movie) {
            Ok(items) => {
                for movie in items {
                    if same_verified_movie(&target.movie, &movie) && !movie.sources.is_empty() {
                        copies.push(CrossServerCopy {
                            server: server.clone(),
                            movie,
                        });
                    }
                }
            }
            Err(_) => {
                errors.push(format!("Could not check {} for this movie.", server.name));
            }
        }
    }
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    Some((copies, errors))
}

pub(super) fn format_metadata(
    server: &Server,
    movie: &Movie,
    source: &jellyfin::Source,
    stream: &jellyfin::Stream,
) -> String {
    let (method_label, quality_label) = match stream.method {
        "DirectPlay" if stream.quality == jellyfin::QualityMode::Original => {
            ("Direct Play".to_string(), "Original")
        }
        "DirectPlay" => ("Direct Play".to_string(), ""),
        "DirectStream" => ("Direct Stream".to_string(), "Remux"),
        _ => match (
            stream.capped_bitrate_bps,
            stream.transcode_reason.as_deref(),
        ) {
            (Some(cap), _) => (
                format!("Transcode · Auto {}", jellyfin::format_mbps_from_bps(cap)),
                "",
            ),
            (None, Some(codes)) => (
                format!("Transcode · {}", jellyfin::short_reason_label(codes)),
                "",
            ),
            (None, None) => ("Transcode · Source".to_string(), ""),
        },
    };
    let bitrate_label = if source.bitrate != "Unknown" {
        source.bitrate.clone()
    } else {
        stream
            .bitrate_bps
            .map(jellyfin::format_mbps_from_bps)
            .unwrap_or_else(|| source.bitrate.clone())
    };
    [
        movie.year.as_str(),
        method_label.as_str(),
        quality_label,
        bitrate_label.as_str(),
        server.name.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("  ·  ")
}

impl Session {
    /// Enter friendly in-player recovery when the feature player reports an error.
    /// Trailers are never retried as features; existing offline progress reporting
    /// is preserved by flushing active `Reports` through `take_session()`.
    pub(super) fn handle_playback_failure(
        &mut self,
        reason: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting {
            return;
        }
        self.media.cancel_quality_switch();
        let clean = sanitize_reason(&reason);
        let kind = classify_failure(&clean);
        let in_pre_show = self.watch.screening.pre_show();
        let had_frame = self.watch.image.is_some();
        let live_position = self.watch.state.position;
        let live_duration = self.watch.state.duration;

        if !self.watch.retry.has_valid_target() {
            self.finish_ended_playback(w, cx);
            self.fail(clean, cx);
            return;
        }

        if self.media.open()
            && let Some(dialog) = self.media.dialog.take()
        {
            let host = self.shell.overlays();
            if host.top(cx).is_some_and(|kind| kind.is_transient_popup()) {
                host.dismiss(w, cx);
            }
            host.dismiss_instance(dialog, w, cx);
        }
        self.tickets.stop();
        self.watch.screening.drop_images(w, cx);
        let from_series = self.came_from_series();
        let had_reports = if let Some(finish) = self.watch.take_session() {
            self.pending_stops.retain(|f| !f.0.is_finished());
            self.pending_stops.push(finish);
            true
        } else {
            false
        };

        // Keep the return destination, but discard the failed stream's segments and countdown.
        self.watch.episodes.from_series = from_series;
        let target = self.watch.retry.captured.clone().expect("validated above");
        let resume_position = resolve_resume_position(
            live_position,
            live_duration,
            target.movie.duration,
            target.initial_resume,
            had_frame,
            in_pre_show,
            kind == FailureKind::ResumeUnsupported,
        );
        if had_reports && kind != FailureKind::ResumeUnsupported {
            self.record_progress(&target.server.id, &target.movie.id, resume_position, false);
        }
        self.locked = false;
        self.error = None;
        self.watch.light = Default::default();
        self.watch.surface.set(None);
        self.watch.state.buffering = false;
        self.watch.state.paused = true;
        self.watch.state.position = resume_position;
        self.watch.retry.generation = self.watch.retry.generation.wrapping_add(1);
        self.watch.retry.failure = Some(FailureState::new(kind, clean, resume_position));
        self.watch.retry.scroll.set_offset(Default::default());
        w.focus(&self.watch.area, cx);
        cx.notify();
    }

    /// Handle keyboard input while the recovery UI is active. Returns `true`
    /// when recovery owns the player view so transport shortcuts do not fire.
    pub(super) fn handle_recovery_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.watch.retry.is_active() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" if crate::platform::fullscreen(w) => {
                crate::platform::toggle_fullscreen(w);
                cx.stop_propagation();
            }
            "escape" => {
                self.cancel_playback_recovery(w, cx);
                cx.stop_propagation();
            }
            "f" if !self.shell.is_compact() && !event.is_held => {
                crate::platform::toggle_fullscreen(w);
                cx.stop_propagation();
            }
            _ => {}
        }
        true
    }

    fn cancel_playback_recovery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.watch.retry.clear();
        self.finish_ended_playback(w, cx);
    }

    fn retry_playback(
        &mut self,
        mode_override: Option<jellyfin::QualityMode>,
        from_start: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting {
            return;
        }
        let Some(target) = self.watch.retry.captured.clone() else {
            return;
        };
        if !target.is_valid_feature() {
            return;
        }
        let Some((retrying, saved_position, failure_kind)) = self
            .watch
            .retry
            .failure
            .as_ref()
            .map(|f| (f.retrying, f.resume_position, f.kind))
        else {
            return;
        };
        if retrying {
            return;
        }

        // Strict same-account safety: never retry with another user or server.
        let Some(live_server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| is_same_account(s, &target.server))
        else {
            if let Some(failure) = self.watch.retry.failure.as_mut() {
                failure.kind = FailureKind::AuthRequired;
                failure.reason = "This Jellyfin account is no longer connected.".into();
                failure.conversion = None;
            }
            cx.notify();
            return;
        };

        let resume_position = if from_start { 0. } else { saved_position };
        let mode = mode_override.unwrap_or(target.quality_mode);
        let estimate = self
            .library
            .throughput
            .estimate(&live_server.id, Instant::now());
        let request = jellyfin::StreamRequest {
            mode,
            max_bitrate_bps: jellyfin::max_bitrate_for_mode(mode, estimate),
            allow_conversion: target.allow_conversion,
        };

        let generation = self.watch.retry.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let retry_token = {
            let Some(failure) = self.watch.retry.failure.as_mut() else {
                return;
            };
            failure.cancel_retry.store(true, Ordering::Release);
            failure.cancel_retry = cancel.clone();
            failure.retry_token = failure.retry_token.wrapping_add(1);
            failure.retrying = true;
            failure.conversion = None;
            failure.retry_status = Some(if failure_kind == FailureKind::Connection {
                format!("Reconnecting to {}…", live_server.name)
            } else if resume_position > 0. {
                format!("Restarting playback at {}…", time(resume_position))
            } else {
                "Restarting playback…".into()
            });
            failure.retry_token
        };
        cx.notify();

        let worker_target = target.clone();
        let bg = cx.background_executor().clone();
        let job = bg.spawn_blocking(move || {
            attempt_same_account_retry(live_server, worker_target, resume_position, request, cancel)
        });
        cx.spawn_in(w, async move |this, cx| {
            let outcome = job.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.quitting || v.watch.retry.generation != generation {
                        return;
                    }
                    let active = v.watch.retry.failure.as_mut().is_some_and(|f| {
                        if f.retry_token != retry_token {
                            return false;
                        }
                        f.retrying = false;
                        f.retry_status = None;
                        true
                    });
                    if !active {
                        return;
                    }
                    if !v.showing_player() {
                        cx.notify();
                        return;
                    }
                    match outcome {
                        RetryOutcome::Cancelled => {}
                        RetryOutcome::Ready(data) => {
                            let (server, offer, reconnected) = *data;
                            if reconnected {
                                v.auth.store.refresh_restored(&server);
                            }
                            match offer {
                                jellyfin::StreamOffer::Ready(stream) => {
                                    v.launch_recovered_playback(
                                        server,
                                        target.movie,
                                        target.source,
                                        stream,
                                        resume_position,
                                        target.art,
                                        w,
                                        cx,
                                    );
                                }
                                jellyfin::StreamOffer::ConversionRequired {
                                    stream,
                                    explanation,
                                } => {
                                    if let Some(failure) = v.watch.retry.failure.as_mut() {
                                        failure.conversion = Some(PendingConversion {
                                            server,
                                            movie: target.movie,
                                            source: target.source,
                                            stream: Box::new(stream),
                                            explanation,
                                            resume_position,
                                            cross_server: false,
                                        });
                                    }
                                    cx.notify();
                                }
                            }
                        }
                        RetryOutcome::AuthRequired { message, revoked } => {
                            if revoked {
                                v.auth
                                    .store
                                    .prune_revoked(std::slice::from_ref(&target.server.id));
                            }
                            if let Some(failure) = v.watch.retry.failure.as_mut() {
                                failure.kind = FailureKind::AuthRequired;
                                failure.reason = message;
                            }
                            cx.notify();
                        }
                        RetryOutcome::Failed { kind, message } => {
                            if let Some(failure) = v.watch.retry.failure.as_mut() {
                                failure.kind = kind;
                                failure.reason = message;
                            }
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn confirm_recovery_conversion(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let art = self
            .watch
            .retry
            .captured
            .as_ref()
            .and_then(|t| t.art.clone());
        let Some(pending) = self
            .watch
            .retry
            .failure
            .as_mut()
            .and_then(|f| f.conversion.take())
        else {
            return;
        };
        if !self
            .library
            .servers()
            .iter()
            .any(|s| is_same_account(s, &pending.server))
        {
            if let Some(failure) = self.watch.retry.failure.as_mut() {
                failure.reason = format!("{} is no longer connected.", pending.server.name);
            }
            cx.notify();
            return;
        }
        self.launch_recovered_playback(
            pending.server,
            pending.movie,
            pending.source,
            *pending.stream,
            pending.resume_position,
            art,
            w,
            cx,
        );
    }

    fn open_recovery_source_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let Some(target) = self.watch.retry.captured.clone() else {
            return;
        };
        let (resume_position, preserve_resume) = {
            let Some(failure) = self.watch.retry.failure.as_mut() else {
                return;
            };
            failure.cancel_in_flight();
            failure.source_picker_open = true;
            (
                failure.resume_position,
                failure.kind != FailureKind::ResumeUnsupported,
            )
        };

        if let Some((index, _)) = self
            .library
            .playback_index(&target.server.id, &target.movie.id)
        {
            if preserve_resume && resume_position > 0. {
                self.record_progress(&target.server.id, &target.movie.id, resume_position, false);
            }
            self.show_sources(index, w, cx);
            if !self.sources_open() {
                self.watch.retry.end_source_picker();
            }
            return;
        }

        let servers = self.library.servers();
        if let Some(account_idx) = servers
            .iter()
            .position(|s| is_same_account(s, &target.server))
        {
            let mut movie = target.movie.clone();
            if preserve_resume && resume_position > 0. {
                movie.resume = sanitize_position(resume_position, movie.duration);
            }
            self.play_detail(account_idx, movie, target.art.clone(), w, cx);
            if !self.sources_open() {
                self.watch.retry.end_source_picker();
            }
            return;
        }

        // If the original account disconnected, allow opening the picker from an
        // already-verified copy on another connected server.
        let fallback_copy = self
            .watch
            .retry
            .failure
            .as_ref()
            .and_then(|f| match &f.cross_server {
                CrossServerState::Ready { copies, .. } => copies.first().cloned(),
                _ => None,
            });
        if let Some(copy) = fallback_copy
            && let Some(account_idx) = servers
                .iter()
                .position(|s| is_same_account(s, &copy.server))
        {
            self.play_detail(account_idx, copy.movie, target.art.clone(), w, cx);
            if !self.sources_open() {
                self.watch.retry.end_source_picker();
            }
            return;
        }

        self.watch.retry.end_source_picker();
        if let Some(failure) = self.watch.retry.failure.as_mut() {
            failure.kind = FailureKind::AuthRequired;
            failure.reason =
                "Reconnect this account in Settings or check other servers to choose a copy."
                    .into();
        }
        cx.notify();
    }

    fn search_other_servers_for_recovery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let Some(target) = self.watch.retry.captured.clone() else {
            return;
        };
        if !has_reliable_provider_key(&target.movie) {
            return;
        }
        let candidates: Vec<Server> = self
            .library
            .servers()
            .into_iter()
            .filter(|s| is_other_server(s, &target.server))
            .collect();
        let generation = self.watch.retry.generation;
        if candidates.is_empty() {
            if let Some(failure) = self.watch.retry.failure.as_mut() {
                failure.cross_server = CrossServerState::Ready {
                    copies: Vec::new(),
                    errors: Vec::new(),
                };
            }
            cx.notify();
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let servers_token = {
            let Some(failure) = self.watch.retry.failure.as_mut() else {
                return;
            };
            failure.cancel_servers.store(true, Ordering::Release);
            failure.cancel_servers = cancel.clone();
            failure.servers_token = failure.servers_token.wrapping_add(1);
            failure.cross_server = CrossServerState::Searching;
            failure.servers_token
        };
        cx.notify();

        let bg = cx.background_executor().clone();
        let job = bg.spawn(async move { find_cross_server_copies(candidates, target, cancel) });
        cx.spawn_in(w, async move |this, cx| {
            let result = job.await;
            let _ = cx.update(|_, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.quitting || v.watch.retry.generation != generation {
                        return;
                    }
                    let showing = v.showing_player();
                    let Some(failure) = v.watch.retry.failure.as_mut() else {
                        return;
                    };
                    if failure.servers_token != servers_token {
                        return;
                    }
                    if !showing {
                        if matches!(failure.cross_server, CrossServerState::Searching) {
                            failure.cross_server = CrossServerState::Idle;
                        }
                        cx.notify();
                        return;
                    }
                    if let Some((copies, errors)) = result {
                        failure.cross_server = CrossServerState::Ready { copies, errors };
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn switch_to_cross_server_copy(
        &mut self,
        copy_index: usize,
        source_index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting {
            return;
        }
        let Some(target) = self.watch.retry.captured.clone() else {
            return;
        };
        let (copy, resume_position) = {
            let Some(failure) = self.watch.retry.failure.as_ref() else {
                return;
            };
            if failure.retrying {
                return;
            }
            let CrossServerState::Ready { copies, .. } = &failure.cross_server else {
                return;
            };
            let Some(copy) = copies.get(copy_index).cloned() else {
                return;
            };
            (copy, failure.resume_position)
        };
        if !is_other_server(&copy.server, &target.server)
            || !same_verified_movie(&target.movie, &copy.movie)
        {
            return;
        }
        let Some(source) = copy.movie.sources.get(source_index).cloned() else {
            return;
        };
        // Re-verify the chosen server is still connected with the exact same account.
        let Some(live_server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| is_same_account(s, &copy.server))
        else {
            if let Some(failure) = self.watch.retry.failure.as_mut() {
                failure.reason = format!("{} is no longer connected.", copy.server.name);
            }
            cx.notify();
            return;
        };

        let effective_resume =
            resume_for_target(resume_position, copy.movie.duration).unwrap_or(copy.movie.resume);
        let mut movie = copy.movie.clone();
        movie.resume = sanitize_position(effective_resume, movie.duration);
        let mode = self.active_quality_mode();
        let estimate = self
            .library
            .throughput
            .estimate(&live_server.id, Instant::now());
        let request = jellyfin::StreamRequest {
            mode,
            max_bitrate_bps: jellyfin::max_bitrate_for_mode(mode, estimate),
            allow_conversion: false,
        };

        let generation = self.watch.retry.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let retry_token = {
            let Some(failure) = self.watch.retry.failure.as_mut() else {
                return;
            };
            failure.cancel_retry.store(true, Ordering::Release);
            failure.cancel_retry = cancel.clone();
            failure.retry_token = failure.retry_token.wrapping_add(1);
            failure.retrying = true;
            failure.conversion = None;
            failure.retry_status = Some(if movie.resume > 0. {
                format!(
                    "Switching to {} at {}…",
                    live_server.name,
                    time(movie.resume)
                )
            } else {
                format!("Switching to {}…", live_server.name)
            });
            failure.retry_token
        };
        cx.notify();

        let movie_for_job = movie.clone();
        let source_for_job = source.clone();
        let server_for_job = live_server.clone();
        let bg = cx.background_executor().clone();
        let job = bg.spawn_blocking(move || {
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            Some(server_for_job.negotiate_stream(&movie_for_job, &source_for_job, request))
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = job.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.quitting || v.watch.retry.generation != generation {
                        return;
                    }
                    let active = v.watch.retry.failure.as_mut().is_some_and(|f| {
                        if f.retry_token != retry_token {
                            return false;
                        }
                        f.retrying = false;
                        f.retry_status = None;
                        true
                    });
                    if !active {
                        return;
                    }
                    if !v.showing_player() {
                        cx.notify();
                        return;
                    }
                    let Some(result) = result else {
                        return;
                    };
                    if !v
                        .library
                        .servers()
                        .iter()
                        .any(|s| is_same_account(s, &live_server))
                    {
                        if let Some(failure) = v.watch.retry.failure.as_mut() {
                            failure.reason =
                                format!("{} is no longer connected.", live_server.name);
                        }
                        cx.notify();
                        return;
                    }
                    match result {
                        Ok(jellyfin::StreamOffer::Ready(stream)) => {
                            let target_pos = movie.resume;
                            v.launch_recovered_playback(
                                live_server,
                                movie,
                                source,
                                stream,
                                target_pos,
                                target.art,
                                w,
                                cx,
                            );
                        }
                        Ok(jellyfin::StreamOffer::ConversionRequired {
                            stream,
                            explanation,
                        }) => {
                            let target_pos = movie.resume;
                            if let Some(failure) = v.watch.retry.failure.as_mut() {
                                failure.conversion = Some(PendingConversion {
                                    server: live_server,
                                    movie,
                                    source,
                                    stream: Box::new(stream),
                                    explanation,
                                    resume_position: target_pos,
                                    cross_server: true,
                                });
                            }
                            cx.notify();
                        }
                        Err(err) => {
                            if let Some(failure) = v.watch.retry.failure.as_mut() {
                                failure.reason =
                                    format!("{} · {}", live_server.name, sanitize_reason(&err));
                            }
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn open_jellyfin_settings_from_recovery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.dispatch_shell_action(ShellAction::Settings, w, cx) {
            self.settings.update(cx, |sheet, cx| {
                let _ = sheet.select("jellyfin", w, cx);
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_recovered_playback(
        &mut self,
        server: Server,
        mut movie: Movie,
        source: jellyfin::Source,
        stream: jellyfin::Stream,
        resume: f64,
        art: Option<artwork::Artwork>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        movie.resume = sanitize_position(resume, movie.duration);
        self.launch_feature(stream, (server, movie, source), false, art, w, cx);
    }

    /// Friendly HIK recovery surface shown in `PageId::Player` when feature playback fails.
    pub(super) fn recovery_overlay(
        &self,
        w: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = HikUiState::snapshot(cx).theme;
        let compact = self.shell.is_compact();
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let Some(target) = self.watch.retry.captured.as_ref() else {
            return div().into_any_element();
        };
        let Some(failure) = self.watch.retry.failure.as_ref() else {
            return div().into_any_element();
        };

        let subtitle = [
            target.movie.title.as_str(),
            target.server.name.as_str(),
            target.source.quality.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ");

        let pill = if failure.retrying {
            HikStatusPill::new("recovery-status-pill", "Reconnecting…").tone(StatusTone::Accent)
        } else if failure.resume_position > 0. {
            HikStatusPill::new(
                "recovery-status-pill",
                format!("Resume {}", time(failure.resume_position)),
            )
            .tone(StatusTone::Warn)
        } else {
            HikStatusPill::new("recovery-status-pill", target.quality_mode.label())
                .tone(StatusTone::Neutral)
        };

        let banner_tone = match failure.kind {
            FailureKind::AuthRequired => BannerTone::Danger,
            _ => BannerTone::Warn,
        };
        let switch_source_label = if compact {
            "Switch source"
        } else {
            "Switch source / quality"
        };

        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(if compact { 8. } else { 14. }))
            .child(
                HikBanner::new("recovery-reason", failure.summary_title(target))
                    .tone(banner_tone)
                    .description(failure.description(target, compact)),
            );

        if failure.retrying {
            let status_text = failure
                .retry_status
                .clone()
                .unwrap_or_else(|| "Reconnecting…".into());
            body = body.child(
                Page::row()
                    .child(HikSpinner::new("recovery-spinner", status_text.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(t.text_secondary)
                            .child(status_text),
                    ),
            );
        }

        if let Some(pending) = &failure.conversion {
            let is_remux = pending.stream.method == "DirectStream";
            let confirm_label = if is_remux {
                "Play remuxed stream"
            } else {
                "Play converted stream"
            };
            let conversion_title = match (is_remux, pending.cross_server) {
                (true, true) => format!("{} requires remux", pending.server.name),
                (false, true) => format!("{} requires conversion", pending.server.name),
                (true, false) => "Server requires remux".into(),
                (false, false) => "Server requires conversion".into(),
            };
            body = body
                .child(
                    HikBanner::new("recovery-conversion-warning", conversion_title)
                        .tone(BannerTone::Warn)
                        .description(pending.explanation.clone()),
                )
                .child(
                    Page::row()
                        .child(
                            HikButton::new("recovery-conversion-confirm", confirm_label)
                                .variant(ButtonVariant::PrimaryCta)
                                .small(compact)
                                .disabled(failure.retrying)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.confirm_recovery_conversion(w, cx)),
                                ),
                        )
                        .child(
                            HikButton::new("recovery-conversion-back", "Back")
                                .small(compact)
                                .disabled(failure.retrying)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if let Some(f) = v.watch.retry.failure.as_mut() {
                                        f.conversion = None;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            HikButton::new("recovery-switch-source", switch_source_label)
                                .aria_label("Switch source, server or quality")
                                .small(compact)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.open_recovery_source_picker(w, cx)),
                                ),
                        )
                        .child(
                            HikButton::new("recovery-cancel", "Cancel")
                                .small(compact)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.cancel_playback_recovery(w, cx)),
                                ),
                        ),
                );
        } else {
            let has_other_servers = self
                .library
                .servers()
                .iter()
                .any(|s| is_other_server(s, &target.server));
            let can_search_other = has_other_servers && has_reliable_provider_key(&target.movie);
            let mut actions = Page::row();

            match failure.kind {
                FailureKind::ResumeUnsupported => {
                    actions = actions
                        .child(
                            HikButton::new("recovery-switch-source", switch_source_label)
                                .aria_label("Switch source, server or quality")
                                .variant(ButtonVariant::PrimaryCta)
                                .small(compact)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.open_recovery_source_picker(w, cx)),
                                ),
                        )
                        .child(
                            HikButton::new(
                                "recovery-from-start",
                                if compact {
                                    "From start"
                                } else {
                                    "Start from beginning"
                                },
                            )
                            .aria_label("Start from beginning")
                            .small(compact)
                            .disabled(failure.retrying)
                            .on_click(
                                cx.listener(|v, _, w, cx| v.retry_playback(None, true, w, cx)),
                            ),
                        )
                        .child(
                            HikButton::new("recovery-retry", "Retry")
                                .small(compact)
                                .disabled(failure.retrying)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.retry_playback(None, false, w, cx)),
                                ),
                        );
                }
                FailureKind::AuthRequired => {
                    let can_settings = self.shell.available(ShellAction::Settings, cx);
                    if can_settings {
                        actions = actions.child(
                            HikButton::new(
                                "recovery-open-settings",
                                if compact { "Settings" } else { "Open Settings" },
                            )
                            .aria_label("Open Jellyfin settings")
                            .variant(ButtonVariant::PrimaryCta)
                            .small(compact)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.open_jellyfin_settings_from_recovery(w, cx)
                            })),
                        );
                    }
                    let mut retry_btn = HikButton::new("recovery-retry", "Retry")
                        .small(compact)
                        .disabled(failure.retrying)
                        .on_click(cx.listener(|v, _, w, cx| v.retry_playback(None, false, w, cx)));
                    if !can_settings {
                        retry_btn = retry_btn.variant(ButtonVariant::PrimaryCta);
                    }
                    actions = actions.child(retry_btn).child(
                        HikButton::new("recovery-switch-source", switch_source_label)
                            .aria_label("Switch source, server or quality")
                            .small(compact)
                            .on_click(
                                cx.listener(|v, _, w, cx| v.open_recovery_source_picker(w, cx)),
                            ),
                    );
                }
                FailureKind::Connection | FailureKind::Playback => {
                    let retry_label = match (failure.kind, compact) {
                        (FailureKind::Connection, false) => "Reconnect & retry",
                        _ => "Retry",
                    };
                    actions = actions
                        .child(
                            HikButton::new("recovery-retry", retry_label)
                                .aria_label(if failure.kind == FailureKind::Connection {
                                    "Reconnect and retry"
                                } else {
                                    "Retry playback"
                                })
                                .variant(ButtonVariant::PrimaryCta)
                                .small(compact)
                                .disabled(failure.retrying)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.retry_playback(None, false, w, cx)),
                                ),
                        )
                        .child(
                            HikButton::new("recovery-switch-source", switch_source_label)
                                .aria_label("Switch source, server or quality")
                                .small(compact)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.open_recovery_source_picker(w, cx)),
                                ),
                        );
                    if target.quality_mode == jellyfin::QualityMode::Original {
                        actions = actions.child(
                            HikButton::new(
                                "recovery-auto-quality",
                                if compact {
                                    "Auto quality"
                                } else {
                                    "Retry in Auto quality"
                                },
                            )
                            .aria_label("Retry in Auto quality")
                            .small(compact)
                            .disabled(failure.retrying)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.retry_playback(Some(jellyfin::QualityMode::Auto), false, w, cx)
                            })),
                        );
                    }
                }
            }

            if can_search_other && matches!(failure.cross_server, CrossServerState::Idle) {
                actions = actions.child(
                    HikButton::new("recovery-find-servers", "Switch server")
                        .small(compact)
                        .disabled(failure.retrying)
                        .on_click(
                            cx.listener(|v, _, w, cx| v.search_other_servers_for_recovery(w, cx)),
                        ),
                );
            }

            actions = actions.child(
                HikButton::new("recovery-cancel", "Cancel")
                    .small(compact)
                    .on_click(cx.listener(|v, _, w, cx| v.cancel_playback_recovery(w, cx))),
            );
            body = body.child(actions);

            match &failure.cross_server {
                CrossServerState::Idle => {}
                CrossServerState::Searching => {
                    body = body
                        .child(hik_divider(&t))
                        .child(hik_eyebrow("SWITCH TO ANOTHER SERVER", &t))
                        .child(
                            Page::row()
                                .child(HikSpinner::new(
                                    "recovery-servers-spinner",
                                    "Checking other servers",
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .text_color(t.text_secondary)
                                        .child("Checking other connected servers for this movie…"),
                                ),
                        );
                }
                CrossServerState::Ready { copies, errors } => {
                    body = body
                        .child(hik_divider(&t))
                        .child(hik_eyebrow("SWITCH TO ANOTHER SERVER", &t));
                    if copies.is_empty() {
                        body = body.child(
                            HikBanner::new(
                                "recovery-no-other-servers",
                                "No matching copy found on other servers",
                            )
                            .tone(BannerTone::Info)
                            .description(if errors.is_empty() {
                                "Only copies verified by provider ID for this movie are shown."
                                    .to_string()
                            } else {
                                errors.join("  ·  ")
                            })
                            .action(
                                HikButton::new("recovery-find-servers-again", "Check again")
                                    .small(true)
                                    .disabled(failure.retrying)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.search_other_servers_for_recovery(w, cx)
                                    })),
                            ),
                        );
                    } else {
                        body = body.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.text_secondary)
                                .child("Playback and watch progress will bind to the server and account you choose. Different servers can have different cuts or chapter positions."),
                        );
                        for (ci, copy) in copies.iter().enumerate() {
                            let server_title = if copy.server.username().is_empty() {
                                copy.server.name.clone()
                            } else {
                                format!("{}  ·  {}", copy.server.name, copy.server.username())
                            };
                            let matched_pos =
                                resume_for_target(failure.resume_position, copy.movie.duration);
                            let card_sub = if let Some(pos) = matched_pos {
                                format!("Resumes at {}", time(pos))
                            } else if failure.resume_position > 0. {
                                "Different runtime · uses this copy’s saved position".into()
                            } else if copy.movie.resume > 0. {
                                format!("Saved on this server at {}", time(copy.movie.resume))
                            } else {
                                "Starts from beginning".into()
                            };
                            let mut card = HikCard::new(format!("recovery-server-{ci}"))
                                .title(server_title)
                                .subtitle(card_sub);
                            for (si, src) in copy.movie.sources.iter().enumerate() {
                                let label = if let Some(pos) = matched_pos {
                                    format!("Resume {}", time(pos))
                                } else {
                                    format!("Play on {}", copy.server.name)
                                };
                                card =
                                    card.child(
                                        Page::row()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(12.5))
                                                            .child(src.quality.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(t.text_secondary)
                                                            .child(format!(
                                                                "Source bitrate · {}",
                                                                src.bitrate
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                HikButton::new(
                                                    format!("recovery-switch-{ci}-{si}"),
                                                    label,
                                                )
                                                .small(true)
                                                .disabled(failure.retrying)
                                                .on_click(cx.listener(move |v, _, w, cx| {
                                                    v.switch_to_cross_server_copy(ci, si, w, cx)
                                                })),
                                            ),
                                    );
                            }
                            body = body.child(card);
                        }
                        if !errors.is_empty() {
                            body = body.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.text_muted)
                                    .child(errors.join("  ·  ")),
                            );
                        }
                    }
                }
            }
        }

        let vh = f32::from(w.viewport_size().height);
        let max_body_h = if compact {
            (vh - 94.).clamp(80., 180.)
        } else {
            (vh - 220.).clamp(140., 440.)
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .flex_none()
            .px(px(if compact { 12. } else { 18. }))
            .py(px(if compact { 6. } else { 12. }))
            .border_b_1()
            .border_color(t.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(if compact { 14. } else { 16.5 }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(failure.heading()),
                    )
                    .when(!compact && !subtitle.is_empty(), |col| {
                        col.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(t.text_secondary)
                                .child(subtitle),
                        )
                    }),
            )
            .child(pill);

        let card = div()
            .id("playback-recovery-card")
            .debug_selector(|| "playback-recovery-card".into())
            .accessibility_id("playback-recovery-card")
            .role(Role::Region)
            .aria_label(failure.heading())
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(if compact { 456. } else { 540. }))
            .bg(bg)
            .text_color(t.text_primary)
            .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
            .overflow_hidden()
            .border_1()
            .border_color(t.border_strong)
            .shadow(t.float_shadows())
            .block_mouse_except_scroll()
            .child(header)
            .child(
                HikScrollArea::new("recovery-scroll", &self.watch.retry.scroll)
                    .max_height(px(max_body_h))
                    .corner_radius(px(10.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .padding_trbl(
                        px(if compact { 8. } else { 14. }),
                        px(if compact { 12. } else { 18. }),
                        px(if compact { 10. } else { 18. }),
                        px(if compact { 12. } else { 18. }),
                    )
                    .content(body),
            );

        div()
            .id("playback-recovery")
            .debug_selector(|| "playback-recovery".into())
            .absolute()
            .inset_0()
            .bg(black().opacity(0.76))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .when(compact, |el| el.pt(px(42.)).pb(px(8.)).px(px(12.)))
            .when(!compact, |el| el.p(px(20.)))
            .child(card)
            .when(compact && !crate::platform::fullscreen(w), |el| {
                el.child(
                    self.shell
                        .compact_drag_area()
                        .absolute()
                        .top_0()
                        .left(px(16.))
                        .right(px(156.))
                        .h(px(40.)),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    fn mock_jellyfin(
        replies: Vec<(u16, Value)>,
    ) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for (code, reply) in replies {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut length = 0usize;
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0u8; length];
                reader.read_exact(&mut body).unwrap();
                requests.push((head, serde_json::from_slice(&body).unwrap_or_default()));
                let text = reply.to_string();
                write!(
                    socket,
                    "HTTP/1.1 {code} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
            requests
        });
        (address, worker)
    }

    fn login_mock(
        server_id: &str,
        user_id: &str,
        name: &str,
        extra: Vec<(u16, Value)>,
    ) -> (Server, thread::JoinHandle<Vec<(String, Value)>>) {
        let mut replies = vec![
            (
                200,
                json!({
                    "AccessToken": format!("tok-{server_id}-{user_id}"),
                    "ServerId": server_id,
                    "User": { "Id": user_id, "Name": user_id }
                }),
            ),
            (200, json!({ "Id": server_id, "ServerName": name })),
        ];
        replies.extend(extra);
        let (addr, handle) = mock_jellyfin(replies);
        let server = Server::login(&addr, user_id, "pass").unwrap();
        (server, handle)
    }

    fn make_movie(
        id: &str,
        title: &str,
        tmdb: Option<&str>,
        account: &str,
        duration_secs: u64,
        resume_secs: u64,
        series: bool,
    ) -> Movie {
        let providers = match tmdb {
            Some(t) => json!({ "Tmdb": t }),
            None => json!({}),
        };
        Movie::parse(
            &json!({
                "Id": id,
                "Type": if series { "Series" } else { "Movie" },
                "Name": title,
                "ProductionYear": 2024,
                "ProviderIds": providers,
                "RunTimeTicks": duration_secs * 10_000_000,
                "UserData": { "PlaybackPositionTicks": resume_secs * 10_000_000 },
                "MediaSources": [{
                    "Id": format!("{id}-src"),
                    "Name": "Original",
                    "Bitrate": 24_000_000,
                    "MediaStreams": [
                        { "Type": "Video", "Height": 1080, "Codec": "hevc", "VideoRange": "SDR" },
                        { "Type": "Audio", "Codec": "aac", "IsDefault": true }
                    ]
                }]
            }),
            account,
        )
        .unwrap()
    }

    #[test]
    fn failure_classification_and_sanitization_block_urls_and_tokens() {
        assert_eq!(
            classify_failure(
                "This server doesn’t support byte ranges, so FinSeerr can’t resume this copy."
            ),
            FailureKind::ResumeUnsupported
        );
        assert_eq!(
            classify_failure("Jellyfin rejected the sign-in. Check your username."),
            FailureKind::AuthRequired
        );
        assert_eq!(
            classify_failure(
                "Couldn’t reach Jellyfin. Check the address, network and certificate."
            ),
            FailureKind::Connection
        );
        assert_eq!(
            classify_failure("Cannot render this video."),
            FailureKind::Playback
        );

        let leaked_url =
            sanitize_reason("Failed fetching https://secret.lan/Videos/1/stream?api_key=XYZ");
        assert!(!leaked_url.contains("secret.lan"));
        assert!(!leaked_url.contains("api_key"));
        assert!(!leaked_url.contains("XYZ"));

        let leaked_auth = sanitize_reason("Authorization: MediaBrowser Token=\"secret123\"");
        assert!(!leaked_auth.contains("secret123"));
        assert!(!leaked_auth.contains("MediaBrowser"));

        let cleaned = sanitize_reason("  Cannot play\nthis copy.\0  ");
        assert_eq!(cleaned, "Cannot playthis copy.");
    }

    #[test]
    fn resume_position_preserves_progress_protects_preshow_and_guards_eof() {
        // Active failure mid-movie keeps live position.
        assert_eq!(
            resolve_resume_position(754.5, 7200., 7200., 0., true, false, false),
            754.5
        );
        // Failure before first frame preserves saved initial resume.
        assert_eq!(
            resolve_resume_position(900., 0., 7200., 900., false, false, false),
            900.
        );
        assert_eq!(
            resolve_resume_position(f64::NAN, 0., 7200., 900., false, false, false),
            900.
        );
        // Byte-range resume refusal never clobbers the saved position.
        assert_eq!(
            resolve_resume_position(0., 7200., 7200., 900., false, false, true),
            900.
        );
        // Pre-show trailer time never leaks into feature resume position.
        assert_eq!(
            resolve_resume_position(45., 120., 7200., 0., false, true, false),
            0.
        );
        // At/past EOF clamps strictly below duration.
        assert_eq!(
            resolve_resume_position(120., 120., 120., 0., true, false, false),
            119.
        );
        // Cross-server target duration guard refuses seeking past a much shorter cut.
        assert_eq!(resume_for_target(754., 7200.), Some(754.));
        assert_eq!(resume_for_target(6500., 6000.), None);
        assert_eq!(resume_for_target(6000.5, 6000.), Some(5999.));
    }

    #[test]
    fn same_account_safety_and_verified_cross_server_rules() {
        let (srv_a_alice, h1) = login_mock("srvA", "alice", "Home", vec![]);
        let (srv_a_guest, h2) = login_mock("srvA", "guest", "Home", vec![]);
        let (srv_b_alice, h3) = login_mock("srvB", "alice", "Studio", vec![]);

        assert!(is_same_account(&srv_a_alice, &srv_a_alice));
        assert!(!is_same_account(&srv_a_guest, &srv_a_alice));
        assert!(!is_same_account(&srv_b_alice, &srv_a_alice));

        // Another user on the SAME server is never offered as a cross-server failover.
        assert!(!is_other_server(&srv_a_guest, &srv_a_alice));
        assert!(is_other_server(&srv_b_alice, &srv_a_alice));

        let m_a = make_movie(
            "m1",
            "Dune",
            Some("438631"),
            &srv_a_alice.id,
            9000,
            754,
            false,
        );
        let m_b = make_movie(
            "m2",
            "Dune",
            Some("438631"),
            &srv_b_alice.id,
            9000,
            0,
            false,
        );
        let m_other = make_movie(
            "m3",
            "Arrival",
            Some("329865"),
            &srv_b_alice.id,
            7000,
            0,
            false,
        );
        let m_unlabelled_a =
            make_movie("u1", "Home Video", None, &srv_a_alice.id, 1200, 300, false);
        let m_unlabelled_b = make_movie("u2", "Home Video", None, &srv_b_alice.id, 1200, 0, false);
        let s_a = make_movie("s1", "Show", Some("438631"), &srv_a_alice.id, 3600, 0, true);

        assert!(same_verified_movie(&m_a, &m_b));
        assert!(!same_verified_movie(&m_a, &m_other));
        assert!(!same_verified_movie(&m_unlabelled_a, &m_unlabelled_b));
        assert!(!same_verified_movie(&m_a, &s_a));

        // Trailers / series / invalid targets are never valid feature recovery targets.
        let fake_target = PlaybackTarget {
            server: srv_a_alice.clone(),
            movie: s_a,
            source: m_a.sources[0].clone(),
            quality_mode: jellyfin::QualityMode::Auto,
            allow_conversion: false,
            initial_resume: 0.,
            art: None,
        };
        assert!(!fake_target.is_valid_feature());

        // override_resume applies ONLY while source picker was opened from recovery and movie matches.
        let mut retry = Retry::default();
        retry.captured = Some(PlaybackTarget {
            server: srv_a_alice.clone(),
            movie: m_a.clone(),
            source: m_a.sources[0].clone(),
            quality_mode: jellyfin::QualityMode::Auto,
            allow_conversion: false,
            initial_resume: 754.,
            art: None,
        });
        let mut failure = FailureState::new(FailureKind::Connection, "Dropped".into(), 754.);
        assert_eq!(retry.override_resume(&srv_a_alice, &m_a), None);
        failure.source_picker_open = true;
        retry.failure = Some(failure);

        assert_eq!(retry.override_resume(&srv_a_alice, &m_a), Some(754.));
        assert_eq!(retry.override_resume(&srv_b_alice, &m_b), Some(754.));
        // Same server, different user (Guest) is rejected by same-account safety.
        assert_eq!(retry.override_resume(&srv_a_guest, &m_a), None);
        // Unrelated movie is never overridden.
        assert_eq!(retry.override_resume(&srv_b_alice, &m_other), None);

        retry.end_source_picker();
        assert_eq!(retry.override_resume(&srv_a_alice, &m_a), None);

        h1.join().unwrap();
        h2.join().unwrap();
        h3.join().unwrap();
    }

    #[test]
    fn same_account_retry_reconnects_after_wake_and_preserves_position() {
        let (server, handle) = login_mock(
            "srvA",
            "alice",
            "Home",
            vec![
                // 1. Initial PlaybackInfo fails transiently (e.g. waking server).
                (503, json!({})),
                // 2. First wake probe fails transiently.
                (503, json!({})),
                // 3. Second wake probe succeeds: System/Info/Public matches srvA.
                (200, json!({ "Id": "srvA", "ServerName": "Home" })),
                // 4. Users/Me confirms exact same user alice on srvA.
                (
                    200,
                    json!({ "Id": "alice", "ServerId": "srvA", "Name": "alice" }),
                ),
                // 5. Fresh PlaybackInfo returns a new PlaySessionId and DirectPlay stream.
                (
                    200,
                    json!({
                        "PlaySessionId": "recovered-play-1",
                        "MediaSources": [{
                            "Id": "m1-src",
                            "SupportsDirectPlay": true,
                            "Bitrate": 24_000_000
                        }]
                    }),
                ),
            ],
        );
        let movie = make_movie("m1", "Dune", Some("438631"), &server.id, 9000, 0, false);
        let source = movie.sources[0].clone();
        let target = PlaybackTarget {
            server: server.clone(),
            movie,
            source,
            quality_mode: jellyfin::QualityMode::Auto,
            allow_conversion: false,
            initial_resume: 0.,
            art: None,
        };
        let request = jellyfin::StreamRequest {
            mode: jellyfin::QualityMode::Auto,
            max_bitrate_bps: None,
            allow_conversion: false,
        };
        let outcome = attempt_same_account_retry_with_delay(
            server,
            target,
            754.0,
            request,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(10),
        );
        match outcome {
            RetryOutcome::Ready(data) => {
                let (_, jellyfin::StreamOffer::Ready(stream), reconnected) = *data else {
                    panic!("expected ready stream")
                };
                assert!(reconnected);
                assert_eq!(stream.method, "DirectPlay");
                assert!(stream.url.contains("PlaySessionId=recovered-play-1"));
            }
            _ => panic!("expected recovered DirectPlay stream after wake"),
        }
        let requests = handle.join().unwrap();
        // 2 login + 1 failed PlaybackInfo + 1 failed wake + 2 restore + 1 recovered PlaybackInfo = 7.
        assert_eq!(requests.len(), 7);
        let recovered_body = &requests[6].1;
        assert_eq!(recovered_body["StartTimeTicks"], json!(7_540_000_000i64));
    }

    #[test]
    fn auth_failure_conversion_prompt_and_cancellation_behave_safely() {
        // 401 returns AuthRequired immediately without extra polling or account fallback.
        let (server_auth, h_auth) = login_mock("srvA", "alice", "Home", vec![(401, json!({}))]);
        let movie = make_movie(
            "m1",
            "Dune",
            Some("438631"),
            &server_auth.id,
            9000,
            120,
            false,
        );
        let target = PlaybackTarget {
            server: server_auth.clone(),
            movie: movie.clone(),
            source: movie.sources[0].clone(),
            quality_mode: jellyfin::QualityMode::Original,
            allow_conversion: false,
            initial_resume: 120.,
            art: None,
        };
        let req = jellyfin::StreamRequest {
            mode: jellyfin::QualityMode::Original,
            max_bitrate_bps: None,
            allow_conversion: false,
        };
        let auth_out = attempt_same_account_retry_with_delay(
            server_auth,
            target,
            120.,
            req,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(5),
        );
        assert!(matches!(
            auth_out,
            RetryOutcome::AuthRequired { revoked: true, .. }
        ));
        assert_eq!(h_auth.join().unwrap().len(), 3);

        // ConversionRequired is surfaced for explicit user confirmation, never applied silently.
        let (server_conv, h_conv) = login_mock(
            "srvA",
            "alice",
            "Home",
            vec![(
                200,
                json!({
                    "PlaySessionId": "conv-play-1",
                    "MediaSources": [{
                        "Id": "m1-src",
                        "SupportsDirectPlay": false,
                        "SupportsDirectStream": false,
                        "SupportsTranscoding": true,
                        "TranscodingUrl": "/Videos/m1/stream.ts?TranscodeReasons=VideoCodecNotSupported",
                        "TranscodeReasons": ["VideoCodecNotSupported"],
                        "Bitrate": 12_000_000
                    }]
                }),
            )],
        );
        let movie_conv = make_movie(
            "m1",
            "Dune",
            Some("438631"),
            &server_conv.id,
            9000,
            300,
            false,
        );
        let target_conv = PlaybackTarget {
            server: server_conv.clone(),
            movie: movie_conv.clone(),
            source: movie_conv.sources[0].clone(),
            quality_mode: jellyfin::QualityMode::Original,
            allow_conversion: false,
            initial_resume: 300.,
            art: None,
        };
        let conv_out = attempt_same_account_retry_with_delay(
            server_conv,
            target_conv,
            300.,
            req,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(5),
        );
        assert!(matches!(
            conv_out,
            RetryOutcome::Ready(data) if matches!(data.1,jellyfin::StreamOffer::ConversionRequired{..})
        ));
        h_conv.join().unwrap();

        // Pre-cancelled retry exits immediately without hitting the network.
        let (server_cancel, h_cancel) = login_mock("srvA", "alice", "Home", vec![]);
        let movie_cancel = make_movie(
            "m1",
            "Dune",
            Some("438631"),
            &server_cancel.id,
            9000,
            10,
            false,
        );
        let target_cancel = PlaybackTarget {
            server: server_cancel.clone(),
            movie: movie_cancel.clone(),
            source: movie_cancel.sources[0].clone(),
            quality_mode: jellyfin::QualityMode::Auto,
            allow_conversion: false,
            initial_resume: 10.,
            art: None,
        };
        let cancel_out = attempt_same_account_retry_with_delay(
            server_cancel,
            target_cancel,
            10.,
            req,
            Arc::new(AtomicBool::new(true)),
            Duration::from_millis(5),
        );
        assert!(matches!(cancel_out, RetryOutcome::Cancelled));
        h_cancel.join().unwrap();
    }

    #[test]
    fn cross_server_lookup_matches_verified_same_movie_and_skips_same_server_accounts() {
        let (srv_a_alice, h1) = login_mock("srvA", "alice", "Home", vec![]);
        let (srv_a_guest, h2) = login_mock("srvA", "guest", "Home", vec![]);
        let (srv_b_alice, h3) = login_mock(
            "srvB",
            "alice",
            "Studio",
            vec![(
                200,
                json!({
                    "Items": [
                        {
                            "Id": "studio-1",
                            "Type": "Movie",
                            "Name": "Dune",
                            "ProductionYear": 2021,
                            "ProviderIds": { "Tmdb": "438631" },
                            "RunTimeTicks": 9000u64 * 10_000_000,
                            "MediaSources": [{
                                "Id": "studio-1-src",
                                "Name": "1080p",
                                "Bitrate": 15_000_000
                            }]
                        },
                        {
                            "Id": "studio-2",
                            "Type": "Movie",
                            "Name": "Dune (1984)",
                            "ProductionYear": 1984,
                            "ProviderIds": { "Tmdb": "841" },
                            "RunTimeTicks": 8200u64 * 10_000_000,
                            "MediaSources": [{
                                "Id": "studio-2-src",
                                "Name": "Remux",
                                "Bitrate": 25_000_000
                            }]
                        }
                    ]
                }),
            )],
        );
        let movie = make_movie(
            "m1",
            "Dune",
            Some("438631"),
            &srv_a_alice.id,
            9000,
            754,
            false,
        );
        let target = PlaybackTarget {
            server: srv_a_alice.clone(),
            movie: movie.clone(),
            source: movie.sources[0].clone(),
            quality_mode: jellyfin::QualityMode::Auto,
            allow_conversion: false,
            initial_resume: 754.,
            art: None,
        };
        let (copies, errors) = find_cross_server_copies(
            vec![srv_a_alice, srv_a_guest, srv_b_alice],
            target,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(errors.is_empty());
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].server.server_id(), "srvB");
        assert_eq!(copies[0].movie.id, "studio-1");

        // Neither srvA:alice nor srvA:guest received any matching query beyond login.
        assert_eq!(h1.join().unwrap().len(), 2);
        assert_eq!(h2.join().unwrap().len(), 2);
        assert_eq!(h3.join().unwrap().len(), 3);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn recovery_overlay_renders_hik_controls_fits_compact_and_cancels_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::VisualTestContext;

        let (server, handle) = login_mock("srvA", "alice", "Home", vec![]);
        let movie = make_movie(
            "m1",
            "The Last Tram",
            Some("438631"),
            &server.id,
            7200,
            754,
            false,
        );
        let source = movie.sources[0].clone();

        let (view, vcx) = crate::tests::setup(cx);
        let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
        vcx.simulate_resize(gpui::size(px(1024.), px(720.)));
        draw(vcx);

        // Failure with no captured feature target (e.g. trailer-only) does not enter feature retry.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Player, cx);
                v.handle_playback_failure("Trailer failed".into(), w, cx);
                assert!(!v.watch.retry.is_active());
                assert!(v.page == PageId::Library);
                assert!(v.error.is_some());
            });
        });

        // Feature failure activates friendly HIK recovery UI at the exact resume position.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Player, cx);
                v.watch.origin = "library";
                v.watch.state.position = 754.;
                v.watch.state.duration = 7200.;
                v.watch.retry.captured = Some(PlaybackTarget {
                    server: server.clone(),
                    movie: movie.clone(),
                    source: source.clone(),
                    quality_mode: jellyfin::QualityMode::Original,
                    allow_conversion: false,
                    initial_resume: 754.,
                    art: None,
                });
                v.handle_playback_failure(
                    "Couldn’t reach Jellyfin. Check the address, network and certificate.".into(),
                    w,
                    cx,
                );
            });
        });
        draw(vcx);

        assert!(view.read_with(vcx, |v, _| v.watch.retry.is_active()));
        assert!(vcx.debug_bounds("playback-recovery-card").is_some());
        assert!(vcx.debug_bounds("recovery-retry").is_some());
        assert!(vcx.debug_bounds("recovery-switch-source").is_some());
        assert!(vcx.debug_bounds("recovery-auto-quality").is_some());
        assert!(vcx.debug_bounds("recovery-cancel").is_some());

        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Connection interrupted"));
            assert!(tree.contains("Resume 12:34"));
            assert!(tree.contains("Reconnect and retry"));
            assert!(tree.contains("Switch source, server or quality"));
            assert!(tree.contains("Cancel"));
        });

        // Clicking Retry without the matching account connected enforces same-account safety.
        let retry_pos = vcx.debug_bounds("recovery-retry").unwrap().center();
        vcx.simulate_click(retry_pos, Default::default());
        draw(vcx);
        vcx.update(|w, app| {
            let v = view.read(app);
            assert!(v.watch.retry.is_active());
            assert_eq!(
                v.watch.retry.failure.as_ref().unwrap().kind,
                FailureKind::AuthRequired
            );
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Sign-in required to continue"));
        });

        let settings = vcx.debug_bounds("recovery-open-settings").unwrap().center();
        vcx.simulate_click(settings, Default::default());
        vcx.run_until_parked();
        draw(vcx);
        assert!(vcx.debug_bounds("add-jellyfin").is_some());
        let (other, wrong_login) = login_mock("srvA", "bob", "Home", vec![(200, json!({}))]);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert_eq!(v.catalog.jellyfin.username.read(cx).text(), "alice");
                assert!(v.recovery_sign_in());
                v.run_jellyfin_connect(false, true, w, cx, move || Ok(Some(other)));
            })
        });
        vcx.run_until_parked();
        assert!(view.read_with(vcx, |v, _| v.library.is_empty()
            && !v.busy
            && v.recovery_sign_in()));
        wrong_login.join().unwrap();
        let (fresh, login) = login_mock("srvA", "alice", "Home", vec![]);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.run_jellyfin_connect(false, true, w, cx, move || Ok(Some(fresh)));
            })
        });
        vcx.run_until_parked();
        draw(vcx);
        view.read_with(vcx, |v, _| {
            assert!(v.page == PageId::Player && v.watch.retry.is_active());
            assert!(!v.recovery_sign_in());
            assert_eq!(v.library.servers()[0].id, server.id);
            assert_eq!(
                v.watch.retry.failure.as_ref().unwrap().resume_position,
                754.
            );
        });
        login.join().unwrap();

        // Compact 480x270 keeps recovery card inside viewport and clear of top controls.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
            });
        });
        vcx.simulate_resize(COMPACT_SIZE);
        draw(vcx);
        let card = vcx.debug_bounds("playback-recovery-card").unwrap();
        let cancel_bounds = vcx.debug_bounds("recovery-cancel").unwrap();
        assert!(card.top() >= px(40.));
        assert!(card.bottom() <= COMPACT_SIZE.height);
        assert!(card.right() <= COMPACT_SIZE.width);
        assert!(cancel_bounds.bottom() <= card.bottom());

        // Cancel clears recovery and exits cleanly back to the originating view.
        vcx.simulate_click(cancel_bounds.center(), Default::default());
        draw(vcx);
        vcx.update(|_, app| {
            let v = view.read(app);
            assert!(!v.watch.retry.is_active());
            assert!(v.page == PageId::Library);
        });

        handle.join().unwrap();
    }

    #[test]
    fn cancelled_cross_server_search_resets_to_idle_and_preserves_ready_copies() {
        let mut failure = FailureState::new(FailureKind::Connection, "offline".into(), 120.);
        failure.cross_server = CrossServerState::Searching;
        failure.cancel_in_flight();
        assert!(matches!(failure.cross_server, CrossServerState::Idle));

        failure.cross_server = CrossServerState::Ready {
            copies: Vec::new(),
            errors: vec!["Server B offline".into()],
        };
        failure.cancel_in_flight();
        assert!(matches!(
            failure.cross_server,
            CrossServerState::Ready { .. }
        ));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn compact_expansion_cancels_and_rejects_delayed_same_account_and_cross_server_retries(
        cx: &mut gpui::TestAppContext,
    ) {
        let pump_until =
            |vcx: &mut gpui::VisualTestContext,
             cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    vcx.run_until_parked();
                    if cond(vcx) {
                        return;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for async condition"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            };

        // Server A: login + initial negotiate + delayed same-account retry negotiate.
        let listener_a = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_a = format!("http://{}", listener_a.local_addr().unwrap());
        let (retry_a_hit_tx, retry_a_hit_rx) = std::sync::mpsc::channel::<()>();
        let (allow_retry_a_tx, allow_retry_a_rx) = std::sync::mpsc::channel::<()>();
        let worker_a = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut s, _) = listener_a.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let body = if first.contains("AuthenticateByName") {
                    r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"srvA","AccessToken":"tokA"}"#
                } else if first.contains("/System/Info") {
                    r#"{"Id":"srvA","ServerName":"Home"}"#
                } else if first.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    if playback_calls == 2 {
                        let _ = retry_a_hit_tx.send(());
                        let _ = allow_retry_a_rx.recv();
                    }
                    r#"{"PlaySessionId":"ps-a","MediaSources":[{"Id":"src-a","SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":true,"Container":"mkv"}]}"#
                } else {
                    ""
                };
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
                if playback_calls >= 2 {
                    break;
                }
            }
        });

        // Server B: login + delayed cross-server retry negotiate.
        let listener_b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_b = format!("http://{}", listener_b.local_addr().unwrap());
        let (retry_b_hit_tx, retry_b_hit_rx) = std::sync::mpsc::channel::<()>();
        let (allow_retry_b_tx, allow_retry_b_rx) = std::sync::mpsc::channel::<()>();
        let worker_b = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut s, _) = listener_b.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let body = if first.contains("AuthenticateByName") {
                    r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"srvB","AccessToken":"tokB"}"#
                } else if first.contains("/System/Info") {
                    r#"{"Id":"srvB","ServerName":"Backup"}"#
                } else if first.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    let _ = retry_b_hit_tx.send(());
                    let _ = allow_retry_b_rx.recv();
                    r#"{"PlaySessionId":"ps-b","MediaSources":[{"Id":"src-b","SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":true,"Container":"mkv"}]}"#
                } else {
                    ""
                };
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
                if playback_calls >= 1 {
                    break;
                }
            }
        });

        let server_a = jellyfin::Server::login(&addr_a, "Alex", "pw").unwrap();
        let server_b = jellyfin::Server::login(&addr_b, "Alex", "pw").unwrap();
        let movie_a = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "mov-a",
                "Type": "Movie",
                "Name": "Shared Film",
                "ProductionYear": 2024,
                "ProviderIds": {"Imdb": "tt1234567"},
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-a", "Name": "1080p", "Container": "mkv"}]
            }),
            &server_a.id,
        )
        .unwrap();
        let movie_b = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "mov-b",
                "Type": "Movie",
                "Name": "Shared Film",
                "ProductionYear": 2024,
                "ProviderIds": {"Imdb": "tt1234567"},
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-b", "Name": "1080p", "Container": "mkv"}]
            }),
            &server_b.id,
        )
        .unwrap();
        let source_a = movie_a.sources[0].clone();
        let initial_offer = server_a
            .negotiate_stream(
                &movie_a,
                &source_a,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap();
        let initial_stream = match initial_offer {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };

        let (view, vcx) = crate::tests::setup(cx);
        vcx.background_executor.allow_blocking_threads();
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.library.push_account_for_test(server_a.clone());
                v.library.push_account_for_test(server_b.clone());
                v.watch
                    .retry
                    .capture(&server_a, &movie_a, &source_a, &initial_stream, None);
                v.watch.retry.failure = Some(FailureState::new(
                    FailureKind::Connection,
                    "Lost connection".into(),
                    120.,
                ));
                v.go(PageId::Library, cx);
                // Enter Compact mode over Library while engine is None and recovery is active.
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(v.shell.is_compact() && v.page == PageId::Library);
                assert!(v.watch.engine.is_none());
                // Start delayed same-account retry.
                v.retry_playback(None, false, w, cx);
                assert!(v.watch.needs_browse_pause());
            });
        });
        pump_until(vcx, &mut |_| retry_a_hit_rx.try_recv().is_ok());
        // Expand back to Library before negotiation completes (and draw so render runs browse pause).
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(!v.shell.is_compact() && v.page == PageId::Library);
            });
        });
        vcx.update(|w, app| w.draw(app).clear(app));
        vcx.update(|_, app| {
            let v = view.read(app);
            assert!(!v.watch.retry.has_pending_work());
        });
        allow_retry_a_tx.send(()).unwrap();
        worker_a.join().unwrap();
        vcx.run_until_parked();
        vcx.update(|_, app| {
            let v = view.read(app);
            assert!(v.page == PageId::Library);
            assert!(v.watch.engine.is_none());
        });

        // Now test delayed cross-server retry: expand WITHOUT drawing first so `!v.showing_player()`
        // in the completion handler ALSO rejects launching playback on its own.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                if let Some(f) = v.watch.retry.failure.as_mut() {
                    f.cross_server = CrossServerState::Ready {
                        copies: vec![CrossServerCopy {
                            server: server_b.clone(),
                            movie: movie_b.clone(),
                        }],
                        errors: Vec::new(),
                    };
                }
                v.switch_to_cross_server_copy(0, 0, w, cx);
                assert!(v.watch.needs_browse_pause());
            });
        });
        pump_until(vcx, &mut |_| retry_b_hit_rx.try_recv().is_ok());
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(!v.shell.is_compact() && v.page == PageId::Library);
            });
        });
        allow_retry_b_tx.send(()).unwrap();
        worker_b.join().unwrap();
        pump_until(vcx, &mut |vcx| {
            view.read_with(vcx, |v, _| !v.watch.retry.has_pending_work())
        });
        vcx.background_executor.forbid_blocking_threads();
        vcx.update(|_, app| {
            let v = view.read(app);
            assert!(v.page == PageId::Library);
            assert!(v.watch.engine.is_none());
            assert!(!v.watch.retry.has_pending_work());
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn successful_compact_recovery_preserves_browsing_page_and_exact_resume_position(
        cx: &mut gpui::TestAppContext,
    ) {
        let make_srv = |srv_id: &'static str, src_id: &'static str, play_calls: usize| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = format!("http://{}", listener.local_addr().unwrap());
            let worker = std::thread::spawn(move || {
                let mut seen_play = 0usize;
                loop {
                    let (mut s, _) = listener.accept().unwrap();
                    let mut buf = [0u8; 4096];
                    let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let body = if first.contains("AuthenticateByName") {
                        format!(
                            r#"{{"User":{{"Id":"u1","Name":"Alex"}},"ServerId":"{srv_id}","AccessToken":"tok-{srv_id}"}}"#
                        )
                    } else if first.contains("/System/Info") {
                        format!(r#"{{"Id":"{srv_id}","ServerName":"{srv_id}"}}"#)
                    } else if first.contains("/PlaybackInfo") {
                        seen_play += 1;
                        format!(
                            r#"{{"PlaySessionId":"ps-{srv_id}-{seen_play}","MediaSources":[{{"Id":"{src_id}","SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":true,"Container":"mkv"}}]}}"#
                        )
                    } else {
                        String::new()
                    };
                    let _ = std::io::Write::write_all(
                        &mut s,
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                    if seen_play >= play_calls {
                        break;
                    }
                }
            });
            (addr, worker)
        };

        let (addr_a, worker_a) = make_srv("srvA", "src-a", 2);
        let (addr_b, worker_b) = make_srv("srvB", "src-b", 1);
        let server_a = jellyfin::Server::login(&addr_a, "Alex", "pw").unwrap();
        let server_b = jellyfin::Server::login(&addr_b, "Alex", "pw").unwrap();
        let movie_a = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "mov-a",
                "Type": "Movie",
                "Name": "Shared Film",
                "ProductionYear": 2024,
                "ProviderIds": {"Imdb": "tt7654321"},
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-a", "Name": "1080p", "Container": "mkv"}]
            }),
            &server_a.id,
        )
        .unwrap();
        let movie_b = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "mov-b",
                "Type": "Movie",
                "Name": "Shared Film",
                "ProductionYear": 2024,
                "ProviderIds": {"Imdb": "tt7654321"},
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-b", "Name": "1080p", "Container": "mkv"}]
            }),
            &server_b.id,
        )
        .unwrap();
        let source_a = movie_a.sources[0].clone();
        let initial_stream = match server_a
            .negotiate_stream(
                &movie_a,
                &source_a,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };

        let (view, vcx) = crate::tests::setup(cx);
        // 1. Same-account Compact recovery over Library preserves Library page, nav, epoch, and exact 240s position (no 5s rewind).
        let saved_epoch = vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.library.push_account_for_test(server_a.clone());
                v.library.push_account_for_test(server_b.clone());
                v.watch
                    .retry
                    .capture(&server_a, &movie_a, &source_a, &initial_stream, None);
                v.watch.retry.failure = Some(FailureState::new(
                    FailureKind::Connection,
                    "Lost connection".into(),
                    240.,
                ));
                v.go(PageId::Library, cx);
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("library", cx));
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                let epoch = v.epoch;
                v.retry_playback(None, false, w, cx);
                epoch
            })
        });
        vcx.run_until_parked();
        worker_a.join().unwrap();
        vcx.update(|_, app| {
            let v = view.read(app);
            assert!(v.shell.is_compact());
            assert!(v.page == PageId::Library);
            assert_eq!(v.discovery.nav.read(app).selected(), "library");
            assert_eq!(v.epoch, saved_epoch);
            assert!(v.watch.engine.is_some());
            assert_eq!(v.watch.state.position, 240.);
        });

        // 2. Cross-server Compact recovery over Library also preserves Library page, nav, epoch, and exact 315s position.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.watch.engine = None;
                let mut f = FailureState::new(FailureKind::Connection, "Lost again".into(), 315.);
                f.cross_server = CrossServerState::Ready {
                    copies: vec![CrossServerCopy {
                        server: server_b.clone(),
                        movie: movie_b.clone(),
                    }],
                    errors: Vec::new(),
                };
                v.watch.retry.failure = Some(f);
                v.switch_to_cross_server_copy(0, 0, w, cx);
            });
        });
        vcx.run_until_parked();
        worker_b.join().unwrap();
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.shell.is_compact());
                assert!(v.page == PageId::Library);
                assert_eq!(v.discovery.nav.read(cx).selected(), "library");
                assert_eq!(v.epoch, saved_epoch);
                assert!(v.watch.engine.is_some());
                assert_eq!(v.watch.state.position, 315.);
                // Expanding out of Compact mode returns cleanly to Library.
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(!v.shell.is_compact() && v.page == PageId::Library);
            });
        });
    }
}
