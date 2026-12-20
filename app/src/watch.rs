use super::*;
use crate::{
    timeline::{Changed, Timeline},
    transport::Transport,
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
mod shortcuts;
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
    screening: Screening,
    stats: stats::State,
    pub(super) engine: Option<Player>,
    stream: Option<jellyfin::Stream>,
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
    volume_hovered: bool,
    pub(super) area: FocusHandle,
    controls_until: Instant,
    pointer: Option<gpui::Point<gpui::Pixels>>,
    last_seek: Option<Instant>,
    pending_transcode_seek: Option<f64>,
    play: FocusHandle,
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
            screening: Default::default(),
            stats: Default::default(),
            stream: None,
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
            volume_hovered: false,
            area: cx.focus_handle(),
            seek,
            volume,
            controls_until: Instant::now(),
            pointer: None,
            last_seek: None,
            pending_transcode_seek: None,
            play: cx.focus_handle().tab_stop(true),
        }
    }
    pub fn aspect(&self) -> f64 {
        self.state.aspect
    }
    pub(crate) fn release_display(&mut self) {
        self.awake.set(false);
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
        self.engine.take();
        self.stream.take();
        let mut reports = self.reports.take()?;
        reports.send("stop", &self.state);
        Some(Finish(reports.worker))
    }
    fn show(&mut self) {
        self.controls_until = Instant::now() + Duration::from_secs(3);
    }
    fn tick(&mut self, w: &mut Window, cx: &mut Context<Session>) -> bool {
        let Some(engine) = self.engine.as_ref() else {
            return false;
        };
        let mut state = engine.poll();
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
            && let Some(pixels) =
                image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
        {
            self.active_aspect = frame.active_aspect;
            if self.glow != Glow::Off {
                self.light
                    .update(frame.width, frame.height, pixels.as_raw());
            }
            let image = Arc::new(RenderImage::new(smallvec::SmallVec::from_elem(
                image::Frame::new(pixels),
                1,
            )));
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
        if self.library.restart_from_beginning {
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
        let (server, mut movie, source) = info;
        if let Some(at) = self.watch.retry.override_resume(&server, &movie) {
            movie.resume = at;
        }
        let cinema = cinema && movie.resume <= 0. && !movie.series && !movie.is_episode();
        let title = movie.title.clone();
        let recovering = self.displayed_page() == PageId::Player && self.watch.retry.is_active();
        let resume = resume_start(
            movie.resume,
            recovering,
            self.preferences.snapshot().disable_resume_rewind,
        );
        let chapters = movie.chapters.clone();
        let duration = movie.duration;
        let metadata = retry::format_metadata(&server, &movie, &source, &stream);
        let from_series =
            self.displayed_page() == PageId::Series || (recovering && self.came_from_series());
        self.library.choice = None;
        self.library.quality_prompt = None;
        self.library.quality_override = None;
        self.library.allow_conversion_once = false;
        self.library.throughput.cancel_measuring();
        if self.sources_open() {
            self.restore_episode_selection();
            self.shell.overlays().dismiss(w, cx);
        }
        self.stop_playback(w, cx);
        self.watch
            .retry
            .capture(&server, &movie, &source, &stream, art.clone());
        self.watch.origin = match self.discovery.nav.read(cx).selected() {
            "player" if recovering => self.watch.origin,
            "discovery" => "discovery",
            "tickets" => "tickets",
            "requests" => "requests",
            _ => "library",
        };
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected("player", cx));
        self.go(PageId::Player, cx);
        self.watch.identity = Some((server.id.clone(), movie.id.clone()));
        let preview_server = server.clone();
        let preview_item = movie.id.clone();
        if movie.is_episode() {
            self.start_episode(&server, &movie, from_series, cx);
        } else {
            self.tickets
                .begin(&server, &movie, cinema, source.quality, art.clone());
        }
        let options = self.preferences.snapshot().cinema;
        if cinema
            && options.fullscreen
            && !self.shell.is_compact()
            && !crate::platform::fullscreen(w)
        {
            crate::platform::toggle_fullscreen(w);
        }
        self.prepare_screening(server, movie, art, options, cinema, cx);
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
        // Playback preparation may finish after the viewer chose Minimise.
        if hik_gpui::backend::system::resident(cx) && !self.preferences.snapshot().play_hidden {
            engine.pause();
            watch.hide_screening();
        }
        engine.volume(watch.volume.read(cx).value());
        if self.preferences.snapshot().volume_levelling {
            engine.level_audio();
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
        watch.stream = Some(stream);
        watch.title = title;
        watch.metadata = metadata;
        watch.chapters = chapters;
        watch.pointer = None;
        watch.volume_hovered = false;
        watch.state = Snapshot {
            buffering: true,
            position: resume,
            ..Default::default()
        };
        watch.last_seek = None;
        watch.seek.update(cx, |s, cx| {
            s.set_chapters(watch.chapters.clone(), cx);
            s.set_preview_source(preview_server, preview_item, cx);
            s.sync(0., 0., false, cx);
        });
        watch.show();
        w.focus(&watch.area, cx);
        self.monitor_player(w, cx);
    }

    pub(crate) fn enter_player_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.go(PageId::Player, cx);
        self.watch.show();
        w.focus(&self.watch.area, cx);
        if self.watch.engine.is_some() {
            self.monitor_player(w, cx);
        }
    }

    pub(crate) fn restore_player_origin(&mut self, cx: &mut Context<Self>) {
        let origin = self.watch.origin;
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected(origin, cx));
    }

    pub(crate) fn pause_for_browsing(&mut self) {
        self.watch.release_display();
        self.watch.retry.cancel_pending();
        self.cancel_countdown();
        let logging = self.preferences.snapshot().logging_enabled;
        let watch = &mut self.watch;
        let Some(engine) = &watch.engine else { return };
        engine.pause();
        watch.pause_stats_sampling(logging);
        watch.hide_screening();
        watch.state.paused = true;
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

    fn monitor_player(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.epoch;
        let timer = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let mut interval = 16;
            loop {
                timer.timer(Duration::from_millis(interval)).await;
                let result = cx.update(|w, cx| {
                    this.update(cx, |v, cx| {
                        if v.epoch != epoch {
                            return false;
                        }
                        if let Some(target_secs) = v.watch.pending_transcode_seek.take() {
                            let tier = v.media.quality_tier;
                            v.switch_quality_at(tier, None, target_secs, w, cx);
                        }
                        if v.sync_watch_stats() {
                            cx.notify();
                        }
                        let previous = v.media.open().then(|| v.watch.active_tracks().clone());
                        let playing = v.watch.tick(w, cx);
                        if let Some(previous) = previous
                            && !Arc::ptr_eq(&previous, v.watch.active_tracks())
                        {
                            v.sync_track_select(w, cx);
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
                            if v.watch.state.ended {
                                if !v.start_countdown(w, cx) {
                                    v.back_to_library(w, cx);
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
        self.watch.retry.clear();
        self.cancel_sleep_timer(cx);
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
        self.tickets.stop();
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
    }

    fn toggle_movie(&mut self, cx: &mut Context<Self>) {
        if self.watch.screening.in_break() {
            self.watch.resume_feature(cx);
            return;
        }
        if self.watch.screening.pre_show() {
            self.watch.screening.toggle_preview();
            return;
        }
        self.watch.show();
        if let Some(engine) = &self.watch.engine {
            engine.toggle();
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
        let (pos, _) = self.watch.active_position_duration();
        self.seek_player_or_trailer(pos + amount, cx);
        cx.notify();
    }

    fn centre_controls(&self, compact: bool, cx: &Context<Self>) -> gpui::Div {
        let enabled = self.watch.can_seek();
        let play = self
            .watch
            .toggle_button("play-pause", cx)
            .primary(compact)
            .track_focus(&self.watch.play);
        div()
            .flex()
            .items_center()
            .gap(px(if compact { 9. } else { 12. }))
            .child(
                Transport::new("back-ten", "Back 10 seconds", b"")
                    .skip("−10")
                    .disabled(!enabled)
                    .on_click(cx.listener(|v, _, _, cx| v.skip(-10., cx))),
            )
            .child(play)
            .child(
                Transport::new("ahead-thirty", "Forward 30 seconds", b"")
                    .skip("+30")
                    .disabled(!enabled)
                    .on_click(cx.listener(|v, _, _, cx| v.skip(30., cx))),
            )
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
        let speaker = Transport::new(
            "speaker",
            if muted { "Unmute" } else { "Mute" },
            if muted {
                icon!("speaker-slash")
            } else {
                icon!("speaker-high")
            },
        )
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
        let back = Transport::new("end", "Back to library", icon!("arrow-left"))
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
                        .child(stamp())
                        .child(div().flex_1())
                        .child(volume)
                        .child(self.media_buttons(cx)),
                );
        }
        let fullscreen = crate::platform::fullscreen(w);
        let expand = Transport::new(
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
                    Transport::new("previous-chapter", "Previous chapter", icon!("skip-back"))
                        .disabled(prev.is_none())
                        .on_click(cx.listener(|v, _, _, cx| v.jump_chapter(false, cx))),
                )
                .child(
                    Transport::new("next-chapter", "Next chapter", icon!("skip-forward"))
                        .disabled(next.is_none())
                        .on_click(cx.listener(|v, _, _, cx| v.jump_chapter(true, cx))),
                );
        }
        buttons = buttons
            .child(
                Transport::new(
                    "rewind",
                    "Back 10 seconds",
                    icon!("arrow-counter-clockwise"),
                )
                .disabled(!watch.can_seek())
                .on_click(cx.listener(|v, _, _, cx| v.skip(-10., cx))),
            )
            .child(
                Transport::new("forward", "Forward 30 seconds", icon!("arrow-clockwise"))
                    .disabled(!watch.can_seek())
                    .on_click(cx.listener(|v, _, _, cx| v.skip(30., cx))),
            )
            .child(volume)
            .when(!narrow, |row| row.child(stamp().ml(px(10.))))
            .child(div().flex_1().min_w_0())
            .child(self.media_buttons(cx))
            .when(!in_trailer, |row| {
                row.child(
                    Transport::new(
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
            self.watch.seek_to(target);
            cx.notify();
        }
    }

    pub(crate) fn compact_aspect_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = &HikUiState::snapshot(cx).theme;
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
        let hover = t.bg_hover;
        HikTooltip::new(label).attach(
            div()
                .id("aspect")
                .debug_selector(|| "aspect".into())
                .accessibility_id("aspect")
                .role(gpui::Role::Button)
                .aria_label(label)
                .aria_toggled(if self.locked {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .w(px(30.))
                .h(px(28.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .occlude()
                .when(self.locked, |el| el.bg(t.ctrl_bg_active))
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.locked = !v.locked;
                    v.watch.show();
                    cx.notify();
                }))
                .child(
                    gpui::svg()
                        .data(glyph)
                        .size(px(16.))
                        .text_color(if self.locked {
                            t.text_primary
                        } else {
                            t.text_secondary
                        }),
                ),
        )
    }

    pub(super) fn seek_player_or_trailer(&mut self, seconds: f64, _cx: &mut Context<Self>) {
        if self.watch.screening.seek_preview(seconds) {
            self.watch.last_seek = Some(Instant::now());
            self.watch.show();
            return;
        }
        if self.watch.can_seek() {
            self.watch.seek_to(seconds);
        } else if !self.watch.screening.pre_show()
            && !self.watch.screening.in_break()
            && seconds.is_finite()
            && self.watch.state.duration > 0.
            && self.watch.retry.active_target().is_some()
        {
            self.watch.pending_transcode_seek = Some(seconds.clamp(0., self.watch.state.duration));
            self.watch.last_seek = Some(Instant::now());
            self.watch.show();
        }
    }

    pub fn player_screen(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        if self.watch.retry.is_active() {
            return self.recovery_overlay(w, cx).into_any_element();
        }
        let compact = self.shell.is_compact();
        let watch = &self.watch;
        if let Some(next) = self.countdown_panel(cx) {
            return next.into_any_element();
        }
        if watch.engine.is_none() && watch.image.is_none() {
            let t = HikUiState::snapshot(cx).theme;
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
        let controls = self.media.open()
            || watch.state.paused
            || watch.state.buffering
            || Instant::now() < watch.controls_until
            || watch.seek.read(cx).dragging()
            || watch.volume.read(cx).dragging()
            || (HikUiState::snapshot(cx).focus_ring_visible && watch.area.contains_focused(w, cx));
        let fullscreen = crate::platform::fullscreen(w);
        let inset_player = !compact && !fullscreen;
        let layout = hik_gpui::layout::ShellLayout::for_theme(HikUiState::snapshot(cx).theme_id);
        let top_inset = if layout.glass && inset_player {
            layout.toolbar
        } else {
            0.
        };
        let mut video = div()
            .id("cinema-player")
            .debug_selector(|| "cinema-player".into())
            .on_scroll(cx.listener(Self::volume_scroll))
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
            .bg(black())
            .text_color(white())
            .when_some(watch.image.clone(), |el, image| {
                el.child(img(image).size_full().object_fit(ObjectFit::Contain))
                    .when(watch.glow != Glow::Off, |el| el.child(watch.letterbox()))
            })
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
            video = video.child(self.programme_overlay(w, cx));
        } else if watch.image.is_none() {
            video = video.child(self.preparation_overlay(w, cx));
        } else if controls {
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
                        .bg(black().opacity(if watch.state.paused { 0.22 } else { 0.05 })),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(if compact { 66. } else { 106. }))
                        .bg(gradient(180.)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(if compact { 7. } else { 15. }))
                        .left(px(inset))
                        .right(px(if compact { 158. } else { inset }))
                        .child(self.player_header(compact, cx)),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(if compact { 66. } else { 118. }))
                        .bg(gradient(0.)),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(if compact { 6. } else { 11. }))
                        .left(px(inset))
                        .right(px(inset))
                        .child(self.player_footer(compact, w, cx)),
                );
            let centre = if watch.image.is_none() || watch.state.buffering && !watch.state.paused {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(HikSpinner::new("buffer", "Buffering movie"))
                    .child("Buffering…")
            } else {
                self.centre_controls(compact, cx)
            };
            video = video.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(centre),
            );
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
        if let Some(notice) = self.screening_notice(w, cx) {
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
            .when(inset_player, |el| {
                el.child(watch.corner_mask(HikUiState::snapshot(cx).theme.bg_canvas))
            })
            .on_mouse_move(cx.listener(|v, event: &gpui::MouseMoveEvent, _, cx| {
                if v.watch.pointer.replace(event.position) == Some(event.position) {
                    return;
                }
                let hidden = Instant::now() >= v.watch.controls_until;
                v.watch.show();
                if v.watch.screening.reveal_preparation() || hidden {
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

impl Playback {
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
    fn seek_to(&mut self, seconds: f64) {
        if self.can_seek()
            && seconds.is_finite()
            && let Some(player) = &self.engine
        {
            player.seek(seconds.clamp(0., self.state.duration));
            self.last_seek = Some(Instant::now());
            self.show();
        }
    }
    fn set_volume(&mut self, level: f64) {
        self.screening.volume(level);
        if level > 0. {
            self.restored_volume = level;
        }
        if let Some(engine) = &self.engine {
            engine.volume(level);
        }
        self.show();
    }
    fn toggle_button(&self, id: &'static str, cx: &Context<Session>) -> Transport {
        let paused = self.screening.preview_paused().unwrap_or(self.state.paused);
        Transport::new(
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
        if !self.can_seek() {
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
