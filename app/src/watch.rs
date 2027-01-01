use super::*;
use crate::{
    timeline::{Changed, Timeline},
    transport,
};
use gpui::{ObjectFit, RenderImage, black, linear_color_stop, linear_gradient, white};

macro_rules! icon {
    ($name:literal) => {
        include_bytes!(concat!("../../artwork/phosphor/", $name, ".svg")) as &'static [u8]
    };
}
use player::{Player, Snapshot};
use std::{sync::mpsc, thread, time::Instant};
mod ambient;
mod awake;
mod caption;
mod episodes;
pub(crate) mod reel;
mod retry;
pub(crate) mod syncplay;
pub(crate) mod together_ui;

fn resume_start(position: f64, retry: bool, disabled: bool) -> f64 {
    let pos = if position.is_finite() {
        position.max(0.)
    } else {
        0.
    };
    if retry || disabled {
        pos
    } else {
        (pos - 5.).max(0.)
    }
}
pub(super) fn viewport_pixels(
    size: gpui::Size<gpui::Pixels>,
    scale_factor: f32,
) -> Option<(u32, u32)> {
    let scale = if scale_factor.is_finite() && scale_factor > 0. {
        scale_factor
    } else {
        1.
    };
    let w = f32::from(size.width) * scale;
    let h = f32::from(size.height) * scale;
    if !w.is_finite() || !h.is_finite() || w < 1. || h < 1. {
        return None;
    }
    Some((
        w.round().clamp(1., u32::MAX as f32) as u32,
        h.round().clamp(1., u32::MAX as f32) as u32,
    ))
}

#[test]
fn viewport_pixels_scales_by_dpi_and_rejects_empty_or_non_finite_sizes() {
    assert_eq!(
        viewport_pixels(gpui::size(px(480.), px(270.)), 1.0),
        Some((480, 270))
    );
    assert_eq!(
        viewport_pixels(gpui::size(px(480.), px(270.)), 2.0),
        Some((960, 540))
    );
    assert_eq!(
        viewport_pixels(gpui::size(px(480.), px(270.)), 1.25),
        Some((600, 338))
    );
    assert_eq!(
        viewport_pixels(gpui::size(px(1280.), px(720.)), 0.0),
        Some((1280, 720))
    );
    assert_eq!(viewport_pixels(gpui::size(px(0.), px(270.)), 1.0), None);
    assert_eq!(
        viewport_pixels(gpui::size(px(f32::NAN), px(270.)), 1.0),
        None
    );
}

#[test]
fn deliberate_resume_only_rewinds_once() {
    assert_eq!(resume_start(62., false, false), 57.);
    assert_eq!(resume_start(62., true, false), 62.);
    assert_eq!(resume_start(62., false, true), 62.);
    assert_eq!(resume_start(2., false, false), 0.);
}
mod media;
pub(crate) use media::{MediaControls, SUBTITLE_SIZES, is_valid_subtitle_color};
mod screening;
pub(crate) mod shortcuts;
mod stats;
mod surround;
use crate::preferences::Glow;
use screening::Screening;

pub fn time(seconds: f64) -> String {
    let s = seconds.max(0.) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

// Serialize server events so a slow progress request cannot undo Stopped.
struct Reports {
    updates: mpsc::Sender<(&'static str, f64, bool, bool)>,
    worker: thread::JoinHandle<()>,
    last: Instant,
    paused: bool,
}

impl Reports {
    fn start(stream: jellyfin::Stream, account: Option<String>) -> Self {
        let (tx, rx) = mpsc::channel::<(&'static str, f64, bool, bool)>();
        let worker = thread::spawn(move || {
            let mut reporter = stream.reporter(account);
            for (event, position, paused, seekable) in rx {
                reporter.report(event, position, paused, seekable);
            }
        });
        Self {
            updates: tx,
            worker,
            last: Instant::now(),
            paused: false,
        }
    }
    fn send(&mut self, event: &'static str, state: &Snapshot) {
        let _ = self
            .updates
            .send((event, state.position, state.paused, state.seekable));
        self.last = Instant::now();
        self.paused = state.paused;
    }
}
pub struct Finish(thread::JoinHandle<()>);
impl Finish {
    pub fn finish(self) {
        let _ = self.0.join();
    }
}

const SEEK_HUD_TTL: Duration = Duration::from_millis(1100);
const SEEK_HUD_FADE_MS: f32 = 240.;

#[derive(Clone, Copy, Debug)]
pub(super) struct SeekHud {
    pub(super) delta: f64,
    pub(super) target: f64,
    pub(super) updated: Instant,
}

impl SeekHud {
    pub(super) fn accumulate(
        slot: &mut Option<Self>,
        amount: f64,
        current_pos: f64,
        duration: f64,
        now: Instant,
    ) -> f64 {
        let active = slot.filter(|h| now.saturating_duration_since(h.updated) < SEEK_HUD_TTL);
        let base = active.map_or(current_pos, |h| h.target);
        let delta = match active {
            Some(prev) if prev.delta.signum() == amount.signum() => prev.delta + amount,
            _ => amount,
        };
        let target = if duration.is_finite() && duration > 0. {
            (base + amount).clamp(0., duration)
        } else {
            (base + amount).max(0.)
        };
        *slot = Some(Self {
            delta,
            target,
            updated: now,
        });
        target
    }

    pub(super) fn label(self) -> String {
        let secs = self.delta.round() as i64;
        if secs < 0 {
            format!("-{}s", secs.unsigned_abs())
        } else {
            format!("+{}s", secs)
        }
    }

    pub(super) fn opacity(self, now: Instant, reduced_motion: bool) -> Option<f32> {
        let elapsed = now.saturating_duration_since(self.updated);
        if elapsed >= SEEK_HUD_TTL {
            return None;
        }
        if reduced_motion {
            return Some(1.);
        }
        let remaining_ms = (SEEK_HUD_TTL - elapsed).as_secs_f32() * 1000.;
        Some((remaining_ms / SEEK_HUD_FADE_MS).clamp(0., 1.))
    }
}

pub(super) fn seek_hud_pill(
    hud: SeekHud,
    compact: bool,
    reduced_motion: bool,
) -> Option<gpui::Div> {
    let opacity = hud.opacity(Instant::now(), reduced_motion)?;
    let backward = hud.delta < 0.;
    let badge = div()
        .debug_selector(|| "seek-hud".into())
        .opacity(opacity)
        .px(px(if compact { 12. } else { 18. }))
        .py(px(if compact { 7. } else { 10. }))
        .rounded_full()
        .bg(gpui::rgba(0x0d0e14d9))
        .border_1()
        .border_color(white().opacity(0.16))
        .flex()
        .items_center()
        .gap(px(if compact { 5. } else { 8. }))
        .text_color(white())
        .when(backward, |el| {
            el.child(
                div()
                    .text_size(px(if compact { 13. } else { 16. }))
                    .font_weight(FontWeight::BOLD)
                    .text_color(white().opacity(0.82))
                    .child("«"),
            )
        })
        .child(
            div()
                .font_family("Geist Mono")
                .text_size(px(if compact { 14. } else { 18. }))
                .font_weight(FontWeight::SEMIBOLD)
                .child(hud.label()),
        )
        .when(!backward, |el| {
            el.child(
                div()
                    .text_size(px(if compact { 13. } else { 16. }))
                    .font_weight(FontWeight::BOLD)
                    .text_color(white().opacity(0.82))
                    .child("»"),
            )
        });
    let mut anchor = div()
        .absolute()
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .child(badge);
    anchor = if backward {
        anchor.left(gpui::relative(if compact { 0.08 } else { 0.14 }))
    } else {
        anchor.right(gpui::relative(if compact { 0.08 } else { 0.14 }))
    };
    Some(anchor)
}

const TOGGLE_PULSE_TTL: Duration = Duration::from_millis(520);

#[derive(Clone, Copy, Debug)]
pub(super) struct TogglePulse {
    pub(super) paused: bool,
    pub(super) started: Instant,
}

impl TogglePulse {
    pub(super) fn progress(self, now: Instant) -> Option<f32> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= TOGGLE_PULSE_TTL {
            return None;
        }
        Some((elapsed.as_secs_f32() / TOGGLE_PULSE_TTL.as_secs_f32()).clamp(0., 1.))
    }
}

pub(super) fn toggle_pulse_overlay(
    pulse: TogglePulse,
    compact: bool,
    reduced_motion: bool,
) -> Option<gpui::Div> {
    let t = pulse.progress(Instant::now())?;
    let (circle, glyph, opacity) = if reduced_motion {
        if t >= 0.72 {
            return None;
        }
        if compact {
            (46., 19., 0.92)
        } else {
            (62., 26., 0.92)
        }
    } else {
        let ease = 1. - (1. - t).powi(3);
        let (c0, c1, g0, g1) = if compact {
            (38., 58., 16., 24.)
        } else {
            (52., 86., 22., 36.)
        };
        let opacity = if t < 0.14 {
            (t / 0.14) * 0.95
        } else {
            ((1. - t) / 0.86) * 0.95
        };
        (
            c0 + (c1 - c0) * ease,
            g0 + (g1 - g0) * ease,
            opacity.clamp(0., 1.),
        )
    };
    let glyph_svg = if pulse.paused {
        icon!("pause-fill")
    } else {
        icon!("play-fill")
    };
    Some(
        div()
            .debug_selector(|| "toggle-pulse".into())
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(circle))
                    .rounded_full()
                    .opacity(opacity)
                    .bg(gpui::rgba(0x0b0c12c8))
                    .border_1()
                    .border_color(white().opacity(0.24))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui::svg()
                            .data(glyph_svg)
                            .size(px(glyph))
                            .when(!pulse.paused, |el| {
                                el.ml(px(if compact { 1.5 } else { 2.5 }))
                            })
                            .text_color(white()),
                    ),
            ),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PendingSyncSeek {
    WaitingForDuration {
        target: f64,
        record_user_seek: bool,
        since: Instant,
    },
    WaitingForConfirm {
        target: f64,
        seq: u64,
        since: Instant,
    },
}

impl PendingSyncSeek {
    pub(super) fn target(&self) -> f64 {
        match *self {
            Self::WaitingForDuration { target, .. } | Self::WaitingForConfirm { target, .. } => {
                target
            }
        }
    }
}

pub struct Playback {
    caption: caption::Caption,
    episodes: episodes::Episodes,
    awake: awake::Awake,
    pub(crate) retry: retry::Retry,
    external: Option<jellyfin::Stream>,
    subtitle_job: Option<gpui::Task<()>>,
    restore_subtitles: bool,
    loading_subtitle: Option<i32>,
    subtitle_failed: bool,
    pub(crate) glow: Glow,
    light: ambient::Ambient,
    active_aspect: f32,
    surface: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    corners: Rc<std::cell::RefCell<Option<surround::PlayerCorners>>>,
    mask_corners: Rc<std::cell::RefCell<Option<surround::PlayerCorners>>>,
    screening: Screening,
    stats: stats::State,
    pub(super) engine: Option<Player>,
    stream: Option<jellyfin::Stream>,
    pub(super) active_direct_play: bool,
    pub(super) hold_playback: bool,
    reports: Option<Reports>,
    pub(super) state: Snapshot,
    pub(super) image: Option<Arc<RenderImage>>,
    identity: Option<(String, String)>,
    origin: &'static str,
    screening_id: u64,
    title: String,
    seek: Entity<Timeline>,
    volume: Entity<Timeline>,
    metadata: String,
    chapters: Vec<(f64, String)>,
    restored_volume: f64,
    pub(super) reel_muted: bool,
    volume_hovered: bool,
    video_hovered: bool,
    video_bounds: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    last_controls_visible: bool,
    pub(super) area: FocusHandle,
    controls_until: Instant,
    pointer: Option<gpui::Point<gpui::Pixels>>,
    last_seek: Option<Instant>,
    seek_hud: Option<SeekHud>,
    toggle_pulse: Option<TogglePulse>,
    pub(super) pending_transcode_seek: Option<f64>,
    pub(super) pending_transcode_crossing: Option<(f64, f64)>,
    pub(super) pending_sync_seek: Option<PendingSyncSeek>,
    pub(super) superseded_sync_seek: Option<(f64, Instant)>,
    pub(super) pending_switch_speed: Option<f64>,
    pending_switch_paused: Option<bool>,
    pub(crate) monitor_running: bool,
    monitor_generation: u64,
}

impl Playback {
    pub(crate) fn set_glow(&mut self, mode: Glow) {
        self.glow = mode;
        if let Some(p) = &self.engine {
            p.detect_bars(mode == Glow::Heavy);
        }
        self.screening.set_glow(mode);
        if mode == Glow::Off {
            self.light = Default::default();
            self.surface.set(None);
        }
    }
    pub(crate) fn is_active(&self) -> bool {
        self.engine.is_some()
    }
    pub(super) fn should_monitor_state(
        has_engine: bool,
        monitor_running: bool,
        ended: bool,
        has_error: bool,
        counting_down: bool,
        retry_active: bool,
    ) -> bool {
        has_engine && !monitor_running && !ended && !has_error && !counting_down && !retry_active
    }

    pub(crate) fn needs_monitor(&self) -> bool {
        Self::should_monitor_state(
            self.engine.is_some(),
            self.monitor_running,
            self.state.ended,
            self.state.error.is_some(),
            self.episodes.counting_down(),
            self.retry.is_active(),
        )
    }
    pub(crate) fn needs_browse_pause(&self) -> bool {
        self.monitor_running
            || self.episodes.counting_down()
            || (self.engine.is_some() && self.state.ended)
            || self.retry.has_pending_work()
    }
    pub(crate) fn is_playing_account(&self, server_id: &str) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|(srv, _)| srv == server_id)
            || self
                .retry
                .active_target()
                .is_some_and(|(srv, _, _, _)| srv.id == server_id)
    }
    pub(crate) fn has_lit_frame(&self) -> bool {
        self.glow != Glow::Off
            && (self.screening.preview_light().is_some()
                || (self.image.is_some()
                    && !self.screening.pre_show()
                    && !self.screening.in_break()))
    }
    #[cfg(all(test, windows))]
    pub(crate) fn feature_started(&self) -> bool {
        self.reports.is_some() && !self.screening.pre_show() && !self.state.paused
    }
    pub fn new(glow: Glow, cx: &mut Context<Session>) -> Self {
        let seek = cx.new(|cx| Timeline::new("timeline", "Movie position", false, cx));
        let volume = cx.new(|cx| Timeline::new("volume", "Volume", true, cx));
        cx.subscribe(&seek, |view, _, e: &Changed, cx| {
            view.seek_player_or_trailer(e.0, cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&volume, |view, _, e: &Changed, cx| {
            view.watch.set_volume(e.0);
            cx.notify();
        })
        .detach();
        Self {
            engine: None,
            caption: Default::default(),
            episodes: Default::default(),
            awake: Default::default(),
            retry: Default::default(),
            external: None,
            subtitle_job: None,
            restore_subtitles: false,
            loading_subtitle: None,
            subtitle_failed: false,
            glow,
            light: Default::default(),
            active_aspect: 0.,
            surface: Default::default(),
            corners: Default::default(),
            mask_corners: Default::default(),
            screening: Default::default(),
            stats: Default::default(),
            stream: None,
            active_direct_play: true,
            hold_playback: false,
            reports: None,
            state: Snapshot::default(),
            image: None,
            identity: None,
            origin: "library",
            screening_id: 0,
            title: String::new(),
            metadata: String::new(),
            chapters: vec![],
            restored_volume: 100.,
            reel_muted: false,
            volume_hovered: false,
            video_hovered: false,
            video_bounds: Default::default(),
            last_controls_visible: false,
            area: cx.focus_handle(),
            seek,
            volume,
            controls_until: Instant::now(),
            pointer: None,
            last_seek: None,
            seek_hud: None,
            toggle_pulse: None,
            pending_transcode_seek: None,
            pending_transcode_crossing: None,
            pending_sync_seek: None,
            superseded_sync_seek: None,
            pending_switch_speed: None,
            pending_switch_paused: None,
            monitor_running: false,
            monitor_generation: 0,
        }
    }
    pub fn aspect(&self) -> f64 {
        self.state.aspect
    }
    pub(crate) fn release_display(&mut self) {
        self.awake.set(false);
    }
    pub(crate) fn pause_pending_switch(&mut self) {
        self.pending_switch_paused = Some(true);
        self.state.paused = true;
    }
    pub fn take_session(&mut self) -> Option<Finish> {
        self.release_display();
        self.retry.cancel_pending();
        self.external = None;
        self.subtitle_job = None;
        self.loading_subtitle = None;
        self.subtitle_failed = false;
        self.caption.reset();
        self.episodes = Default::default();
        self.screening_id += 1;
        self.screening = Default::default();
        self.stats.reset();
        self.seek_hud = None;
        self.toggle_pulse = None;
        self.pending_transcode_seek = None;
        self.pending_transcode_crossing = None;
        self.pending_sync_seek = None;
        self.superseded_sync_seek = None;
        self.pending_switch_speed = None;
        self.pending_switch_paused = None;
        self.monitor_generation = self.monitor_generation.wrapping_add(1);
        self.monitor_running = false;
        self.engine.take();
        self.stream.take();
        self.active_direct_play = true;
        self.hold_playback = false;
        self.reel_muted = false;
        let mut reports = self.reports.take()?;
        reports.send("stop", &self.state);
        Some(Finish(reports.worker))
    }
    fn show(&mut self) {
        self.controls_until = Instant::now() + Duration::from_secs(3);
    }
    pub(super) fn video_viewport_pixels(&self, w: &Window) -> Option<(u32, u32)> {
        let size = self
            .video_bounds
            .get()
            .map(|b| b.size)
            .unwrap_or_else(|| w.viewport_size());
        viewport_pixels(size, w.scale_factor())
    }
    fn tick(&mut self, w: &mut Window, cx: &mut Context<Session>) -> bool {
        let viewport = self.video_viewport_pixels(w);
        let Some(engine) = self.engine.as_ref() else {
            return false;
        };
        if let Some((pw, ph)) = viewport {
            engine.set_viewport(pw, ph);
        }
        let mut state = engine.poll();
        if let Some(target_speed) = self.pending_switch_speed {
            if state.tracks.loaded && (state.tracks.speed - target_speed).abs() < 0.01 {
                self.pending_switch_speed = None;
            } else if !state.tracks.loaded && (state.tracks.speed - target_speed).abs() > 0.001 {
                Arc::make_mut(&mut state.tracks).speed = target_speed;
            }
        }
        if let Some(target_paused) = self.pending_switch_paused {
            if (state.tracks.loaded || self.image.is_some()) && state.paused == target_paused {
                self.pending_switch_paused = None;
            } else if !state.tracks.loaded && self.image.is_none() {
                state.paused = target_paused;
            }
        }
        self.stats
            .observe_source(self.stream.as_ref(), &self.metadata);
        let stats_changed = self.stats.update_telemetry(state.stats);
        let mut redraw = state.paused != self.state.paused
            || state.buffering != self.state.buffering
            || state.position.floor() != self.state.position.floor()
            || state.error.is_some()
            || state.ended
            || stats_changed
            || !Arc::ptr_eq(&state.tracks, &self.state.tracks);
        if let Some(frame) = state.frame.take()
            && let Ok(image_frame) =
                gpui::ImageFrame::from_bgra(frame.width, frame.height, frame.pixels, Duration::ZERO)
        {
            self.active_aspect = frame.active_aspect;
            if self.glow != Glow::Off {
                self.light
                    .update(frame.width, frame.height, image_frame.as_bytes());
            }
            let image = Arc::new(RenderImage::from_frames([image_frame]));
            if let Some(old) = self.image.replace(image) {
                cx.drop_image(old, Some(w));
            }
            redraw = true;
        }
        if self.screening.pre_show() && !state.ended && state.error.is_none() {
            self.state = state;
            self.advance_programme(w, cx);
            return true;
        }
        if self.image.is_some()
            && let Some(stream) = self.stream.take()
        {
            let account = self.identity.as_ref().map(|(server, _)| server.clone());
            let mut reports = Reports::start(stream, account);
            reports.send("start", &state);
            self.reports = Some(reports);
        }
        if let Some(reports) = &mut self.reports
            && (reports.paused != state.paused
                || (!state.paused && reports.last.elapsed() >= Duration::from_secs(10)))
        {
            reports.send("progress", &state);
        }
        if self
            .last_seek
            .is_none_or(|last| last.elapsed() > Duration::from_millis(400))
        {
            let seekable =
                (state.seekable || self.retry.active_target().is_some()) && state.duration > 0.;
            self.seek.update(cx, |slider, cx| {
                slider.sync(state.position, state.duration, seekable, cx)
            });
        }
        self.intermission_tick(&state, cx);
        self.state = state;
        if redraw {
            cx.notify();
        }
        self.state.error.is_none() && !self.state.ended
    }
}

impl Session {
    pub fn start(&mut self, copy: usize, version: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.start_screening(copy, version, false, w, cx);
    }
    pub(super) fn start_screening(
        &mut self,
        copy: usize,
        version: usize,
        cinema: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((server, mut movie, source)) = self.library.source(copy, version) else {
            return;
        };
        if self.library.starting_from_beginning() {
            movie.resume = 0.;
        } else if let Some(at) = self.watch.retry.override_resume(&server, &movie) {
            movie.resume = at;
        }
        let cinema = cinema && movie.resume <= 0. && !movie.series && !movie.is_episode();
        let mode = self.active_quality_mode();
        let estimate = self.library.throughput.estimate(&server.id, Instant::now());
        let request = jellyfin::StreamRequest {
            mode,
            max_bitrate_bps: jellyfin::max_bitrate_for_mode(mode, estimate),
            allow_conversion: self.library.allow_conversion_once,
        };
        let info = (server.clone(), movie.clone(), source.clone());
        self.run(
            w,
            cx,
            move || server.negotiate_stream(&movie, &source, request),
            move |view, offer, w, cx| {
                if !view.sources_open() || !view.shell.overlays().is_open(cx.entity_id(), cx) {
                    return;
                }
                match offer {
                    jellyfin::StreamOffer::Ready(stream) => {
                        view.begin_playback(stream, info, cinema, w, cx);
                    }
                    jellyfin::StreamOffer::ConversionRequired {
                        stream,
                        explanation,
                    } => {
                        let can_use_auto = mode == jellyfin::QualityMode::Original
                            && (estimate.is_some()
                                || stream
                                    .transcode_reason
                                    .as_deref()
                                    .is_some_and(|r| r.contains("Bitrate")));
                        view.library.choice = None;
                        view.library.allow_conversion_once = false;
                        view.library.quality_prompt =
                            Some(library::QualityPrompt::ConversionRequired {
                                copy,
                                version,
                                cinema,
                                stream: Box::new(stream),
                                explanation,
                                can_use_auto,
                            });
                        cx.notify();
                    }
                }
            },
        );
    }

    pub(crate) fn begin_playback(
        &mut self,
        stream: jellyfin::Stream,
        info: (Server, Movie, jellyfin::Source),
        cinema: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sources_open() || !self.shell.overlays().is_open(cx.entity_id(), cx) {
            return;
        }
        self.launch_feature(stream, info, cinema, self.selected_poster(), w, cx);
    }
    fn launch_feature(
        &mut self,
        stream: jellyfin::Stream,
        info: (Server, Movie, jellyfin::Source),
        cinema: bool,
        art: Option<artwork::Artwork>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.launch_feature_with_options(stream, info, cinema, art, false, w, cx);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_feature_with_options(
        &mut self,
        stream: jellyfin::Stream,
        info: (Server, Movie, jellyfin::Source),
        cinema: bool,
        art: Option<artwork::Artwork>,
        seamless_switch: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (server, mut movie, source) = info;
        if !seamless_switch {
            if self.library.starting_from_beginning() {
                movie.resume = 0.;
            } else if let Some(at) = self.watch.retry.override_resume(&server, &movie) {
                movie.resume = at;
            }
            self.library.restart_once = false;
        }
        let cinema = !seamless_switch
            && cinema
            && movie.resume <= 0.
            && !movie.series
            && !movie.is_episode();
        let title = movie.title.clone();
        let recovering = self.showing_player() && self.watch.retry.is_active();
        let resume = resume_start(
            movie.resume,
            recovering || seamless_switch,
            self.preferences.snapshot().disable_resume_rewind || self.watch_together_active(),
        );
        let chapters = movie.chapters.clone();
        let duration = movie.duration;
        let metadata = retry::format_metadata(&server, &movie, &source, &stream);
        let from_series = self.displayed_page() == PageId::Series
            || ((recovering || seamless_switch) && self.came_from_series());
        let preserved_screening_id = seamless_switch.then_some(self.watch.screening_id);
        let preserved_break_dismissed =
            seamless_switch && self.watch.screening.is_break_dismissed();
        let preserved_transcode_crossing = seamless_switch
            .then(|| self.watch.pending_transcode_crossing.take())
            .flatten();
        let preserved_speed = seamless_switch
            .then(|| {
                self.watch
                    .pending_switch_speed
                    .unwrap_or_else(|| self.watch.active_tracks().speed)
            })
            .filter(|speed| speed.is_finite() && (0.25..=3.0).contains(speed));
        let preserved_audio_delay = seamless_switch.then(|| self.media.audio_delay_seconds());
        let queued_seek = seamless_switch
            .then(|| self.watch.pending_transcode_seek.take())
            .flatten();
        let was_paused = seamless_switch
            && self
                .watch
                .pending_switch_paused
                .unwrap_or(self.watch.state.paused);
        let preserve_browsing = (seamless_switch && !self.showing_player())
            || ((seamless_switch || recovering) && self.shell.is_compact());
        if !preserve_browsing {
            self.library.choice = None;
            self.library.quality_prompt = None;
            self.library.quality_override = None;
            self.library.allow_conversion_once = false;
            self.library.restart_from_beginning = false;
            self.library.restart_once = false;
            self.library.throughput.cancel_measuring();
            if self.sources_open() {
                self.restore_episode_selection();
                self.shell.overlays().dismiss(w, cx);
            }
        }
        if !seamless_switch {
            self.media.cancel_quality_switch();
            self.media
                .sync_default_quality(stream.quality == jellyfin::QualityMode::Original, cx);
        }
        self.stop_playback_inner(seamless_switch, w, cx);
        if let Some(id) = preserved_screening_id {
            self.watch.screening_id = id;
        }
        self.watch.pending_transcode_seek = queued_seek;
        self.watch.pending_switch_speed = preserved_speed;
        self.watch.pending_switch_paused = seamless_switch.then_some(was_paused);
        self.watch
            .retry
            .capture(&server, &movie, &source, &stream, art.clone());
        if !preserve_browsing {
            self.watch.origin = match self.discovery.nav.read(cx).selected() {
                "player" if recovering || seamless_switch => self.watch.origin,
                "discovery" => "discovery",
                "tickets" => "tickets",
                "requests" => "requests",
                _ => "library",
            };
            self.discovery
                .nav
                .update(cx, |nav, cx| nav.set_selected("player", cx));
            self.go(PageId::Player, cx);
        } else {
            self.error = None;
            cx.notify();
        }
        self.watch.identity = Some((server.id.clone(), movie.id.clone()));
        let preview_server = server.clone();
        let preview_item = movie.id.clone();
        let is_episode = movie.is_episode();
        let options = self.preferences.snapshot().cinema;
        let will_find_trailers =
            cinema && options.count > 0 && self.catalog.current().is_some() && !is_episode;
        if !seamless_switch && !self.watch_together.pending_room_load && !recovering {
            let different_server = self
                .watch_together
                .room
                .as_ref()
                .is_some_and(|room| room.server.id != server.id);
            if different_server {
                self.leave_watch_together_group(cx);
            } else if let Some(room) = self.watch_together.room.as_mut() {
                if will_find_trailers {
                    room.queue_with_trailer_hold(vec![movie.id.clone()], 0, resume);
                } else {
                    let queue_start = if !cinema && !is_episode && resume <= 0. {
                        syncplay::SKIP_CINEMA_SENTINEL_SECS
                    } else {
                        resume
                    };
                    room.set_new_queue(vec![movie.id.clone()], 0, queue_start);
                }
            }
        }
        if is_episode {
            self.start_episode(&server, &movie, from_series, cx);
        } else if !seamless_switch {
            self.tickets
                .begin(&server, &movie, cinema, source.quality, art.clone());
        }
        if cinema
            && options.fullscreen
            && !self.shell.is_compact()
            && !crate::platform::fullscreen(w)
        {
            crate::platform::toggle_fullscreen(w);
        }
        self.prepare_screening(
            server,
            movie,
            art,
            options,
            if cinema {
                screening::ScreeningStart::Cinema
            } else {
                screening::ScreeningStart::Feature {
                    preserve_break_dismissed: preserved_break_dismissed,
                    seamless_switch,
                    preserved_crossing: preserved_transcode_crossing,
                }
            },
            cx,
        );
        if !is_episode && cinema {
            self.tickets.set_cinema_seat(
                self.watch.screening.cinema_number(),
                self.watch.screening.seat_code(),
            );
            if self.watch.screening.golden_curtains {
                self.tickets.mark_golden();
            }
        }
        let watch = &mut self.watch;
        let engine = if cinema {
            Player::prepared(
                stream.url.clone(),
                stream.authorization.clone(),
                if stream.method == "DirectPlay" {
                    0.
                } else {
                    duration
                },
            )
        } else if stream.method != "DirectPlay" {
            Player::progressive(
                stream.playback_url(resume),
                stream.authorization.clone(),
                resume,
                duration,
            )
        } else {
            Player::open(stream.url.clone(), stream.authorization.clone(), resume)
        };
        // Playback preparation may finish after the viewer chose Minimise,
        // or a seamless switch may complete while paused / after sleep timer fired.
        if was_paused
            || (hik_gpui::backend::system::resident(cx) && !self.preferences.snapshot().play_hidden)
        {
            engine.pause();
            if !was_paused {
                watch.hide_screening();
            }
        }
        engine.volume(watch.effective_volume(cx));
        if let Some(speed) = preserved_speed
            && speed.is_finite()
            && (0.25..=3.0).contains(&speed)
            && (speed - 1.0).abs() > 0.005
        {
            engine.speed(speed);
        }
        if let Some(delay) = preserved_audio_delay
            && delay.abs() > 0.001
        {
            engine.audio_delay(delay);
        }
        if self.preferences.snapshot().volume_levelling {
            engine.level_audio();
        }
        if let Some((pw, ph)) = watch.video_viewport_pixels(w) {
            engine.set_viewport(pw, ph);
        }
        // Both text styles share one draggable native overlay. Bitmap tracks stay in mpv.
        engine.boxed_subtitles(true);
        watch.restore_subtitles = self.preferences.snapshot().subtitles_enabled;
        watch
            .caption
            .restore(self.preferences.snapshot().subtitle_position);
        watch.external = (!stream.external_subtitles.is_empty()).then(|| stream.clone());
        watch.engine = Some(engine);
        watch.set_glow(watch.glow);
        watch.active_direct_play = stream.method == "DirectPlay";
        watch.stream = Some(stream);
        watch.title = title;
        watch.metadata = metadata;
        watch.chapters = chapters;
        watch.pointer = None;
        watch.volume_hovered = false;
        watch.state = Snapshot {
            buffering: true,
            paused: was_paused,
            position: resume,
            tracks: Arc::new(player::Tracks {
                speed: preserved_speed.unwrap_or(1.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        watch.last_seek = None;
        watch.seek.update(cx, |s, cx| {
            s.set_chapters(watch.chapters.clone(), cx);
            s.set_preview_source(preview_server, preview_item, cx);
            s.sync(0., 0., false, cx);
        });
        if !preserve_browsing {
            watch.show();
            w.focus(&watch.area, cx);
        }
        self.monitor_player(w, cx);
    }

    pub(crate) fn enter_player_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.go(PageId::Player, cx);
        self.sync_reel_mute(cx);
        self.watch.show();
        w.focus(&self.watch.area, cx);
        if self.watch.needs_monitor() {
            self.monitor_player(w, cx);
        }
    }

    pub(crate) fn restore_player_origin(&mut self, cx: &mut Context<Self>) {
        let origin = self.watch.origin;
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected(origin, cx));
    }

    pub(crate) fn pause_for_browsing(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.watch_together_controls_playback() {
            return;
        }
        self.watch.monitor_generation = self.watch.monitor_generation.wrapping_add(1);
        self.watch.monitor_running = false;
        if self.watch.episodes.counting_down() || self.watch.state.ended {
            self.stop_playback(w, cx);
            return;
        }
        self.watch.release_display();
        self.watch.retry.cancel_pending();
        self.cancel_countdown();
        let logging = self.preferences.snapshot().logging_enabled;
        let watch = &mut self.watch;
        let Some(engine) = &watch.engine else { return };
        engine.pause();
        watch.state.paused = true;
        watch.pause_pending_switch();
        watch.pause_stats_sampling(logging);
        watch.hide_screening();
        if let Some(reports) = &mut watch.reports {
            reports.send("progress", &watch.state);
            self.record_current_progress();
        }
    }

    fn record_current_progress(&mut self) {
        if let Some((server, item)) = self.watch.identity.clone() {
            self.record_progress(
                &server,
                &item,
                self.watch.state.position,
                self.watch.state.ended,
            );
        }
    }

    fn record_progress(&mut self, server: &str, item: &str, position: f64, ended: bool) {
        self.library.record_playback(server, item, position, ended);
        self.tv.record_playback(server, item, position, ended);
    }

    pub(crate) fn monitor_player(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.watch.monitor_generation = self.watch.monitor_generation.wrapping_add(1);
        self.watch.monitor_running = true;
        let monitor_gen = self.watch.monitor_generation;
        let timer = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let mut interval = 16;
            loop {
                timer.timer(Duration::from_millis(interval)).await;
                let result = cx.update(|w, cx| {
                    this.update(cx, |v, cx| {
                        if v.watch.monitor_generation != monitor_gen
                            || v.quitting
                            || v.watch.engine.is_none()
                        {
                            if v.watch.monitor_generation == monitor_gen {
                                v.watch.monitor_running = false;
                            }
                            return false;
                        }
                        if !v.showing_player() && !v.watch_together_controls_playback() {
                            v.pause_for_browsing(w, cx);
                            return false;
                        }
                        if v.watch_together_active() {
                            v.poll_watch_together_once(w, cx);
                        }
                        v.sync_reel_mute(cx);
                        v.watch.hold_playback = v.watch_together_controls_playback()
                            && v.watch_together_holding_playback();
                        if !v.media.switching_quality
                            && !v.watch.screening.in_break()
                            && let Some(target_secs) = v.watch.pending_transcode_seek.take()
                        {
                            let tier = v.media.quality_tier;
                            v.switch_quality_at(tier, None, target_secs, w, cx);
                        }
                        if v.sync_watch_stats() {
                            cx.notify();
                        }
                        let previous = v.media.open().then(|| v.watch.active_tracks().clone());
                        let playing = v.watch.tick(w, cx);
                        v.flush_pending_sync_seek();
                        if let Some(at) = v.watch.screening.take_intermission_entered()
                            && v.watch_together_controls_playback()
                            && let Some(room) = v.watch_together.room.as_mut()
                        {
                            room.enter_intermission(at);
                        }
                        if v.watch.image.is_some()
                            && !v.watch.screening.pre_show()
                            && !v.watch.state.buffering
                            && !v.watch.state.seeking
                            && !v.watch.has_seek_in_flight()
                            && v.watch.pending_sync_seek.is_none()
                            && v.watch.pending_transcode_seek.is_none()
                            && !v.media.switching_quality
                            && v.watch_together_controls_playback()
                        {
                            let seek_target = v.watch_together.room.as_mut().and_then(|room| {
                                room.finish_trailers_or_seek(v.watch.state.position)
                            });
                            if let Some(target) = seek_target {
                                v.apply_local_seek_from_sync(target, false);
                            }
                        }
                        if let Some(previous) = previous {
                            let current = v.watch.active_tracks();
                            if previous.subtitles != current.subtitles
                                || previous.audio != current.audio
                            {
                                v.sync_track_select(w, cx);
                            }
                        }
                        let watch = &v.watch;
                        let running = if watch.screening.pre_show() {
                            watch.screening.preview_playing()
                        } else {
                            !watch.screening.in_break()
                                && watch.image.is_some()
                                && !watch.state.paused
                                && !watch.state.buffering
                                && !watch.state.ended
                                && watch.state.error.is_none()
                        };
                        v.watch.awake.set(
                            running
                                && v.showing_player()
                                && w.is_visible()
                                && !hik_gpui::backend::system::resident(cx),
                        );
                        let controls_now = v.watch.controls_visible(v.media.open(), w, cx);
                        if v.watch.last_controls_visible && !controls_now {
                            cx.notify();
                        }
                        v.watch.last_controls_visible = controls_now;
                        if let Some(hud) = v.watch.seek_hud {
                            let elapsed = hud.updated.elapsed();
                            if elapsed >= SEEK_HUD_TTL {
                                v.watch.seek_hud = None;
                                cx.notify();
                            } else if !HikUiState::snapshot(cx).reduced_motion
                                && SEEK_HUD_TTL.saturating_sub(elapsed).as_secs_f32() * 1000.
                                    <= SEEK_HUD_FADE_MS + 32.
                            {
                                cx.notify();
                            }
                        }
                        if let Some(pulse) = v.watch.toggle_pulse {
                            if pulse.started.elapsed() >= TOGGLE_PULSE_TTL {
                                v.watch.toggle_pulse = None;
                                cx.notify();
                            } else if !HikUiState::snapshot(cx).reduced_motion {
                                cx.notify();
                            }
                        }
                        v.sync_video_cursor(w, cx);
                        if playing && v.watch.restore_subtitles && v.watch.image.is_some() {
                            v.restore_captions(cx);
                        }
                        let state = &v.watch.state;
                        if !v.watch.screening.pre_show()
                            && v.watch.reports.is_some()
                            && v.tickets.sample(
                                state.position,
                                state.duration,
                                state.paused || state.buffering || v.watch.screening.in_break(),
                                state.tracks.speed,
                            )
                        {
                            v.watch.screening.awarded = Some(Instant::now());
                            cx.notify();
                        }
                        interval = if state.paused
                            && !v.watch.screening.pre_show()
                            && !v.watch.screening.resuming_break()
                        {
                            100
                        } else {
                            16
                        };
                        if !playing {
                            if v.watch.monitor_generation == monitor_gen {
                                v.watch.monitor_running = false;
                            }
                            if v.watch.state.ended {
                                if !v.start_countdown(w, cx) {
                                    v.finish_ended_playback(w, cx);
                                }
                            } else if let Some(reason) = v.watch.state.error.clone() {
                                v.handle_playback_failure(reason, w, cx);
                            }
                        }
                        playing
                    })
                });
                if !matches!(result, Ok(Ok(true))) {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn stop_playback(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.media.cancel_quality_switch();
        self.stop_playback_inner(false, w, cx);
    }

    pub(crate) fn clear_playback_for_quit(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.media.cancel_quality_switch();
        self.watch.retry.clear();
        self.cancel_sleep_timer(cx);
        self.watch
            .seek
            .update(cx, |timeline, cx| timeline.clear_preview_source(cx));
        self.tickets.stop();
        if let Some(w) = window {
            if self.media.open()
                && let Some(dialog) = self.media.dialog.take()
            {
                let host = self.shell.overlays();
                if host.top(cx).is_some_and(|kind| kind.is_transient_popup()) {
                    host.dismiss(w, cx);
                }
                host.dismiss_instance(dialog, w, cx);
            }
            self.watch.screening.drop_images(w, cx);
            if let Some(frame) = self.watch.image.take() {
                cx.drop_image(frame, Some(w));
            }
        } else {
            self.watch.image = None;
        }
        self.locked = false;
        self.watch.identity = None;
        self.watch.light = Default::default();
        self.watch.surface.set(None);
        self.watch.video_hovered = false;
        self.watch.video_bounds.set(None);
        self.watch.last_controls_visible = false;
        self.watch.seek_hud = None;
        self.watch.toggle_pulse = None;
        self.watch.pending_transcode_seek = None;
        self.watch.pending_transcode_crossing = None;
        self.watch.pending_sync_seek = None;
        self.watch.superseded_sync_seek = None;
        self.cursor.set_hidden(None, false);
    }

    fn stop_playback_inner(
        &mut self,
        preserve_session_controls: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.watch.retry.clear();
        if !preserve_session_controls {
            self.cancel_sleep_timer(cx);
        }
        self.watch
            .seek
            .update(cx, |timeline, cx| timeline.clear_preview_source(cx));
        if self.media.open()
            && let Some(dialog) = self.media.dialog.take()
        {
            let host = self.shell.overlays();
            if host.top(cx).is_some_and(|kind| kind.is_transient_popup()) {
                host.dismiss(w, cx);
            }
            host.dismiss_instance(dialog, w, cx);
        }
        if !preserve_session_controls {
            self.tickets.stop();
        }
        self.watch.screening.drop_images(w, cx);
        if let Some(finish) = self.watch.take_session() {
            self.record_current_progress();
            self.pending_stops.retain(|f| !f.0.is_finished());
            self.pending_stops.push(finish);
        }
        if let Some(frame) = self.watch.image.take() {
            cx.drop_image(frame, Some(w));
        }
        self.locked = false;
        self.watch.identity = None;
        self.watch.light = Default::default();
        self.watch.surface.set(None);
        self.watch.video_hovered = false;
        self.watch.video_bounds.set(None);
        self.watch.last_controls_visible = false;
        self.watch.seek_hud = None;
        self.watch.toggle_pulse = None;
        self.watch.pending_transcode_seek = None;
        self.watch.pending_transcode_crossing = None;
        self.watch.pending_sync_seek = None;
        self.watch.superseded_sync_seek = None;
        self.cursor.set_hidden(None, false);
    }

    pub(crate) fn should_hide_video_cursor(&self, w: &Window, cx: &App) -> bool {
        if self.quitting
            || !w.is_visible()
            || !w.is_window_active()
            || hik_gpui::backend::system::resident(cx)
            || self.shell.overlays().has_modal(cx)
            || self.shell.overlays().top(cx).is_some()
        {
            return false;
        }
        if self.showing_player() {
            if self.watch.retry.is_active()
                || self.watch.episodes.counting_down()
                || self.watch.controls_visible(self.media.open(), w, cx)
                || !self.watch.video_pointer_over(w, self.shell.is_compact())
            {
                return false;
            }
            if self.watch.screening.pre_show() {
                return self.watch.screening.preview_playing();
            }
            return !self.watch.screening.in_break()
                && self.watch.image.is_some()
                && !self.watch.state.paused
                && !self.watch.state.buffering
                && !self.watch.state.ended
                && self.watch.state.error.is_none();
        }
        self.reel.can_hide_cursor()
    }

    pub(crate) fn sync_video_cursor(&mut self, w: &Window, cx: &App) {
        let hide = self.should_hide_video_cursor(w, cx);
        self.cursor.set_hidden(Some(w), hide);
    }

    fn toggle_movie(&mut self, cx: &mut Context<Self>) {
        self.watch.screening.clear_sleep_pause();
        if self.watch.screening.in_break() {
            if self.watch_together_controls_playback()
                && let Some(room) = self.watch_together.room.as_mut()
            {
                let pos = self.watch.state.position;
                room.resume_from_intermission(pos);
                cx.notify();
                return;
            }
            self.watch.resume_feature(cx);
            return;
        }
        if self.watch.screening.pre_show() {
            if self.watch.screening.dismiss_end_card_if_open() {
                cx.notify();
                return;
            }
            if let Some(was_paused) = self.watch.screening.preview_paused() {
                self.watch.toggle_pulse = Some(TogglePulse {
                    paused: !was_paused,
                    started: Instant::now(),
                });
            }
            self.watch.screening.toggle_preview();
            cx.notify();
            return;
        }
        self.watch.show();
        if self.watch_together_controls_playback()
            && let Some(room) = self.watch_together.room.as_mut()
        {
            if room.trailer_hold == syncplay::TrailerHold::ReadyWaitingForGroup {
                room.start_feature_for_group();
                cx.notify();
                return;
            }
            let next_paused = !self
                .watch
                .pending_switch_paused
                .unwrap_or(self.watch.state.paused);
            self.watch.toggle_pulse = Some(TogglePulse {
                paused: next_paused,
                started: Instant::now(),
            });
            if next_paused {
                room.pause();
            } else {
                room.unpause();
            }
            cx.notify();
            return;
        }
        if let Some(engine) = &self.watch.engine {
            let next_paused = !self
                .watch
                .pending_switch_paused
                .unwrap_or(self.watch.state.paused);
            self.watch.toggle_pulse = Some(TogglePulse {
                paused: next_paused,
                started: Instant::now(),
            });
            if self.media.switching_quality
                || self.watch.pending_switch_paused.is_some()
                || !self.watch.state.tracks.loaded
            {
                self.watch.pending_switch_paused = Some(next_paused);
                self.watch.state.paused = next_paused;
                if next_paused {
                    engine.pause();
                } else {
                    engine.resume();
                }
            } else {
                engine.toggle();
            }
        }
        cx.notify();
    }

    fn mute(&mut self, cx: &mut Context<Self>) {
        let level = if self.watch.volume.read(cx).value() > 0. {
            0.
        } else {
            self.watch.restored_volume
        };
        self.watch
            .volume
            .update(cx, |s, cx| s.sync(level, 100., true, cx));
        self.watch.set_volume(level);
        cx.notify();
    }

    fn skip(&mut self, amount: f64, cx: &mut Context<Self>) {
        if !self.watch.can_seek()
            && (self.watch.screening.pre_show()
                || self.watch.screening.in_break()
                || self.watch.retry.active_target().is_none()
                || !self.watch.state.duration.is_finite()
                || self.watch.state.duration <= 0.)
        {
            return;
        }
        let (pos, dur) = self.watch.active_position_duration();
        let target =
            SeekHud::accumulate(&mut self.watch.seek_hud, amount, pos, dur, Instant::now());
        self.seek_player_or_trailer(target, cx);
        if dur.is_finite() && dur > 0. {
            self.watch
                .seek
                .update(cx, |slider, cx| slider.sync(target, dur, true, cx));
        }
        cx.notify();
    }

    fn volume_scroll(&mut self, event: &gpui::ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.watch
            .volume
            .update(cx, |slider, cx| slider.scroll_volume(event, cx));
    }

    fn volume_control(
        &self,
        compact: bool,
        w: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let volume = &self.watch.volume;
        let muted = volume.read(cx).value() == 0.;
        let speaker = transport::icon(
            "speaker",
            if muted { "Unmute" } else { "Mute" },
            if muted {
                icon!("speaker-slash")
            } else {
                icon!("speaker-high")
            },
        )
        .toggled(muted)
        .on_click(cx.listener(|v, _, _, cx| v.mute(cx)));
        let expanded = !compact
            || self.watch.volume_hovered
            || volume.read(cx).dragging()
            || volume.focus_handle(cx).is_focused(w);
        let slider = div()
            .w(px(if compact { 78. } else { 92. }))
            .child(volume.clone());
        div()
            .id("volume-controls")
            .flex()
            .items_center()
            .gap(px(4.))
            .on_hover(cx.listener(|v, over: &bool, _, cx| {
                v.watch.volume_hovered = *over;
                v.watch.show();
                cx.notify();
            }))
            .when(compact && expanded, |el| {
                el.child(div().w(px(78.)).child(volume.clone()))
            })
            .child(speaker)
            .when(!compact, |el| el.child(slider))
    }

    fn player_header(&self, compact: bool, cx: &Context<Self>) -> gpui::Div {
        if compact {
            return div();
        }
        let back = transport::icon("end", "Back to library", icon!("arrow-left"))
            .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx)));
        let row = div().flex().items_center().gap(px(8.)).child(back);
        row.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(17.))
                        .child(self.watch.title.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(white().opacity(0.8))
                        .child(self.watch.metadata.clone()),
                ),
        )
        .children(self.watch_together_hud_badge())
    }

    fn player_footer(&self, compact: bool, w: &Window, cx: &Context<Self>) -> gpui::Div {
        let watch = &self.watch;
        let in_trailer = watch.screening.preview_engine().is_some();
        let (pos, dur) = watch.active_position_duration();
        let stamp = || {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .child(format!("{} / {}", time(pos), time(dur)))
        };
        let volume = self.volume_control(compact, w, cx);
        let bar = div().w_full().flex().items_center();
        if compact {
            return div()
                .flex()
                .flex_col()
                .w_full()
                .child(watch.seek.clone())
                .child(
                    bar.gap(px(6.))
                        .child(watch.toggle_button("lower-play", cx))
                        .child(stamp())
                        .child(div().flex_1())
                        .child(volume)
                        .child(self.media_buttons(cx)),
                );
        }
        let fullscreen = crate::platform::fullscreen(w);
        let expand = transport::icon(
            "fullscreen",
            if fullscreen {
                "Exit fullscreen"
            } else {
                "Fullscreen"
            },
            if fullscreen {
                icon!("arrows-in")
            } else {
                icon!("arrows-out")
            },
        )
        .on_click(cx.listener(|v, _, w, cx| {
            v.watch.show();
            crate::platform::toggle_fullscreen(w);
            cx.notify();
        }));
        let prev = watch.chapter(false);
        let next = watch.chapter(true);
        let narrow = w.viewport_size().width < px(760.);
        let mut buttons = bar.gap(px(4.)).child(watch.toggle_button("lower-play", cx));
        if !in_trailer && !watch.chapters.is_empty() {
            buttons = buttons
                .child(
                    transport::icon("previous-chapter", "Previous chapter", icon!("skip-back"))
                        .disabled(prev.is_none())
                        .on_click(cx.listener(|v, _, _, cx| v.jump_chapter(false, cx))),
                )
                .child(
                    transport::icon("next-chapter", "Next chapter", icon!("skip-forward"))
                        .disabled(next.is_none())
                        .on_click(cx.listener(|v, _, _, cx| v.jump_chapter(true, cx))),
                );
        }
        buttons = buttons
            .child(
                transport::icon(
                    "rewind",
                    "Back 10 seconds",
                    icon!("arrow-counter-clockwise"),
                )
                .disabled(!watch.can_seek_any())
                .on_click(cx.listener(|v, _, _, cx| v.skip(-10., cx))),
            )
            .child(
                transport::icon("forward", "Forward 30 seconds", icon!("arrow-clockwise"))
                    .disabled(!watch.can_seek_any())
                    .on_click(cx.listener(|v, _, _, cx| v.skip(30., cx))),
            )
            .child(volume)
            .when(!narrow, |row| row.child(stamp().ml(px(10.))))
            .child(div().flex_1().min_w_0())
            .child(self.media_buttons(cx))
            .when(!in_trailer, |row| {
                row.child(
                    transport::icon(
                        "watch-together",
                        if self.watch_together_active() {
                            "Watch Together (Active)"
                        } else {
                            "Watch Together"
                        },
                        icon!("users-three"),
                    )
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.watch.show();
                        v.open_watch_together_dialog(w, cx);
                    })),
                )
                .child(
                    transport::icon(
                        "stats-toggle",
                        if watch.stats_visible(self.preferences.snapshot().stats_enabled) {
                            "Hide Stats for Nerds"
                        } else {
                            "Show Stats for Nerds"
                        },
                        icon!("pulse"),
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_stats_overlay(cx))),
                )
            })
            .child(expand);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .when(narrow, |row| row.child(stamp()))
                    .child(div().flex_1().min_w_0().child(watch.seek.clone())),
            )
            .child(buttons)
    }

    fn jump_chapter(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(target) = self.watch.chapter(forward) {
            self.seek_player_or_trailer(target, cx);
            cx.notify();
        }
    }

    pub(crate) fn compact_aspect_item(&self, cx: &Context<Self>) -> hik_gpui::app::ToolbarItem {
        let label = if self.locked {
            "Unlock aspect ratio"
        } else {
            "Lock aspect ratio"
        };
        let glyph = if self.locked {
            icon!("lock-simple")
        } else {
            icon!("lock-simple-open")
        };
        let view = cx.weak_entity();
        hik_gpui::app::ToolbarItem::new("aspect", label, glyph)
            .sf_symbol(if self.locked {
                "lock.fill"
            } else {
                "lock.open.fill"
            })
            .active(self.locked)
            .on_click(move |_, cx| {
                let _ = view.update(cx, |v, cx| {
                    v.locked = !v.locked;
                    v.watch.show();
                    cx.notify();
                });
            })
    }

    pub(super) fn seek_player_or_trailer(&mut self, seconds: f64, _cx: &mut Context<Self>) {
        if self.watch.screening.seek_preview(seconds) {
            self.watch.last_seek = Some(Instant::now());
            self.watch.show();
            return;
        }
        if self.watch_together_controls_playback()
            && let Some(room) = &self.watch_together.room
            && !room.playlist_item_id.is_empty()
        {
            if seconds.is_finite() && seconds >= 0. {
                let dur = self.watch.state.duration;
                let clamped = if dur.is_finite() && dur > 0. {
                    seconds.clamp(0., dur)
                } else {
                    seconds.max(0.)
                };
                self.watch.pending_sync_seek = None;
                self.watch.pending_transcode_crossing = None;
                self.watch.superseded_sync_seek = None;
                room.seek(clamped);
                self.watch.last_seek = Some(Instant::now());
                self.watch.show();
            }
            return;
        }
        self.seek_feature_locally(seconds);
    }

    // Both local and server-ordered seeks must follow an in-flight quality
    // change onto the replacement stream without sending a second room seek.
    fn seek_feature_locally(&mut self, seconds: f64) {
        self.seek_feature_locally_with_record(seconds, true);
    }

    pub(super) fn flush_pending_sync_seek(&mut self) {
        if !self.watch_together_controls_playback() {
            self.watch.pending_sync_seek = None;
            self.watch.superseded_sync_seek = None;
            self.watch.screening.clear_deferred_break_guard();
            return;
        }
        if let Some((target, since)) = self.watch.superseded_sync_seek
            && !self.watch.has_seek_in_flight()
            && ((self.watch.state.position - target).abs() <= 1.0
                || since.elapsed() >= Duration::from_secs(6))
        {
            self.watch.superseded_sync_seek = None;
        }
        match self.watch.pending_sync_seek {
            Some(PendingSyncSeek::WaitingForDuration {
                target,
                record_user_seek,
                since,
            }) => {
                if self.watch.screening.pre_show() || self.watch.screening.in_break() {
                    return;
                }
                if self.watch.state.duration > 0. {
                    self.watch.pending_sync_seek = None;
                    let clamped = target.clamp(0., self.watch.state.duration);
                    let can_seek = self.watch.can_seek();
                    self.seek_feature_locally_with_record(clamped, record_user_seek);
                    if self.watch.pending_transcode_seek.is_some()
                        && let Some(room) = self.watch_together.room.as_mut()
                    {
                        room.clear_deferred_play();
                    }
                    let latest_seq = self
                        .watch
                        .engine
                        .as_ref()
                        .map_or(0, crate::player::Player::seek_seq);
                    if can_seek
                        && !self.media.switching_quality
                        && (latest_seq > self.watch.state.seek_seq
                            || (self.watch.state.position - clamped).abs() > 0.5)
                    {
                        self.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForConfirm {
                            target: clamped,
                            seq: latest_seq,
                            since: Instant::now(),
                        });
                    }
                    self.reconcile_break_seek_guard_for_sync(clamped, false);
                } else if since.elapsed() >= Duration::from_secs(6) {
                    // Bounded fallback for streams that never report duration.
                    self.watch.pending_sync_seek = None;
                    self.reconcile_break_seek_guard_for_sync(target, false);
                }
            }
            Some(PendingSyncSeek::WaitingForConfirm { target, seq, since })
                if self.watch.engine.is_none()
                    || (seq > 0 && self.watch.state.seek_seq >= seq)
                    || (seq == 0
                        && ((self.watch.state.position - target).abs() <= 1.0
                            || since.elapsed() >= Duration::from_secs(6))) =>
            {
                self.watch.pending_sync_seek = None;
            }
            _ => {}
        }
    }

    pub(super) fn seek_feature_locally_with_record(
        &mut self,
        seconds: f64,
        record_user_seek: bool,
    ) {
        if self.watch.can_seek() {
            self.watch.pending_sync_seek = None;
            if record_user_seek {
                self.watch.seek_to(seconds);
            } else {
                self.watch.seek_to_drift(seconds);
            }
            if self.media.switching_quality
                && !self.watch.screening.pre_show()
                && !self.watch.screening.in_break()
                && seconds.is_finite()
                && self.watch.state.duration > 0.
            {
                self.watch.pending_transcode_seek =
                    Some(seconds.clamp(0., self.watch.state.duration));
                if record_user_seek {
                    self.watch.pending_transcode_crossing = None;
                } else if let Some(at) = self.watch.screening.raw_intermission_mark()
                    && !self.watch.screening.is_break_dismissed()
                {
                    let origin = self
                        .watch
                        .screening
                        .crossing_origin_pos()
                        .unwrap_or(self.watch.state.position);
                    if origin.is_finite() && origin < at {
                        self.watch.pending_transcode_crossing = Some((at, origin));
                    }
                }
            }
        } else if !self.watch.screening.pre_show()
            && !self.watch.screening.in_break()
            && seconds.is_finite()
            && self.watch.state.duration > 0.
            && self.watch.retry.active_target().is_some()
        {
            self.watch.pending_sync_seek = None;
            self.watch.pending_transcode_seek = Some(seconds.clamp(0., self.watch.state.duration));
            if record_user_seek {
                self.watch.pending_transcode_crossing = None;
                self.watch.last_seek = Some(Instant::now());
                self.watch.show();
            } else if let Some(at) = self.watch.screening.raw_intermission_mark()
                && !self.watch.screening.is_break_dismissed()
            {
                let origin = self
                    .watch
                    .screening
                    .crossing_origin_pos()
                    .unwrap_or(self.watch.state.position);
                if origin.is_finite() && origin < at {
                    self.watch.pending_transcode_crossing = Some((at, origin));
                }
            }
        } else if !self.watch.screening.pre_show()
            && !self.watch.screening.in_break()
            && seconds.is_finite()
            && seconds >= 0.
            && self.watch.engine.is_some()
            && self.watch.state.duration <= 0.
        {
            self.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForDuration {
                target: seconds,
                record_user_seek,
                since: Instant::now(),
            });
        }
    }

    pub fn player_screen(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        if self.watch.retry.is_active() {
            return self.recovery_overlay(w, cx).into_any_element();
        }
        let compact = self.shell.is_compact();
        let watch = &self.watch;
        if let Some(next) = self.countdown_panel(w, cx) {
            return next.into_any_element();
        }
        if watch.engine.is_none() && watch.image.is_none() {
            let t = HikUiState::window_snapshot(w, cx).theme;
            return div()
                .id("player-empty")
                .debug_selector(|| "player-empty".into())
                .track_focus(&watch.area)
                .relative()
                .w_full()
                .h(if compact {
                    w.viewport_size().height.max(px(120.))
                } else {
                    (w.viewport_size().height - px(120.)).max(px(140.))
                })
                .when(compact, |d| d.bg(black()))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .when(compact, |d| {
                    d.child(
                        self.shell
                            .compact_drag_area()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right(px(152.))
                            .h(px(44.)),
                    )
                })
                .child(
                    div()
                        .id("no-playback")
                        .debug_selector(|| "no-playback".into())
                        .accessibility_id("no-playback")
                        .role(gpui::Role::Status)
                        .aria_label("Nothing playing")
                        .text_size(px(if compact { 14. } else { 15. }))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if compact {
                            white().opacity(0.68)
                        } else {
                            t.text_secondary
                        })
                        .child("Nothing playing"),
                )
                .when(!compact, |d| {
                    d.child(
                        HikButton::new("player-library", "Browse Library")
                            .variant(ButtonVariant::PrimaryCta)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.discovery
                                    .nav
                                    .update(cx, |nav, cx| nav.set_selected("library", cx));
                                v.go(PageId::Library, cx);
                                v.library_return(w, cx);
                            })),
                    )
                })
                .into_any_element();
        }
        let controls = watch.controls_visible(self.media.open(), w, cx);
        let fullscreen = crate::platform::fullscreen(w);
        let inset_player = !compact && !fullscreen;
        let ui = HikUiState::window_snapshot(w, cx);
        let layout = hik_gpui::layout::ShellLayout::for_theme(ui.theme_id);
        let corner_radius = if inset_player {
            artwork::canvas_inner_radius(&ui.theme, compact)
        } else {
            0.
        };
        let top_inset = if layout.glass && inset_player {
            layout.toolbar
        } else {
            0.
        };
        let video_bounds = watch.video_bounds.clone();
        let feature_viewport = watch.engine.as_ref().map(Player::viewport_handle);
        let trailer_viewport = watch
            .screening
            .preview_engine()
            .map(Player::viewport_handle);
        let mut video = div()
            .id("cinema-player")
            .debug_selector(|| "cinema-player".into())
            .on_hover(cx.listener(|v, over: &bool, _, _| {
                v.watch.video_hovered = *over;
                if !*over {
                    v.cursor.set_hidden(None, false);
                }
            }))
            .on_scroll(cx.listener(Self::volume_scroll))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        video_bounds.set(Some(bounds));
                        if let Some((pw, ph)) = viewport_pixels(bounds.size, w.scale_factor()) {
                            if let Some(vp) = &feature_viewport {
                                vp.set(pw, ph);
                            }
                            if let Some(vp) = &trailer_viewport {
                                vp.set(pw, ph);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .when(self.media.open(), |el| {
                // HIK's popup backdrop occludes the underlying video. Keep wheel
                // input on the exposed picture, after the card has had first use.
                let view = cx.entity().downgrade();
                el.child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, w, _| {
                            w.on_mouse_event(move |event: &gpui::ScrollEvent, phase, w, cx| {
                                if phase.bubble() && bounds.contains(&event.position) {
                                    let _ = view.update(cx, |v, cx| {
                                        if v.media.dialog.is_some()
                                            && v.media.dialog == v.shell.overlays().instance(cx)
                                            && !v.media.over_buttons(event.position)
                                        {
                                            v.volume_scroll(event, w, cx);
                                        }
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
            })
            .track_focus(&watch.area)
            .role(gpui::Role::Group)
            .aria_label(watch.title.clone())
            .absolute()
            .inset_0()
            .when(top_inset > 0., |el| el.top(px(top_inset)))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
            .bg(black())
            .text_color(white())
            .when_some(watch.image.clone(), |el, image| {
                el.child(surround::contained_video(image, corner_radius, 1.))
                    .when(watch.glow != Glow::Off, |el| {
                        el.child(watch.letterbox(corner_radius))
                    })
            })
            .when(
                !watch.screening.pre_show() && !watch.screening.in_break() && watch.image.is_some(),
                |el| {
                    el.child(
                        div()
                            .debug_selector(|| "video-click-surface".into())
                            .absolute()
                            .inset_0()
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|v, event: &gpui::MouseDownEvent, w, cx| {
                                    if event.click_count == 0
                                        || v.media.open()
                                        || v.shell.overlays().top(cx).is_some()
                                    {
                                        return;
                                    }
                                    w.focus(&v.watch.area, cx);
                                    v.toggle_movie(cx);
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                },
            )
            .when(compact, |el| {
                el.child(
                    self.shell
                        .compact_drag_area()
                        .absolute()
                        .top_0()
                        .left(px(8.))
                        .right(px(186.))
                        .h(px(44.)),
                )
            });
        if self.watch.screening.pre_show() || self.watch.screening.in_break() {
            video = video.child(self.programme_overlay(corner_radius, w, cx));
        } else if watch.image.is_none() {
            video = video.child(self.preparation_overlay(corner_radius, w, cx));
        } else {
            if controls {
                // Paint only over the video. The picture stays the same size as the controls hide.
                let gradient = |angle| {
                    linear_gradient(
                        angle,
                        linear_color_stop(black().opacity(0.87), 0.),
                        linear_color_stop(black().opacity(0.), 1.),
                    )
                };
                let inset = if compact { 10. } else { 18. };
                video = video
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
                            .bg(black().opacity(if watch.state.paused { 0.22 } else { 0.05 })),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(if compact { 66. } else { 106. }))
                            .when(corner_radius > 0., |el| el.rounded_t(px(corner_radius)))
                            .bg(gradient(180.)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(if compact { 7. } else { 15. }))
                            .left(px(inset))
                            .right(px(if compact { 158. } else { inset }))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .child(self.player_header(compact, cx)),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(if compact { 66. } else { 118. }))
                            .when(corner_radius > 0., |el| el.rounded_b(px(corner_radius)))
                            .bg(gradient(0.)),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom(px(if compact { 6. } else { 11. }))
                            .left(px(inset))
                            .right(px(inset))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .child(self.player_footer(compact, w, cx)),
                    );
            }
            let wt_room = self
                .watch_together
                .room
                .as_ref()
                .filter(|_| self.watch_together_controls_playback());
            let trailer_waiting = wt_room.and_then(syncplay::WatchTogether::trailer_waiting_banner);
            let sync_status = wt_room.and_then(syncplay::WatchTogether::sync_status);
            let buffering = (watch.state.buffering && !watch.state.paused).then_some("Buffering…");
            if let Some((heading, button_label)) = trailer_waiting {
                let start_requested = wt_room.is_some_and(|r| r.trailer_start_requested);
                let subtitle = if start_requested {
                    "Click below to start immediately for everyone"
                } else {
                    "Waiting for the group…"
                };
                video = video.child(
                    div()
                        .debug_selector(|| "wt-trailer-waiting".into())
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .w(px(330.))
                                .max_w(gpui::relative(0.9))
                                .rounded(px(16.))
                                .bg(gpui::rgba(0x121118e0))
                                .border_1()
                                .border_color(white().opacity(0.18))
                                .shadow(ui.theme.float_shadows())
                                .px(px(22.))
                                .py(px(18.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(
                                            HikSpinner::new("wt-waiting-spinner", heading)
                                                .accent(true),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(white())
                                                .child(heading),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_center()
                                        .text_size(px(12.))
                                        .text_color(white().opacity(0.72))
                                        .child(subtitle),
                                )
                                .child(
                                    HikButton::new("wt-start-feature", button_label)
                                        .variant(ButtonVariant::PrimaryCta)
                                        .full_width(true)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            if let Some(room) = v.watch_together.room.as_mut() {
                                                room.start_feature_for_group();
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            } else if let Some(message) = sync_status.or(buffering)
                && watch.toggle_pulse.is_none()
            {
                video = video.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    HikSpinner::new("buffer", message)
                                        .accent(sync_status.is_some()),
                                )
                                .child(message),
                        ),
                );
            }
        }
        if let Some(hud) = watch
            .seek_hud
            .and_then(|hud| seek_hud_pill(hud, compact, HikUiState::snapshot(cx).reduced_motion))
        {
            video = video.child(hud);
        }
        let reduced = HikUiState::snapshot(cx).reduced_motion;
        if let Some(pulse) = watch
            .toggle_pulse
            .and_then(|p| toggle_pulse_overlay(p, compact, reduced))
        {
            video = video.child(pulse);
            if !reduced && w.is_visible() && !hik_gpui::backend::system::resident(cx) {
                w.request_animation_frame();
            }
        }
        if !watch.screening.pre_show() && !watch.screening.in_break() && watch.state.tracks.boxed {
            let prefs = self.preferences.snapshot();
            video = video.child(caption::overlay(
                &watch.state.tracks.text,
                prefs.boxed_subtitles,
                self.media.size.read(cx).value().round() as u16,
                &prefs.subtitle_color,
                compact,
                controls,
                cx,
            ));
        }
        if !compact
            && !watch.screening.pre_show()
            && !watch.screening.in_break()
            && watch.stats_visible(self.preferences.snapshot().stats_enabled)
        {
            video = video.child(self.stats_overlay(w, cx));
        }
        if let Some(skip) = self.segment_button(cx) {
            video = video.child(skip);
        }
        if let Some(notice) = self.screening_notice(corner_radius, w, cx) {
            video = video.child(notice);
        }
        if let Some(message) = self.warning(cx) {
            video = video.child(
                div()
                    .absolute()
                    .top(px(60.))
                    .left(px(18.))
                    .right(px(18.))
                    .child(message),
            );
        }
        video
            .on_mouse_move(cx.listener(|v, event: &gpui::MouseMoveEvent, _, cx| {
                if v.watch.pointer.replace(event.position) == Some(event.position) {
                    return;
                }
                let hidden = Instant::now() >= v.watch.controls_until || v.cursor.is_hidden();
                v.watch.video_hovered = true;
                v.watch.show();
                v.cursor.set_hidden(None, false);
                if v.watch.screening.reveal_preparation() || hidden {
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

impl Playback {
    pub(super) fn controls_visible(&self, media_open: bool, w: &Window, cx: &App) -> bool {
        let paused = self.screening.preview_paused().unwrap_or(self.state.paused);
        let buffering = if self.screening.pre_show() {
            !self.screening.preview_playing()
        } else {
            self.state.buffering
        };
        media_open
            || paused
            || buffering
            || Instant::now() < self.controls_until
            || self.seek.read(cx).dragging()
            || self.volume.read(cx).dragging()
            || (HikUiState::snapshot(cx).focus_ring_visible && self.area.contains_focused(w, cx))
    }

    pub(super) fn video_pointer_over(&self, w: &Window, compact: bool) -> bool {
        let pos = w.mouse_position();
        let bounds = self.video_bounds.get();
        if compact && bounds.is_some_and(|b| pos.y < b.top() + px(44.)) {
            return false;
        }
        if self.video_hovered {
            return true;
        }
        bounds.is_some_and(|b| b.contains(&pos)) && crate::platform::cursor_over_window(w)
    }
    pub(super) fn active_engine(&self) -> Option<&Player> {
        self.screening.preview_engine().or(self.engine.as_ref())
    }
    pub(super) fn active_tracks(&self) -> &Arc<player::Tracks> {
        self.screening
            .preview_tracks()
            .unwrap_or(&self.state.tracks)
    }
    pub(super) fn active_tracks_mut(&mut self) -> &mut Arc<player::Tracks> {
        self.screening
            .preview_tracks_mut()
            .unwrap_or(&mut self.state.tracks)
    }
    pub(super) fn active_position_duration(&self) -> (f64, f64) {
        self.screening
            .preview_position()
            .map(|(p, d, _)| (p, d))
            .unwrap_or((self.state.position, self.state.duration))
    }
    fn can_seek(&self) -> bool {
        if let Some((_, d, seekable)) = self.screening.preview_position() {
            return seekable && d.is_finite() && d > 0.;
        }
        !self.screening.pre_show()
            && !self.screening.in_break()
            && self.state.seekable
            && self.state.duration.is_finite()
            && self.state.duration > 0.
    }
    fn can_seek_any(&self) -> bool {
        self.can_seek()
            || (!self.screening.pre_show()
                && !self.screening.in_break()
                && self.retry.active_target().is_some()
                && self.state.duration.is_finite()
                && self.state.duration > 0.)
    }
    pub(super) fn has_seek_in_flight(&self) -> bool {
        self.engine
            .as_ref()
            .is_some_and(|p| p.seek_seq() > self.state.seek_seq)
    }

    fn seek_to(&mut self, seconds: f64) {
        if self.can_seek()
            && seconds.is_finite()
            && let Some(player) = &self.engine
        {
            player.seek(seconds.clamp(0., self.state.duration));
            self.screening
                .arm_seek_seq_guard(player.seek_seq(), None, true);
            self.last_seek = Some(Instant::now());
            self.show();
        }
    }
    fn seek_to_drift(&mut self, seconds: f64) {
        if self.can_seek()
            && seconds.is_finite()
            && let Some(player) = &self.engine
        {
            player.seek(seconds.clamp(0., self.state.duration));
            self.screening
                .arm_seek_seq_guard(player.seek_seq(), Some(self.state.position), false);
        }
    }
    pub(super) fn effective_volume(&self, cx: &App) -> f64 {
        self.effective_volume_for(self.volume.read(cx).value())
    }
    fn effective_volume_for(&self, level: f64) -> f64 {
        if self.reel_muted {
            0.
        } else {
            self.screening.feature_gain() * level
        }
    }
    pub(super) fn apply_effective_volume(&mut self, cx: &App) {
        let level = self.volume.read(cx).value();
        let effective = self.effective_volume_for(level);
        if let Some(engine) = &self.engine {
            engine.volume(effective);
        }
        if self.reel_muted {
            self.screening.volume(0.);
        } else {
            self.screening.volume(level);
        }
    }
    pub(super) fn set_reel_muted(&mut self, muted: bool, cx: &App) {
        if self.reel_muted == muted {
            return;
        }
        self.reel_muted = muted;
        self.apply_effective_volume(cx);
    }
    fn set_volume(&mut self, level: f64) {
        if level > 0. {
            self.restored_volume = level;
        }
        let effective = self.effective_volume_for(level);
        if let Some(engine) = &self.engine {
            engine.volume(effective);
        }
        if !self.reel_muted {
            self.screening.volume(level);
        }
        self.show();
    }
    fn toggle_button(&self, id: &'static str, cx: &Context<Session>) -> HikButton {
        let paused = self.screening.preview_paused().unwrap_or(self.state.paused);
        transport::icon(
            id,
            if paused { "Play" } else { "Pause" },
            if paused {
                icon!("play-fill")
            } else {
                icon!("pause-fill")
            },
        )
        .on_click(cx.listener(|v, _, _, cx| v.toggle_movie(cx)))
    }
    fn chapter(&self, forward: bool) -> Option<f64> {
        if !self.can_seek_any() {
            return None;
        }
        let now = self.state.position;
        if forward {
            self.chapters
                .iter()
                .map(|c| c.0)
                .find(|pos| *pos > now + 0.25 && *pos < self.state.duration)
        } else {
            self.chapters
                .iter()
                .rev()
                .map(|c| c.0)
                .find(|pos| *pos < now - 2.)
                .or_else(|| (now > 0.25).then_some(0.))
        }
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use gpui::TestAppContext;

    fn sample_frame() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::new(8, 8)
        )]))
    }

    #[gpui::test]
    fn cursor_auto_hides_over_idle_playing_video_and_restores_on_interaction(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(Session::new);
        cx.update(|w, cx| {
            view.update(cx, |v, cx| {
                v.go(PageId::Player, cx);
                v.watch.image = Some(sample_frame());
                v.watch.state.paused = false;
                v.watch.state.buffering = false;
                v.watch.video_hovered = true;
                // Inactive window must never hide the cursor.
                v.watch.controls_until = Instant::now() - Duration::from_secs(1);
                v.sync_video_cursor(w, cx);
                assert!(!v.cursor.is_hidden());
            });
        });
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |v, cx| {
                // Controls still active: cursor remains visible.
                v.watch.controls_until = Instant::now() + Duration::from_secs(3);
                v.sync_video_cursor(w, cx);
                assert!(!v.cursor.is_hidden());

                // Controls expire while hovering playing video: cursor hides.
                v.watch.controls_until = Instant::now() - Duration::from_secs(1);
                v.sync_video_cursor(w, cx);
                assert!(v.cursor.is_hidden());

                // Paused video: cursor restores immediately.
                v.watch.state.paused = true;
                v.sync_video_cursor(w, cx);
                assert!(!v.cursor.is_hidden());

                // Resumed and idle again: cursor hides.
                v.watch.state.paused = false;
                v.sync_video_cursor(w, cx);
                assert!(v.cursor.is_hidden());

                // Pointer leaves video area: cursor restores.
                v.watch.video_hovered = false;
                v.sync_video_cursor(w, cx);
                assert!(!v.cursor.is_hidden());

                // Back over video: hides again.
                v.watch.video_hovered = true;
                v.sync_video_cursor(w, cx);
                assert!(v.cursor.is_hidden());
            });
        });
        // Window deactivation immediately restores the cursor.
        cx.deactivate_window();
        cx.update(|_, cx| {
            assert!(!view.read(cx).cursor.is_hidden());
        });
        // Re-activate, hide, then leave player page: cursor restores.
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |v, cx| {
                v.sync_video_cursor(w, cx);
                assert!(v.cursor.is_hidden());
                v.go(PageId::Library, cx);
                assert!(!v.cursor.is_hidden());
            });
        });
    }

    #[test]
    fn seek_hud_accumulates_rapid_taps_and_resets_on_direction_change_or_expiry() {
        let t0 = Instant::now();
        let mut slot = None;

        // Two rapid back presses accumulate to -20s and step target from 120 -> 110 -> 100.
        let target1 = SeekHud::accumulate(&mut slot, -10., 120., 600., t0);
        assert_eq!(target1, 110.);
        assert_eq!(slot.unwrap().label(), "-10s");

        let t1 = t0 + Duration::from_millis(250);
        let target2 = SeekHud::accumulate(&mut slot, -10., 120., 600., t1);
        assert_eq!(target2, 100.);
        assert_eq!(slot.unwrap().label(), "-20s");

        // Reversing direction resets displayed delta while advancing from accumulated target.
        let t2 = t1 + Duration::from_millis(200);
        let target3 = SeekHud::accumulate(&mut slot, 10., 120., 600., t2);
        assert_eq!(target3, 110.);
        assert_eq!(slot.unwrap().label(), "+10s");

        // After TTL expiry, accumulation starts fresh from current position.
        let t3 = t2 + SEEK_HUD_TTL + Duration::from_millis(50);
        assert!(slot.unwrap().opacity(t3, false).is_none());
        let target4 = SeekHud::accumulate(&mut slot, 10., 200., 600., t3);
        assert_eq!(target4, 210.);
        assert_eq!(slot.unwrap().label(), "+10s");

        // Play/pause pulse stays active during TTL and expires cleanly.
        let pulse = TogglePulse {
            paused: true,
            started: t0,
        };
        assert!(pulse.progress(t0 + Duration::from_millis(120)).is_some());
        assert!(
            pulse
                .progress(t0 + TOGGLE_PULSE_TTL + Duration::from_millis(1))
                .is_none()
        );
    }

    #[gpui::test]
    fn compact_playback_completion_clears_playback_and_preserves_browsing_page(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(Session::new);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(v.showing_player());
                assert!(v.page == PageId::Library);
                v.watch.image = Some(sample_frame());
                v.watch.identity = Some(("srv1".into(), "mov1".into()));
                v.watch.episodes.deadline = Some(Instant::now() + Duration::from_secs(10));
                assert!(v.watch.is_playing_account("srv1"));

                v.finish_ended_playback(w, cx);

                assert!(v.page == PageId::Library);
                assert!(v.watch.image.is_none());
                assert!(v.watch.identity.is_none());
                assert!(!v.watch.episodes.counting_down());
                assert!(!v.watch.is_playing_account("srv1"));
            });
        });
    }
}
