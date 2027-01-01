//! Standalone Time Machine trailer reel embedded inside Discovery.
//! Independent of the main movie session: never records progress, awards
//! tickets, starts a feature, or overwrites a paused movie.
use super::*;
use crate::trailers;
use gpui::{Div, KeyDownEvent, Role};
use std::sync::atomic::{AtomicBool, Ordering};

const ARROW_LEFT: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-left.svg");
const PAUSE_FILL: &[u8] = include_bytes!("../../../artwork/phosphor/pause-fill.svg");
const PLAY_FILL: &[u8] = include_bytes!("../../../artwork/phosphor/play-fill.svg");
const SPEAKER_HIGH: &[u8] = include_bytes!("../../../artwork/phosphor/speaker-high.svg");
const SPEAKER_SLASH: &[u8] = include_bytes!("../../../artwork/phosphor/speaker-slash.svg");
const VIDEO_CAMERA: &[u8] = include_bytes!("../../../artwork/phosphor/video-camera.svg");
const WATCHLIST_ADD: &[u8] = include_bytes!("../../../artwork/phosphor/plus.svg");
const WATCHLIST_SAVED: &[u8] = include_bytes!("../../../artwork/phosphor/check-circle.svg");

const END_CARD_SECS: f32 = 4.0;

const DEFAULT_REEL_COUNT: usize = 3;
const MAX_REEL_COUNT: usize = 8;
const MAX_ERROR_CHARS: usize = 240;
const POLL_ACTIVE: Duration = Duration::from_millis(16);
const POLL_HIDDEN: Duration = Duration::from_millis(120);
const POLL_END_CARD: Duration = Duration::from_millis(80);

#[derive(Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Loading,
    Playing,
    Empty,
    Error(String),
}

#[derive(Clone)]
struct ReelEndCard {
    title: String,
    tmdb: Option<u64>,
    year: Option<i32>,
    poster_path: Option<String>,
    poster: Option<Arc<RenderImage>>,
    /// Seconds shown while neither hovered nor hidden.
    elapsed: f32,
    last_tick: Instant,
    hovered: bool,
}

impl ReelEndCard {
    fn new(
        title: String,
        tmdb: Option<u64>,
        year: Option<i32>,
        poster_path: Option<String>,
        poster: Option<Arc<RenderImage>>,
    ) -> Self {
        Self {
            title,
            tmdb,
            year,
            poster_path,
            poster,
            elapsed: 0.,
            last_tick: Instant::now(),
            hovered: false,
        }
    }

    /// Counts the time since the last tick, unless the card is on hold.
    fn tick(&mut self, now: Instant, hidden: bool) {
        if !self.hovered && !hidden {
            self.elapsed += now.saturating_duration_since(self.last_tick).as_secs_f32();
        }
        self.last_tick = now;
    }
}

#[derive(Default)]
pub(crate) struct Reel {
    phase: Phase,
    generation: u64,
    cancel: Arc<AtomicBool>,
    year: u32,
    ids: Vec<u64>,
    movie_target: Option<(Option<u64>, String, Option<i32>)>,
    region: String,
    requested: usize,
    levelling: bool,
    queue: trailers::Queue,
    current_trailer: Option<trailers::Trailer>,
    trailer_poster: Option<Arc<RenderImage>>,
    poster_gen: u64,
    end_card: Option<ReelEndCard>,
    failed_trailer: Option<(trailers::Trailer, String)>,
    consecutive_failures: u32,
    total: usize,
    current_index: usize,
    title: String,
    engine: Option<Player>,
    frame: Option<Arc<RenderImage>>,
    position: f64,
    duration: f64,
    seekable: bool,
    speed: f64,
    last_seek: Option<Instant>,
    paused: bool,
    buffering: bool,
    has_frame: bool,
    started: Option<Instant>,
    fade: f32,
    applied_volume: f64,
    awake: awake::Awake,
    seek: Option<Entity<Timeline>>,
    seek_sub: Option<gpui::Subscription>,
    lookup_task: Option<gpui::Task<()>>,
    poll_task: Option<gpui::Task<()>>,
    volume_sub: Option<gpui::Subscription>,
    visibility_sub: Option<gpui::Subscription>,
    focus: Option<FocusHandle>,
    stage_hovered: bool,
    stage_bounds: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    pointer: Option<gpui::Point<gpui::Pixels>>,
    cursor_until: Option<Instant>,
    seek_hud: Option<SeekHud>,
    toggle_pulse: Option<TogglePulse>,
}

impl Drop for Reel {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.awake.set(false);
    }
}

impl Reel {
    pub(crate) fn active(&self) -> bool {
        self.phase != Phase::Idle
    }

    pub(crate) fn occupies_audio(&self) -> bool {
        matches!(self.phase, Phase::Loading | Phase::Playing)
    }

    pub(crate) fn clear(&mut self, cx: &mut gpui::App) {
        self.reset(None, cx);
    }

    pub(crate) fn can_hide_cursor(&self) -> bool {
        self.phase == Phase::Playing
            && self.frame.is_some()
            && !self.paused
            && !self.buffering
            && self.failed_trailer.is_none()
            && self.stage_hovered
            && self
                .cursor_until
                .is_some_and(|until| Instant::now() >= until)
    }

    fn is_single_movie(&self) -> bool {
        self.movie_target.is_some()
    }

    fn back_label(&self) -> &'static str {
        if self.is_single_movie() {
            "Back to details"
        } else {
            "Back to Discovery"
        }
    }

    fn clear_media(&mut self, window: Option<&mut Window>, cx: &mut gpui::App) {
        self.awake.set(false);
        self.engine = None;
        if let Some(frame) = self.frame.take() {
            cx.drop_image(frame, window);
        }
        self.position = 0.;
        self.duration = 0.;
        self.seekable = false;
        self.last_seek = None;
        self.paused = false;
        self.buffering = false;
        self.has_frame = false;
        self.started = None;
        self.fade = 0.;
        self.cursor_until = None;
        self.seek_hud = None;
        self.toggle_pulse = None;
    }

    fn clear_tasks(&mut self) {
        let _ = self.lookup_task.take();
        let _ = self.poll_task.take();
        let _ = self.seek_sub.take();
        let _ = self.volume_sub.take();
        let _ = self.visibility_sub.take();
    }

    fn clear_end_card(&mut self, window: Option<&mut Window>, cx: &mut gpui::App) {
        if let Some(mut card) = self.end_card.take()
            && let Some(image) = card.poster.take()
        {
            cx.drop_image(image, window);
        }
    }

    fn reset(&mut self, mut window: Option<&mut Window>, cx: &mut gpui::App) {
        self.cancel.store(true, Ordering::Release);
        self.generation = self.generation.wrapping_add(1);
        self.poster_gen = self.poster_gen.wrapping_add(1);
        self.clear_tasks();
        if let Some(image) = self.trailer_poster.take() {
            cx.drop_image(image, window.as_deref_mut());
        }
        self.clear_end_card(window.as_deref_mut(), cx);
        self.clear_media(window, cx);
        self.queue = Default::default();
        self.current_trailer = None;
        self.failed_trailer = None;
        self.consecutive_failures = 0;
        self.ids.clear();
        self.movie_target = None;
        self.year = 0;
        self.region.clear();
        self.requested = 0;
        self.levelling = false;
        self.total = 0;
        self.current_index = 0;
        self.title.clear();
        self.speed = 1.;
        self.applied_volume = 0.;
        self.stage_hovered = false;
        self.stage_bounds.set(None);
        self.pointer = None;
        self.cursor_until = None;
        self.seek_hud = None;
        self.toggle_pulse = None;
        self.phase = Phase::Idle;
    }

    fn enter_error(
        &mut self,
        message: String,
        mut window: Option<&mut Window>,
        cx: &mut gpui::App,
    ) {
        self.poster_gen = self.poster_gen.wrapping_add(1);
        self.clear_tasks();
        if let Some(image) = self.trailer_poster.take() {
            cx.drop_image(image, window.as_deref_mut());
        }
        self.clear_end_card(window.as_deref_mut(), cx);
        self.clear_media(window, cx);
        self.queue = Default::default();
        self.title.clear();
        self.phase = Phase::Error(message);
    }

    fn position_label(&self) -> String {
        match self.queue.total(self.total) {
            Some(total) => trailer_position_label(self.current_index, total),
            None => format!("Trailer {}", self.current_index),
        }
    }

    fn scaled_volume(&self, level: f64) -> f64 {
        let level = if level.is_finite() {
            level.clamp(0., 100.)
        } else {
            100.
        };
        if self.has_frame && !self.paused {
            f64::from(self.fade) * level
        } else {
            level
        }
    }

    fn set_volume(&mut self, level: f64) {
        let scaled = self.scaled_volume(level);
        self.applied_volume = scaled;
        if let Some(engine) = &self.engine {
            engine.volume(scaled);
        }
    }
}

fn effective_trailer_count(configured: usize) -> usize {
    if configured == 0 {
        DEFAULT_REEL_COUNT
    } else {
        configured.min(MAX_REEL_COUNT)
    }
}

fn should_pause_for_hidden(window_visible: bool, resident: bool, play_hidden: bool) -> bool {
    !play_hidden && (resident || !window_visible)
}

fn poll_interval(visible: bool, resident: bool) -> Duration {
    if visible && !resident {
        POLL_ACTIVE
    } else {
        POLL_HIDDEN
    }
}

fn year_context(year: u32) -> String {
    if year > 0 {
        format!("Time Machine · {year}")
    } else {
        "Time Machine".into()
    }
}

fn trailer_position_label(current: usize, total: usize) -> String {
    let total = total.max(1);
    let current = current.clamp(1, total);
    format!("Trailer {current} of {total}")
}

fn trailer_heading(title: &str, current: usize, total: usize) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        trailer_position_label(current, total)
    } else {
        trimmed.to_owned()
    }
}

fn loading_detail(requested: usize, region: &str) -> String {
    let base = if requested == 1 {
        "Finding 1 theatrical trailer".to_string()
    } else {
        format!("Finding up to {requested} theatrical trailers")
    };
    let region = region.trim();
    if region.is_empty() {
        format!("{base}…")
    } else {
        format!("{base} · {region}…")
    }
}

fn sanitize_error(raw: &str, fallback: String) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .take(MAX_ERROR_CHARS)
        .collect();
    if cleaned.is_empty() {
        return fallback;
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
    ] {
        if lower.contains(forbidden) {
            return fallback;
        }
    }
    if lower.contains("cannot play this copy") {
        return "Couldn’t play this trailer. Check your connection or try again.".into();
    }
    cleaned
}

impl Session {
    pub(super) fn sync_reel_mute(&mut self, cx: &App) {
        let should_mute = self.reel.occupies_audio() && self.watch_together_controls_playback();
        self.watch.set_reel_muted(should_mute, cx);
    }

    pub(crate) fn start_movie_trailer(
        &mut self,
        tmdb: Option<u64>,
        title: String,
        year: Option<i32>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reel.reset(Some(w), cx);
        let prefs = self.preferences.snapshot();
        let region = prefs.cinema.region;
        self.reel.movie_target = Some((tmdb, title.clone(), year));
        self.reel.region = region.clone();
        self.reel.requested = 1;
        self.reel.total = 1;
        self.reel.title = title.clone();
        self.reel.levelling = prefs.volume_levelling;
        let focus = self
            .reel
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        w.focus(&focus, cx);

        let client = self.catalog.current().map(|c| c.client.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.reel.cancel = cancel.clone();
        self.reel.phase = Phase::Loading;
        self.sync_reel_mute(cx);
        let sources = trailers::Sources {
            servers: self.library.servers(),
            diagnostics: self.tools.trailers.clone(),
        };
        self.reel.queue = trailers::Queue::start(cancel.clone(), move |emit| {
            trailers::movie_trailer(
                client.as_ref(),
                tmdb,
                &title,
                year,
                &region,
                &cancel,
                &sources,
                emit,
            )
        });
        self.wait_for_reel(w, cx);
        cx.notify();
    }

    pub(crate) fn start_year_reel(
        &mut self,
        year: u32,
        ids: Vec<u64>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reel.reset(Some(w), cx);
        let prefs = self.preferences.snapshot();
        let region = prefs.cinema.region;
        let count = effective_trailer_count(prefs.cinema.count);
        self.reel.year = year;
        self.reel.ids = ids.clone();
        self.reel.region = region.clone();
        self.reel.requested = count;
        self.reel.levelling = prefs.volume_levelling;
        let focus = self
            .reel
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        w.focus(&focus, cx);

        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            self.reel.phase = Phase::Error(
                "Connect a Seerr account in Settings to play a Time Machine trailer reel.".into(),
            );
            self.sync_reel_mute(cx);
            cx.notify();
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        self.reel.cancel = cancel.clone();
        self.reel.phase = Phase::Loading;
        self.sync_reel_mute(cx);
        let sources = trailers::Sources {
            servers: self.library.servers(),
            diagnostics: self.tools.trailers.clone(),
        };
        self.reel.queue = trailers::Queue::start(cancel.clone(), move |emit| {
            trailers::year_reel(&client, year, &ids, &region, count, &cancel, &sources, emit)
        });
        self.reel.total = count;
        self.wait_for_reel(w, cx);
        cx.notify();
    }

    fn wait_for_reel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.reel.phase = Phase::Loading;
        let generation = self.reel.generation;
        let mut queue = std::mem::take(&mut self.reel.queue);
        let job = cx.background_executor().spawn(async move {
            let next = queue.wait();
            (queue, next)
        });
        self.reel.lookup_task = Some(cx.spawn_in(w, async move |this, cx| {
            let (queue, next) = job.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.finish_reel_lookup(generation, queue, next, w, cx)
                });
            });
        }));
    }

    fn finish_reel_lookup(
        &mut self,
        generation: u64,
        queue: trailers::Queue,
        next: trailers::Next,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting
            || self.reel.generation != generation
            || self.reel.phase != Phase::Loading
            || self.reel.cancel.load(Ordering::Acquire)
        {
            return;
        }
        self.reel.lookup_task = None;
        self.reel.queue = queue;
        if self.apply_reel_item(next, w, cx) && !self.reel.paused {
            self.start_reel_poll(w, cx);
        }
        cx.notify();
    }

    fn ensure_reel_subscriptions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.reel.seek.is_none() {
            let seek = cx.new(|cx| Timeline::new("reel-timeline", "Trailer position", false, cx));
            self.reel.seek = Some(seek);
        }
        if self.reel.seek_sub.is_none()
            && let Some(seek) = self.reel.seek.clone()
        {
            self.reel.seek_sub = Some(cx.subscribe(&seek, |v, _, e: &Changed, cx| {
                v.seek_reel(e.0, cx);
            }));
        }
        if self.reel.volume_sub.is_none() {
            self.reel.volume_sub =
                Some(cx.subscribe(&self.watch.volume, |v, _, e: &Changed, _| {
                    v.reel.set_volume(e.0);
                }));
        }
        if self.reel.visibility_sub.is_none() {
            self.reel.visibility_sub = Some(cx.observe_window_visibility(w, |v, _, w, cx| {
                v.on_reel_visibility_changed(w, cx);
            }));
        }
    }

    fn seek_reel(&mut self, seconds: f64, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing
            || !self.reel.seekable
            || !seconds.is_finite()
            || self.reel.duration <= 0.
        {
            return;
        }
        let target = seconds.clamp(0., self.reel.duration);
        if let Some(engine) = &self.reel.engine {
            engine.seek(target);
            self.reel.position = target;
            self.reel.last_seek = Some(Instant::now());
            if let Some(seek) = self.reel.seek.clone() {
                let dur = self.reel.duration;
                seek.update(cx, |s, cx| s.sync(target, dur, true, cx));
            }
            cx.notify();
        }
    }

    fn skip_reel(&mut self, amount: f64, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing
            || !self.reel.seekable
            || !self.reel.duration.is_finite()
            || self.reel.duration <= 0.
        {
            return;
        }
        let target = SeekHud::accumulate(
            &mut self.reel.seek_hud,
            amount,
            self.reel.position,
            self.reel.duration,
            Instant::now(),
        );
        self.seek_reel(target, cx);
    }

    fn cycle_reel_speed(&mut self, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing {
            return;
        }
        const SPEEDS: &[f64] = &[1.0, 1.25, 1.5, 2.0, 0.75];
        let cur = if self.reel.speed > 0. {
            self.reel.speed
        } else {
            1.0
        };
        let next = SPEEDS
            .iter()
            .position(|&s| (s - cur).abs() < 0.05)
            .map(|i| SPEEDS[(i + 1) % SPEEDS.len()])
            .unwrap_or(1.0);
        self.reel.speed = next;
        if let Some(engine) = &self.reel.engine {
            engine.speed(next);
        }
        cx.notify();
    }

    fn start_reel_video(
        &mut self,
        video: trailers::Trailer,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_reel_subscriptions(w, cx);
        let volume = self.watch.volume.read(cx).value();
        let prefs = self.preferences.snapshot();
        let speed = if self.reel.speed > 0. {
            self.reel.speed
        } else {
            1.0
        };
        self.reel.speed = speed;
        if let Some(image) = self.reel.trailer_poster.take() {
            cx.drop_image(image, Some(w));
        }
        self.reel.poster_gen = self.reel.poster_gen.wrapping_add(1);
        let poster_gen = self.reel.poster_gen;
        let reel_gen = self.reel.generation;
        if let (Some(client), Some(path)) = (
            self.catalog.current().map(|c| c.client.clone()),
            video.poster.clone(),
        ) {
            let renderer = cx.svg_renderer();
            let worker = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let decoded = worker
                    .spawn(async move {
                        let bytes = client.art(&path, 342).ok()?;
                        artwork::Artwork::decode(bytes, renderer).map(|a| a.image)
                    })
                    .await;
                if let Some(image) = decoded {
                    let _ = this.update(cx, |v, cx| {
                        if v.reel.generation != reel_gen || v.reel.poster_gen != poster_gen {
                            cx.drop_image(image, None);
                            return;
                        }
                        if let Some(card) = &mut v.reel.end_card {
                            if let Some(old) = card.poster.replace(image) {
                                cx.drop_image(old, None);
                            }
                            cx.notify();
                        } else if v.reel.engine.is_some() {
                            if let Some(old) = v.reel.trailer_poster.replace(image) {
                                cx.drop_image(old, None);
                            }
                        } else {
                            cx.drop_image(image, None);
                        }
                    });
                }
            })
            .detach();
        }
        let engine = Player::trailer(video);
        let stage_size = self
            .reel
            .stage_bounds
            .get()
            .map(|b| b.size)
            .unwrap_or_else(|| w.viewport_size());
        if let Some((pw, ph)) = viewport_pixels(stage_size, w.scale_factor()) {
            engine.set_viewport(pw, ph);
        }
        engine.boxed_subtitles(true);
        if self.reel.levelling {
            engine.level_audio();
        }
        if (speed - 1.0).abs() > 0.01 {
            engine.speed(speed);
        }
        engine.volume(volume);
        self.reel.applied_volume = volume;
        if let Some(seek) = self.reel.seek.clone() {
            seek.update(cx, |s, cx| s.sync(0., 0., false, cx));
        }
        if should_pause_for_hidden(
            w.is_visible(),
            hik_gpui::backend::system::resident(cx),
            prefs.play_hidden,
        ) {
            engine.pause();
            self.reel.paused = true;
            let _ = self.reel.poll_task.take();
        }
        self.reel.engine = Some(engine);
        self.reel.cursor_until = Some(Instant::now() + Duration::from_secs(3));
    }

    fn advance_reel_inner(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        self.reel.poster_gen = self.reel.poster_gen.wrapping_add(1);
        if let Some(image) = self.reel.trailer_poster.take() {
            cx.drop_image(image, Some(w));
        }
        self.reel.clear_end_card(Some(w), cx);
        self.reel.clear_media(Some(w), cx);
        self.reel.failed_trailer = None;
        self.reel.current_trailer = None;
        let next = self.reel.queue.next();
        self.apply_reel_item(next, w, cx)
    }

    fn apply_reel_item(
        &mut self,
        next: trailers::Next,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match next {
            trailers::Next::Waiting => self.wait_for_reel(w, cx),
            trailers::Next::Done(Some(message)) => {
                let fallback = if let Some((_, title, _)) = &self.reel.movie_target {
                    format!("Couldn’t load a trailer for {title}.")
                } else {
                    format!("Couldn’t load trailers for {}.", self.reel.year)
                };
                self.reel
                    .enter_error(sanitize_error(&message, fallback), Some(w), cx);
                self.sync_reel_mute(cx);
            }
            trailers::Next::Done(None)
                if self.reel.current_index == 0 && self.reel.phase == Phase::Loading =>
            {
                self.reel.phase = Phase::Empty;
                self.sync_reel_mute(cx);
            }
            trailers::Next::Done(None) => self.stop_year_reel(w, cx),
            trailers::Next::Play(video, retry) => {
                if !retry {
                    self.reel.current_index += 1;
                }
                self.reel.title = video.title.clone();
                self.reel.current_trailer = Some(video.clone());
                self.reel.buffering = true;
                self.reel.phase = Phase::Playing;
                self.start_reel_video(video, w, cx);
                return true;
            }
        }
        false
    }

    fn retry_failed_reel_trailer(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((video, _)) = self.reel.failed_trailer.take() else {
            return;
        };
        self.reel
            .queue
            .retry(video, self.reel.cancel.clone(), self.tools.trailers.clone());
        self.skip_reel_trailer(w, cx);
    }

    fn start_reel_poll(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing
            || self.reel.paused
            || (self.reel.engine.is_none() && self.reel.end_card.is_none())
        {
            let _ = self.reel.poll_task.take();
            return;
        }
        let generation = self.reel.generation;
        let timer = cx.background_executor().clone();
        self.reel.poll_task = Some(cx.spawn_in(w, async move |this, cx| {
            let mut interval = POLL_ACTIVE;
            loop {
                timer.timer(interval).await;
                let next = cx
                    .update(|w, cx| {
                        this.update(cx, |v, cx| v.reel_tick(generation, w, cx))
                            .ok()
                            .flatten()
                    })
                    .ok()
                    .flatten();
                let Some(delay) = next else {
                    break;
                };
                interval = delay;
            }
        }));
    }

    fn reel_tick(
        &mut self,
        generation: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        if self.quitting
            || self.reel.generation != generation
            || self.reel.phase != Phase::Playing
            || self.reel.paused
        {
            self.reel.awake.set(false);
            return None;
        }
        let visible = w.is_visible();
        let resident = hik_gpui::backend::system::resident(cx);
        // A hidden card keeps polling with its time on hold, so it carries on
        // from the same point once the window is back.
        let hidden =
            should_pause_for_hidden(visible, resident, self.preferences.snapshot().play_hidden);
        if let Some(card) = &mut self.reel.end_card {
            card.tick(Instant::now(), hidden);
            if hidden {
                return Some(POLL_HIDDEN);
            }
            let dur = if HikUiState::snapshot(cx).reduced_motion {
                END_CARD_SECS + 0.5
            } else {
                END_CARD_SECS
            };
            if !card.hovered && card.elapsed >= dur {
                let keep = self.advance_reel_inner(w, cx) && !self.reel.paused;
                cx.notify();
                return keep.then_some(poll_interval(visible, resident));
            }
            cx.notify();
            return Some(POLL_END_CARD);
        }
        let engine = self.reel.engine.as_ref()?;
        let stage_size = self
            .reel
            .stage_bounds
            .get()
            .map(|b| b.size)
            .unwrap_or_else(|| w.viewport_size());
        if let Some((pw, ph)) = viewport_pixels(stage_size, w.scale_factor()) {
            engine.set_viewport(pw, ph);
        }
        let state = engine.poll();
        let delay = self.apply_reel_snapshot(state, visible, resident, w, cx);
        if let Some(hud) = self.reel.seek_hud {
            let elapsed = hud.updated.elapsed();
            if elapsed >= SEEK_HUD_TTL {
                self.reel.seek_hud = None;
                cx.notify();
            } else if !HikUiState::snapshot(cx).reduced_motion
                && SEEK_HUD_TTL.saturating_sub(elapsed).as_secs_f32() * 1000.
                    <= SEEK_HUD_FADE_MS + 32.
            {
                cx.notify();
            }
        }
        if let Some(pulse) = self.reel.toggle_pulse {
            if pulse.started.elapsed() >= TOGGLE_PULSE_TTL {
                self.reel.toggle_pulse = None;
                cx.notify();
            } else if !HikUiState::snapshot(cx).reduced_motion {
                cx.notify();
            }
        }
        self.sync_video_cursor(w, cx);
        delay
    }

    fn apply_reel_snapshot(
        &mut self,
        mut state: Snapshot,
        visible: bool,
        resident: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        if self.reel.phase != Phase::Playing || self.reel.paused {
            self.reel.awake.set(false);
            return None;
        }
        if should_pause_for_hidden(visible, resident, self.preferences.snapshot().play_hidden) {
            self.pause_reel(cx);
            return None;
        }
        if let Some(error) = state.error.take() {
            self.tools.trailers.record(trailers::Failure::Mpv);
            let msg = sanitize_error(
                &error,
                "Couldn’t play this trailer. Check your connection or try again.".into(),
            );
            if let Some(failed) = self.reel.current_trailer.take() {
                failed.invalidate();
                self.reel.consecutive_failures = self.reel.consecutive_failures.saturating_add(1);
                if !failed.can_retry() {
                    let keep = self.advance_reel_inner(w, cx) && !self.reel.paused;
                    cx.notify();
                    return keep.then_some(poll_interval(visible, resident));
                }
                let _ = self.reel.poll_task.take();
                self.reel.clear_media(Some(w), cx);
                self.reel.failed_trailer = Some((failed, msg));
                cx.notify();
                return None;
            }
            self.reel.enter_error(msg, Some(w), cx);
            self.sync_reel_mute(cx);
            cx.notify();
            return None;
        }
        if state.ended {
            let finished = self.reel.current_trailer.take();
            let finished_title = finished
                .as_ref()
                .map(|t| t.title.clone())
                .unwrap_or_else(|| self.reel.title.clone());
            let finished_tmdb = finished
                .as_ref()
                .and_then(|t| t.tmdb)
                .or_else(|| self.reel.movie_target.as_ref().and_then(|(id, _, _)| *id));
            let finished_year = finished
                .as_ref()
                .and_then(|t| t.year)
                .or_else(|| self.reel.movie_target.as_ref().and_then(|(_, _, y)| *y));
            let finished_poster_path = finished.as_ref().and_then(|t| t.poster.clone());
            if !finished_title.trim().is_empty() {
                self.reel.clear_media(Some(w), cx);
                let poster = self.reel.trailer_poster.take();
                self.reel.end_card = Some(ReelEndCard::new(
                    finished_title,
                    finished_tmdb,
                    finished_year,
                    finished_poster_path,
                    poster,
                ));
                cx.notify();
                return Some(POLL_END_CARD);
            }
            let keep = self.advance_reel_inner(w, cx) && !self.reel.paused;
            cx.notify();
            return keep.then_some(poll_interval(visible, resident));
        }

        let now = Instant::now();
        let volume = self.watch.volume.read(cx).value();
        let reduced_motion = HikUiState::snapshot(cx).reduced_motion;
        let mut redraw = state.buffering != self.reel.buffering
            || state.position.floor() != self.reel.position.floor()
            || state.duration.floor() != self.reel.duration.floor();

        if let Some(frame) = state.frame.take() {
            self.reel.has_frame = true;
            self.reel.consecutive_failures = 0;
            if visible && !resident {
                if let Ok(image_frame) = gpui::ImageFrame::from_bgra(
                    frame.width,
                    frame.height,
                    frame.pixels,
                    Duration::ZERO,
                ) {
                    let image = Arc::new(RenderImage::from_frames([image_frame]));
                    if let Some(old) = self.reel.frame.replace(image) {
                        cx.drop_image(old, Some(w));
                    }
                    redraw = true;
                }
            } else if let Some(engine) = &self.reel.engine {
                engine.recycle_frame(frame);
            }
        }

        if self.reel.has_frame {
            let start = self.reel.started.get_or_insert(now);
            let fade = if reduced_motion {
                1.
            } else {
                let fade_in = start.elapsed().as_secs_f32() / 0.35;
                let fade_out = if state.duration > 0. {
                    ((state.duration - state.position) / 0.35) as f32
                } else {
                    1.
                };
                fade_in.min(fade_out).clamp(0., 1.)
            };
            if (fade - self.reel.fade).abs() > 0.01 {
                self.reel.fade = fade;
                redraw = true;
            }
        }

        let target_vol = self.reel.scaled_volume(volume);
        if (target_vol - self.reel.applied_volume).abs() > 0.05 {
            self.reel.applied_volume = target_vol;
            if let Some(engine) = &self.reel.engine {
                engine.volume(target_vol);
            }
        }

        self.reel.buffering = state.buffering;
        self.reel.position = state.position;
        self.reel.duration = state.duration;
        self.reel.seekable = state.seekable;
        if let Some(seek) = self.reel.seek.clone()
            && self
                .reel
                .last_seek
                .is_none_or(|t| t.elapsed() > Duration::from_millis(400))
        {
            let seekable = state.seekable && state.duration > 0.;
            seek.update(cx, |s, cx| {
                s.sync(state.position, state.duration, seekable, cx)
            });
        }
        self.reel.awake.set(
            visible
                && !resident
                && self.reel.frame.is_some()
                && !self.reel.paused
                && !self.reel.buffering,
        );
        if redraw {
            cx.notify();
        }
        Some(poll_interval(visible, resident))
    }

    fn pause_reel(&mut self, cx: &mut Context<Self>) {
        // An end card has nothing to pause. Its own tick holds it while hidden.
        if self.reel.phase != Phase::Playing || self.reel.paused || self.reel.end_card.is_some() {
            return;
        }
        self.reel.paused = true;
        if self.reel.has_frame {
            self.reel.fade = 1.;
        }
        self.reel.awake.set(false);
        self.cursor.set_hidden(None, false);
        let _ = self.reel.poll_task.take();
        if let Some(engine) = &self.reel.engine {
            engine.pause();
        }
        cx.notify();
    }

    fn on_reel_visibility_changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing {
            return;
        }
        let visible = w.is_visible();
        let resident = hik_gpui::backend::system::resident(cx);
        let play_hidden = self.preferences.snapshot().play_hidden;
        if should_pause_for_hidden(visible, resident, play_hidden) {
            self.pause_reel(cx);
        } else if !visible || resident {
            self.reel.awake.set(false);
        } else if !self.reel.paused
            && self.reel.poll_task.is_none()
            && (self.reel.engine.is_some() || self.reel.end_card.is_some())
        {
            self.start_reel_poll(w, cx);
        }
    }

    fn toggle_reel_pause(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing {
            return;
        }
        if self.reel.end_card.is_some() {
            self.skip_reel_trailer(w, cx);
            return;
        }
        if !self.reel.paused {
            self.reel.toggle_pulse = Some(TogglePulse {
                paused: true,
                started: Instant::now(),
            });
            self.pause_reel(cx);
            return;
        }
        if should_pause_for_hidden(
            w.is_visible(),
            hik_gpui::backend::system::resident(cx),
            self.preferences.snapshot().play_hidden,
        ) {
            return;
        }
        self.reel.paused = false;
        self.reel.toggle_pulse = Some(TogglePulse {
            paused: false,
            started: Instant::now(),
        });
        self.reel.cursor_until = Some(Instant::now() + Duration::from_secs(3));
        let volume = self.watch.volume.read(cx).value();
        self.reel.set_volume(volume);
        if let Some(engine) = &self.reel.engine {
            engine.resume();
        }
        self.start_reel_poll(w, cx);
        cx.notify();
    }

    fn skip_reel_trailer(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.reel.phase != Phase::Playing {
            return;
        }
        let _ = self.reel.poll_task.take();
        if self.advance_reel_inner(w, cx) && !self.reel.paused {
            self.start_reel_poll(w, cx);
        }
        cx.notify();
    }

    pub(crate) fn stop_year_reel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.reel.active() {
            return;
        }
        self.cursor.set_hidden(None, false);
        self.reel.reset(Some(w), cx);
        self.sync_reel_mute(cx);
        if self.shell.overlays().top(cx).is_none() {
            w.focus(&self.shell.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn retry_year_reel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.reel.active() {
            return;
        }
        if let Some((tmdb, title, year)) = self.reel.movie_target.clone() {
            self.start_movie_trailer(tmdb, title, year, w, cx);
            return;
        }
        let year = self.reel.year;
        let ids = self.reel.ids.clone();
        self.start_year_reel(year, ids, w, cx);
    }

    fn toggle_reel_mute(&mut self, cx: &mut Context<Self>) {
        let level = if self.watch.volume.read(cx).value() > 0. {
            0.
        } else {
            self.watch.restored_volume
        };
        self.watch
            .volume
            .update(cx, |s, cx| s.sync(level, 100., true, cx));
        self.watch.set_volume(level);
        self.reel.set_volume(level);
        cx.notify();
    }

    fn reel_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if !self.reel.active()
            || event.is_held
            || self.shell.overlays().top(cx).is_some()
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.platform
            || event.keystroke.modifiers.alt
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                self.stop_year_reel(w, cx);
                cx.stop_propagation();
            }
            "space"
                if self.reel.phase == Phase::Playing
                    && !event.keystroke.modifiers.shift
                    && self.reel.focus.as_ref().is_some_and(|f| f.is_focused(w)) =>
            {
                self.toggle_reel_pause(w, cx);
                cx.stop_propagation();
            }
            // Enter still belongs to a focused button, such as Watchlist.
            "enter"
                if self.reel.phase == Phase::Playing
                    && self.reel.end_card.is_some()
                    && self.reel.focus.as_ref().is_some_and(|f| f.is_focused(w)) =>
            {
                self.skip_reel_trailer(w, cx);
                cx.stop_propagation();
            }
            "right" if self.reel.phase == Phase::Playing && self.reel.end_card.is_some() => {
                self.skip_reel_trailer(w, cx);
                cx.stop_propagation();
            }
            "m" if self.reel.phase == Phase::Playing && !event.keystroke.modifiers.shift => {
                self.toggle_reel_mute(cx);
                cx.stop_propagation();
            }
            "left" if self.reel.phase == Phase::Playing => {
                self.skip_reel(
                    if event.keystroke.modifiers.shift {
                        -30.
                    } else {
                        -10.
                    },
                    cx,
                );
                cx.stop_propagation();
            }
            "right" if self.reel.phase == Phase::Playing => {
                self.skip_reel(
                    if event.keystroke.modifiers.shift {
                        30.
                    } else {
                        10.
                    },
                    cx,
                );
                cx.stop_propagation();
            }
            "pageup" | "pagedown" => cx.stop_propagation(),
            _ => {}
        }
    }

    pub(crate) fn reel_panel(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> Div {
        if !self.reel.active() {
            return div().absolute().inset_0();
        }
        let compact = self.shell.is_compact();
        let narrow = compact || w.viewport_size().width.as_f32() < 560.;
        let year = self.reel.year;
        let context_label = if self.reel.is_single_movie() {
            "Movie trailer".to_owned()
        } else {
            year_context(year)
        };
        let region_label = if self.reel.phase == Phase::Playing {
            let title = trailer_heading(&self.reel.title, self.reel.current_index, self.reel.total);
            if self.reel.is_single_movie() {
                format!("{context_label} · {title}")
            } else {
                let count = self.reel.position_label();
                format!("{context_label} · {count} · {title}")
            }
        } else {
            context_label.clone()
        };

        let corner_radius = if !compact && !crate::platform::fullscreen(w) {
            artwork::canvas_inner_radius(t, compact)
        } else {
            0.
        };
        let body = match &self.reel.phase {
            Phase::Idle => unreachable!(),
            Phase::Playing => {
                self.reel_playing_body(compact, narrow, &context_label, corner_radius, w, cx)
            }
            Phase::Loading => self.reel_loading_body(t, narrow, &context_label, corner_radius, cx),
            Phase::Empty => self.reel_empty_body(t, narrow, &context_label, corner_radius, cx),
            Phase::Error(message) => {
                self.reel_error_body(t, narrow, &context_label, message, corner_radius, cx)
            }
        };

        let mut inner = div()
            .id("time-machine-reel")
            .debug_selector(|| "time-machine-reel".into())
            .accessibility_id("time-machine-reel")
            .role(Role::Region)
            .aria_label(region_label)
            .absolute()
            .inset_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::reel_key))
            .child(body);
        if let Some(focus) = &self.reel.focus {
            inner = inner.track_focus(focus);
        }
        div().absolute().inset_0().overflow_hidden().child(inner)
    }

    fn reel_loading_body(
        &self,
        t: &HikTheme,
        narrow: bool,
        context_label: &str,
        corner_radius: f32,
        cx: &Context<Self>,
    ) -> Div {
        let year = self.reel.year;
        let (heading, label, detail) = if let Some((_, title, _)) = &self.reel.movie_target {
            (
                format!("Finding trailer for {title}…"),
                format!("Finding trailer for {title}"),
                "Checking local, Apple TV and public trailer sources…".into(),
            )
        } else if year > 0 {
            (
                format!("Finding trailers from {year}…"),
                format!("Finding trailers from {year}"),
                loading_detail(self.reel.requested, &self.reel.region),
            )
        } else {
            (
                "Finding trailers…".into(),
                "Finding trailers".into(),
                loading_detail(self.reel.requested, &self.reel.region),
            )
        };
        let center = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .max_w(px(460.))
            .child(
                div()
                    .w(px(240.))
                    .max_w_full()
                    .child(HikProgressBar::new("reel-loading", label.clone()).indeterminate(true)),
            )
            .child(
                div()
                    .id("reel-loading-heading")
                    .role(Role::Status)
                    .aria_label(label)
                    .text_size(px(if narrow { 15. } else { 17. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text_primary)
                    .text_center()
                    .child(heading),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.text_secondary)
                    .text_center()
                    .child(detail),
            );
        self.reel_themed_frame(t, narrow, context_label, center, corner_radius, cx)
    }

    fn reel_empty_body(
        &self,
        t: &HikTheme,
        narrow: bool,
        context_label: &str,
        corner_radius: f32,
        cx: &Context<Self>,
    ) -> Div {
        let year = self.reel.year;
        let back_label = self.reel.back_label();
        let (title, description) = if let Some((_, movie_title, _)) = &self.reel.movie_target {
            (
                format!("No trailer found for {movie_title}"),
                "No playable trailer was available from local, Apple TV or public sources. \
                 Try again or return to movie details."
                    .into(),
            )
        } else if year > 0 {
            (
                format!("No trailers found for {year}"),
                format!(
                    "No matching theatrical trailers were available for {year}. \
                     Try again or choose another year."
                ),
            )
        } else {
            (
                "No trailers found".into(),
                "No matching theatrical trailers were available. \
                 Try again or return to Discovery."
                    .into(),
            )
        };
        let center = div().w_full().max_w(px(480.)).child(
            HikEmptyState::new("reel-empty", title)
                .description(description)
                .icon_svg(VIDEO_CAMERA)
                .action(
                    HikButton::new("reel-retry", "Try again")
                        .variant(ButtonVariant::PrimaryCta)
                        .small(narrow)
                        .on_click(cx.listener(|v, _, w, cx| v.retry_year_reel(w, cx))),
                )
                .action(
                    HikButton::new("reel-close", back_label)
                        .small(narrow)
                        .on_click(cx.listener(|v, _, w, cx| v.stop_year_reel(w, cx))),
                ),
        );
        self.reel_themed_frame(t, narrow, context_label, center, corner_radius, cx)
    }

    fn reel_error_body(
        &self,
        t: &HikTheme,
        narrow: bool,
        context_label: &str,
        message: &str,
        corner_radius: f32,
        cx: &Context<Self>,
    ) -> Div {
        let year = self.reel.year;
        let back_label = self.reel.back_label();
        let heading = if let Some((_, movie_title, _)) = &self.reel.movie_target {
            format!("Couldn’t play trailer for {movie_title}")
        } else if year > 0 {
            format!("Couldn’t play {year} trailer reel")
        } else {
            "Couldn’t play trailer reel".into()
        };
        let card_bg = if t.id.is_glass() {
            t.bg_panel
        } else {
            t.bg_card
        };
        let center = div()
            .w_full()
            .max_w(px(520.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(if narrow { 14. } else { 20. }))
            .rounded(px(12.))
            .bg(card_bg)
            .border_1()
            .border_color(t.border)
            .child(
                HikBanner::new("reel-error", heading)
                    .tone(BannerTone::Warn)
                    .description(message.to_owned()),
            )
            .child(
                Page::row()
                    .justify_end()
                    .child(
                        HikButton::new("reel-close", back_label)
                            .small(narrow)
                            .on_click(cx.listener(|v, _, w, cx| v.stop_year_reel(w, cx))),
                    )
                    .child(
                        HikButton::new("reel-retry", "Retry")
                            .variant(ButtonVariant::PrimaryCta)
                            .small(narrow)
                            .on_click(cx.listener(|v, _, w, cx| v.retry_year_reel(w, cx))),
                    ),
            );
        self.reel_themed_frame(t, narrow, context_label, center, corner_radius, cx)
    }

    fn reel_themed_frame(
        &self,
        t: &HikTheme,
        narrow: bool,
        context_label: &str,
        center: Div,
        corner_radius: f32,
        cx: &Context<Self>,
    ) -> Div {
        let pad_x = if narrow { 12. } else { 20. };
        let mut header = div()
            .flex_none()
            .w_full()
            .px(px(pad_x))
            .py(px(if narrow { 8. } else { 12. }))
            .border_b_1()
            .border_color(t.border_subtle)
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                HikButton::new("reel-back", "Back")
                    .aria_label(self.reel.back_label())
                    .small(narrow)
                    .on_click(cx.listener(|v, _, w, cx| v.stop_year_reel(w, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if narrow { 13. } else { 14. }))
                    .text_color(t.text_primary)
                    .child(context_label.to_owned()),
            );
        if self.reel.year > 0 {
            header = header.child(
                HikStatusPill::new("reel-year", self.reel.year.to_string())
                    .aria_label(format!("Selected year {}", self.reel.year)),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
            .bg(t.bg_canvas)
            .text_color(t.text_primary)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .p(px(pad_x))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(center),
            )
    }

    fn reel_play_cta(&self, compact: bool, cx: &Context<Self>) -> Transport {
        Transport::new("reel-center-play", "Play trailer", PLAY_FILL)
            .primary(compact)
            .on_click(cx.listener(|v, _, w, cx| v.toggle_reel_pause(w, cx)))
    }

    fn reel_playing_body(
        &self,
        compact: bool,
        narrow: bool,
        context_label: &str,
        corner_radius: f32,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let pad_x = if narrow { 10. } else { 16. };
        let paused = self.reel.paused;
        let back_label = self.reel.back_label();
        let single_movie = self.reel.is_single_movie();
        let title = trailer_heading(&self.reel.title, self.reel.current_index, self.reel.total);
        let subtitle = if single_movie {
            context_label.to_owned()
        } else {
            let count_label = self.reel.position_label();
            format!("{context_label}  ·  {count_label}")
        };

        let watchlist_entry = self.reel.current_trailer.as_ref().map(|tr| {
            crate::watchlist::WatchlistEntry::from_trailer(
                tr.title.clone(),
                tr.tmdb
                    .or_else(|| self.reel.movie_target.as_ref().and_then(|(id, _, _)| *id)),
            )
            .with_meta(
                tr.year
                    .or_else(|| self.reel.movie_target.as_ref().and_then(|(_, _, y)| *y)),
                tr.poster.clone(),
            )
        });
        let header = div()
            .flex_none()
            .w_full()
            .px(px(pad_x))
            .py(px(if narrow { 6. } else { 10. }))
            .border_b_1()
            .border_color(white().opacity(0.12))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                Transport::new("reel-playing-back", back_label, ARROW_LEFT)
                    .on_click(cx.listener(|v, _, w, cx| v.stop_year_reel(w, cx))),
            )
            .child(
                div()
                    .id("reel-now-playing")
                    .debug_selector(|| "reel-now-playing".into())
                    .role(Role::Status)
                    .aria_label(format!("{subtitle} · {title}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(white().opacity(0.76))
                            .child(subtitle),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(if narrow { 14. } else { 15. }))
                            .text_color(white())
                            .child(title.clone()),
                    ),
            )
            .when_some(watchlist_entry, |row, entry| {
                let saved = self.watchlist.contains_entry(&entry);
                row.child(
                    HikButton::new(
                        "reel-watchlist",
                        if saved { "In watchlist" } else { "Watchlist" },
                    )
                    .small(true)
                    .icon(if saved {
                        WATCHLIST_SAVED
                    } else {
                        WATCHLIST_ADD
                    })
                    .tooltip(HikTooltip::new(if saved {
                        "In watchlist"
                    } else {
                        "Add to watchlist"
                    }))
                    .when(saved, |b| b.variant(ButtonVariant::Active))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.toggle_watchlist_entry(entry.clone(), cx);
                    })),
                )
            });

        let stage_bounds = self.reel.stage_bounds.clone();
        let reel_viewport = self.reel.engine.as_ref().map(Player::viewport_handle);
        let mut stage = div()
            .id("reel-video")
            .debug_selector(|| "reel-video".into())
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        stage_bounds.set(Some(bounds));
                        if let Some((pw, ph)) = viewport_pixels(bounds.size, w.scale_factor())
                            && let Some(vp) = &reel_viewport
                        {
                            vp.set(pw, ph);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .on_hover(cx.listener(|v, over: &bool, _, _| {
                v.reel.stage_hovered = *over;
                if !*over {
                    v.cursor.set_hidden(None, false);
                }
            }))
            .on_mouse_move(cx.listener(|v, event: &gpui::MouseMoveEvent, _, _| {
                if v.reel.pointer.replace(event.position) == Some(event.position) {
                    return;
                }
                v.reel.stage_hovered = true;
                v.reel.cursor_until = Some(Instant::now() + Duration::from_secs(3));
                v.cursor.set_hidden(None, false);
            }))
            .when(self.reel.frame.is_some(), |stage| {
                stage.on_scroll(cx.listener(Self::volume_scroll))
            })
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .bg(black())
            .flex()
            .items_center()
            .justify_center();

        if let Some(ref card) = self.reel.end_card {
            let ui = HikUiState::snapshot(cx);
            let t = &ui.theme;
            let dur = if ui.reduced_motion {
                END_CARD_SECS + 0.5
            } else {
                END_CARD_SECS
            };
            let entry =
                crate::watchlist::WatchlistEntry::from_trailer(card.title.clone(), card.tmdb)
                    .with_meta(card.year, card.poster_path.clone());
            let saved = self.watchlist.contains_entry(&entry);
            let end_box = super::screening::render_trailer_end_card(
                super::screening::TrailerEndCardView {
                    id: "reel-end-card",
                    watchlist_id: "reel-end-card-watchlist",
                    next_id: "reel-end-card-next",
                    next_label: if single_movie { "Done" } else { "Next" },
                    title: card.title.clone(),
                    year: card.year,
                    poster: card.poster.clone(),
                    saved,
                    hovered: card.hovered,
                    remaining: 1. - (card.elapsed / dur),
                    golden: false,
                    compact,
                    single_movie,
                },
                t,
                cx.listener(|v, over: &bool, _, _| {
                    if let Some(c) = &mut v.reel.end_card {
                        c.hovered = *over;
                        c.last_tick = Instant::now();
                    }
                }),
                cx.listener(move |v, _, _, cx| {
                    v.toggle_watchlist_entry(entry.clone(), cx);
                }),
                cx.listener(|v, _, w, cx| {
                    v.reel.clear_end_card(Some(w), cx);
                    v.skip_reel_trailer(w, cx);
                }),
            );
            stage = stage.child(end_box);
        } else if let Some((ref failed, ref message)) = self.reel.failed_trailer {
            let t = &HikUiState::snapshot(cx).theme;
            let recommend_skip = self.reel.consecutive_failures >= 3;
            let mut card_body = div().flex().flex_col().gap(px(12.)).w_full();
            if recommend_skip {
                card_body = card_body.child(
                    HikBanner::new("reel-skip-rec", "Several trailers failed in a row")
                        .tone(BannerTone::Warn)
                        .description("You may want to return to Discovery or try another year."),
                );
            } else {
                card_body = card_body.child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.text_secondary)
                        .child(message.clone()),
                );
            }
            let mut actions = Page::row().justify_end();
            actions = actions.child(
                HikButton::new("reel-retry-trailer", "Retry trailer")
                    .small(narrow)
                    .when(!recommend_skip, |b| b.variant(ButtonVariant::PrimaryCta))
                    .on_click(cx.listener(|v, _, w, cx| v.retry_failed_reel_trailer(w, cx))),
            );
            if self
                .reel
                .queue
                .total(self.reel.total)
                .is_none_or(|total| self.reel.current_index < total)
            {
                actions = actions.child(
                    HikButton::new("reel-next-trailer", "Next trailer")
                        .small(narrow)
                        .on_click(cx.listener(|v, _, w, cx| v.skip_reel_trailer(w, cx))),
                );
            }
            actions = actions.child(
                HikButton::new("reel-close", back_label)
                    .small(narrow)
                    .when(recommend_skip, |b| b.variant(ButtonVariant::PrimaryCta))
                    .on_click(cx.listener(|v, _, w, cx| v.stop_year_reel(w, cx))),
            );
            card_body = card_body.child(actions);
            stage = stage.child(div().w_full().max_w(px(460.)).p(px(16.)).child(
                HikCard::new(format!("Trailer unavailable · {}", failed.title)).child(card_body),
            ));
        } else if let Some(frame) = &self.reel.frame {
            stage = stage
                .child(
                    img(frame.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .opacity(if paused { 1. } else { self.reel.fade }),
                )
                .child(
                    div()
                        .debug_selector(|| "reel-click-surface".into())
                        .absolute()
                        .inset_0()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|v, event: &gpui::MouseDownEvent, w, cx| {
                                if event.click_count == 0 || v.shell.overlays().top(cx).is_some() {
                                    return;
                                }
                                if let Some(focus) = &v.reel.focus {
                                    w.focus(focus, cx);
                                }
                                v.toggle_reel_pause(w, cx);
                                cx.stop_propagation();
                            }),
                        ),
                );
            if paused {
                stage = stage.child(div().absolute().inset_0().bg(black().opacity(0.28)));
            } else if self.reel.buffering {
                stage = stage.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .rounded_full()
                                .bg(black().opacity(0.72))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(12.5))
                                .text_color(white())
                                .child(
                                    HikSpinner::new("reel-buffering", "Buffering trailer")
                                        .accent(true),
                                )
                                .child("Buffering…"),
                        ),
                );
            }
        } else if paused {
            stage = stage.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(self.reel_play_cta(compact, cx))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(white().opacity(0.8))
                            .child(format!("Paused · {title}")),
                    ),
            );
        } else {
            stage = stage.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .px(px(16.))
                    .text_size(px(13.5))
                    .text_color(white().opacity(0.86))
                    .child(HikSpinner::new("reel-buffering", "Loading trailer").accent(true))
                    .child(div().truncate().child(format!("Loading {title}…"))),
            );
        }

        if let Some(hud) = self
            .reel
            .seek_hud
            .and_then(|hud| seek_hud_pill(hud, compact, HikUiState::snapshot(cx).reduced_motion))
        {
            stage = stage.child(hud);
        }
        let reduced = HikUiState::snapshot(cx).reduced_motion;
        if let Some(pulse) = self
            .reel
            .toggle_pulse
            .and_then(|p| toggle_pulse_overlay(p, compact, reduced))
        {
            stage = stage.child(pulse);
            if !reduced && w.is_visible() && !hik_gpui::backend::system::resident(cx) {
                w.request_animation_frame();
            }
        }

        let volume = &self.watch.volume;
        let muted = volume.read(cx).value() == 0.;
        let can_seek =
            self.reel.seekable && self.reel.duration.is_finite() && self.reel.duration > 0.;
        let speed = if self.reel.speed > 0. {
            self.reel.speed
        } else {
            1.0
        };
        let speed_label: &'static str = if (speed - 0.75).abs() < 0.05 {
            "0.75×"
        } else if (speed - 1.25).abs() < 0.05 {
            "1.25×"
        } else if (speed - 1.5).abs() < 0.05 {
            "1.5×"
        } else if (speed - 2.0).abs() < 0.05 {
            "2×"
        } else {
            "1×"
        };
        let (toggle_label, toggle_icon) = if self.reel.end_card.is_some() {
            (if single_movie { "Done" } else { "Play next" }, PLAY_FILL)
        } else if paused {
            ("Play", PLAY_FILL)
        } else {
            ("Pause", PAUSE_FILL)
        };
        let mut button_row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(if narrow { 6. } else { 8. }))
            .child(
                Transport::new("reel-play-pause", toggle_label, toggle_icon)
                    .on_click(cx.listener(|v, _, w, cx| v.toggle_reel_pause(w, cx))),
            )
            .when(!narrow, |row| {
                row.child(
                    Transport::new("reel-back-ten", "Back 10 seconds", b"")
                        .skip("−10")
                        .disabled(!can_seek)
                        .on_click(cx.listener(|v, _, _, cx| v.skip_reel(-10., cx))),
                )
                .child(
                    Transport::new("reel-ahead-thirty", "Forward 30 seconds", b"")
                        .skip("+30")
                        .disabled(!can_seek)
                        .on_click(cx.listener(|v, _, _, cx| v.skip_reel(30., cx))),
                )
            })
            .when(!single_movie, |row| {
                row.child(
                    Transport::new("reel-skip", "Skip trailer", b"")
                        .skip(if narrow { "Skip" } else { "Skip trailer" })
                        .on_click(cx.listener(|v, _, w, cx| v.skip_reel_trailer(w, cx))),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(if narrow { 6. } else { 8. }))
                    .on_scroll(cx.listener(Self::volume_scroll))
                    .child(
                        Transport::new(
                            "reel-mute",
                            if muted { "Unmute" } else { "Mute" },
                            if muted { SPEAKER_SLASH } else { SPEAKER_HIGH },
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.toggle_reel_mute(cx))),
                    )
                    .child(
                        div()
                            .w(px(if narrow { 72. } else { 92. }))
                            .child(volume.clone()),
                    ),
            );

        if self.reel.duration.is_finite() && self.reel.duration > 0. {
            button_row = button_row.child(
                div()
                    .ml(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white().opacity(0.8))
                    .child(format!(
                        "{} / {}",
                        time(self.reel.position),
                        time(self.reel.duration)
                    )),
            );
        }

        button_row = button_row
            .child(div().flex_1().min_w_0())
            .child(
                Transport::new("reel-speed", "Playback speed", b"")
                    .skip(speed_label)
                    .on_click(cx.listener(|v, _, _, cx| v.cycle_reel_speed(cx))),
            )
            .child(
                Transport::new("reel-stop", "Stop trailer reel", b"")
                    .skip("Stop")
                    .on_click(cx.listener(|v, _, w, cx| v.stop_year_reel(w, cx))),
            );

        let mut footer = div()
            .flex_none()
            .w_full()
            .px(px(pad_x))
            .py(px(if narrow { 6. } else { 8. }))
            .border_t_1()
            .border_color(white().opacity(0.12))
            .flex()
            .flex_col()
            .gap(px(4.));
        if let Some(seek) = &self.reel.seek {
            footer = footer.child(seek.clone());
        }
        footer = footer.child(button_row);

        div()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
            .bg(black())
            .text_color(white())
            .child(header)
            .child(stage)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn sample_trailer(title: &str) -> trailers::Trailer {
        trailers::Trailer::fixture(title)
    }

    fn sample_render_image() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::new(8, 8)
        )]))
    }

    #[test]
    fn trailer_count_hidden_policy_and_labels_behave_as_expected() {
        assert_eq!(effective_trailer_count(0), 3);
        assert_eq!(effective_trailer_count(1), 1);
        assert_eq!(effective_trailer_count(5), 5);
        assert_eq!(effective_trailer_count(12), 8);

        assert!(!should_pause_for_hidden(true, false, false));
        assert!(should_pause_for_hidden(false, false, false));
        assert!(should_pause_for_hidden(true, true, false));
        assert!(!should_pause_for_hidden(false, true, true));

        assert_eq!(year_context(1994), "Time Machine · 1994");
        assert_eq!(year_context(0), "Time Machine");
        assert_eq!(trailer_position_label(2, 3), "Trailer 2 of 3");
        assert_eq!(trailer_heading("Pulp Fiction", 1, 3), "Pulp Fiction");
        assert_eq!(trailer_heading("   ", 2, 3), "Trailer 2 of 3");
        assert_eq!(
            loading_detail(3, "AU"),
            "Finding up to 3 theatrical trailers · AU…"
        );
        assert_eq!(loading_detail(1, ""), "Finding 1 theatrical trailer…");
        assert_eq!(
            sanitize_error(
                "Cannot play this copy. Check your connection.",
                "Err".into()
            ),
            "Couldn’t play this trailer. Check your connection or try again."
        );
        assert_eq!(
            sanitize_error("https://secret.local/stream?token=abc", "Fallback".into()),
            "Fallback"
        );
    }

    #[gpui::test]
    fn missing_catalog_shows_error_and_preserves_paused_movie_and_page(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Discovery;
                v.watch.title = "Dune".into();
                v.watch.state.paused = true;
                v.watch.state.position = 1234.;
                v.watch.image = Some(sample_render_image());

                assert!(!v.reel.active());
                v.start_year_reel(1999, vec![603, 550], w, cx);
                assert!(v.reel.active());
                assert_eq!(v.reel.year, 1999);
                assert_eq!(v.reel.ids, vec![603, 550]);
                assert!(matches!(v.reel.phase, Phase::Error(_)));
                assert!(v.reel.lookup_task.is_none() && v.reel.poll_task.is_none());
                assert!(v.page == PageId::Discovery);

                v.reel.clear(cx);
                assert!(!v.reel.active());
                assert!(v.reel.frame.is_none() && v.reel.engine.is_none());
                assert!(v.page == PageId::Discovery);
                assert_eq!(v.watch.title, "Dune");
                assert!(v.watch.state.paused && v.watch.state.position == 1234.);
                assert!(v.watch.image.is_some());
            });
        });
    }

    #[gpui::test]
    fn clear_cancels_work_and_rejects_late_lookup_results(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.reel.year = 1994;
                v.reel.phase = Phase::Loading;
                let stale_gen = v.reel.generation;
                let cancel = v.reel.cancel.clone();

                v.reel.clear(cx);
                assert!(cancel.load(Ordering::Acquire));
                assert!(!v.reel.active());

                v.finish_reel_lookup(
                    stale_gen,
                    Default::default(),
                    trailers::Next::Play(sample_trailer("Pulp Fiction"), false),
                    w,
                    cx,
                );
                assert!(!v.reel.active());
                assert!(v.reel.engine.is_none());

                v.reel.year = 1982;
                v.reel.cancel = Arc::new(AtomicBool::new(false));
                v.reel.phase = Phase::Loading;
                let current_gen = v.reel.generation;
                v.finish_reel_lookup(
                    current_gen,
                    Default::default(),
                    trailers::Next::Done(None),
                    w,
                    cx,
                );
                assert!(v.reel.active() && v.reel.phase == Phase::Empty);
                assert!(v.reel.poll_task.is_none());

                v.reel.phase = Phase::Loading;
                v.finish_reel_lookup(
                    current_gen,
                    Default::default(),
                    trailers::Next::Done(Some("No regional trailers.".into())),
                    w,
                    cx,
                );
                assert_eq!(v.reel.phase, Phase::Error("No regional trailers.".into()));
                assert!(v.reel.poll_task.is_none());
            });
        });
    }

    #[gpui::test]
    fn playback_lifecycle_pause_hidden_skip_volume_and_end_clear(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Discovery;
                v.watch.title = "Arrival".into();
                v.watch.state.paused = true;
                v.watch.state.position = 420.;
                v.watch.image = Some(sample_render_image());

                v.reel.year = 1994;
                v.reel.phase = Phase::Playing;
                v.reel.total = 2;
                v.reel.current_index = 1;
                v.reel.title = "Pulp Fiction".into();
                v.reel.buffering = true;

                let frame = player::Frame {
                    active_aspect: 16. / 9.,
                    width: 4,
                    height: 4,
                    pixels: vec![255; 4 * 4 * 4],
                };
                let next = v.apply_reel_snapshot(
                    Snapshot {
                        frame: Some(frame),
                        position: 10.,
                        duration: 120.,
                        buffering: false,
                        ..Default::default()
                    },
                    true,
                    false,
                    w,
                    cx,
                );
                assert_eq!(next, Some(POLL_ACTIVE));
                assert!(v.reel.frame.is_some() && v.reel.has_frame && v.reel.awake.is_active());

                v.watch
                    .volume
                    .update(cx, |s, cx| s.sync(60., 100., true, cx));
                v.watch.set_volume(60.);
                v.toggle_reel_mute(cx);
                assert_eq!(v.watch.volume.read(cx).value(), 0.);
                assert_eq!(v.reel.applied_volume, 0.);
                v.toggle_reel_mute(cx);
                assert_eq!(v.watch.volume.read(cx).value(), 60.);
                assert_eq!(v.reel.applied_volume, 60.);

                v.toggle_reel_pause(w, cx);
                assert!(v.reel.paused && v.reel.poll_task.is_none() && !v.reel.awake.is_active());
                assert_eq!(
                    v.apply_reel_snapshot(Snapshot::default(), true, false, w, cx),
                    None
                );
                v.toggle_reel_pause(w, cx);
                assert!(!v.reel.paused);

                assert_eq!(
                    v.apply_reel_snapshot(Snapshot::default(), false, false, w, cx),
                    None
                );
                assert!(v.reel.paused && !v.reel.awake.is_active());
                v.edit_preferences(|p| p.play_hidden = true, cx);
                v.reel.paused = false;
                assert_eq!(
                    v.apply_reel_snapshot(Snapshot::default(), false, true, w, cx),
                    Some(POLL_HIDDEN)
                );
                assert!(!v.reel.paused && !v.reel.awake.is_active());

                assert_eq!(
                    v.apply_reel_snapshot(
                        Snapshot {
                            ended: true,
                            ..Default::default()
                        },
                        true,
                        false,
                        w,
                        cx,
                    ),
                    Some(Duration::from_millis(80))
                );
                assert!(v.reel.end_card.is_some());
                v.skip_reel_trailer(w, cx);
                assert!(!v.reel.active() && v.reel.frame.is_none() && v.reel.poll_task.is_none());
                assert!(v.page == PageId::Discovery);
                assert_eq!(v.watch.title, "Arrival");
                assert!(v.watch.state.paused && v.watch.state.position == 420.);
                assert!(v.watch.image.is_some());

                v.reel.year = 1994;
                v.reel.phase = Phase::Playing;
                v.reel.title = "Pulp Fiction".into();
                assert_eq!(
                    v.apply_reel_snapshot(
                        Snapshot {
                            error: Some("Cannot play this copy. Check your connection.".into()),
                            ..Default::default()
                        },
                        true,
                        false,
                        w,
                        cx,
                    ),
                    None
                );
                assert!(matches!(
                    v.reel.phase,
                    Phase::Error(ref msg) if msg.contains("trailer") && !msg.contains("this copy")
                ));
                assert!(v.reel.poll_task.is_none());

                v.reel.queue = trailers::Queue::fixture([
                    Ok(sample_trailer("One")),
                    Ok(sample_trailer("Two")),
                ]);
                v.reel.total = 2;
                v.reel.current_index = 0;
                assert!(v.advance_reel_inner(w, cx));
                assert_eq!(v.reel.title, "One");
                assert_eq!(v.reel.current_index, 1);
                assert!(v.advance_reel_inner(w, cx));
                assert_eq!(v.reel.title, "Two");
                assert_eq!(v.reel.current_index, 2);
                v.skip_reel_trailer(w, cx);
                assert!(!v.reel.active() && v.page == PageId::Discovery);
            });
        });
    }

    /// A two-trailer reel resting on the first trailer's end card.
    fn show_end_card(v: &mut Session, w: &mut Window, cx: &mut Context<Session>) {
        v.reel.reset(Some(w), cx);
        v.reel.year = 1994;
        v.reel.phase = Phase::Playing;
        v.reel.total = 2;
        v.reel.current_index = 1;
        v.reel.queue = trailers::Queue::fixture([Ok(sample_trailer("Two"))]);
        v.reel.end_card = Some(ReelEndCard::new("One".into(), None, Some(1994), None, None));
        let focus = v
            .reel
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        w.focus(&focus, cx);
    }

    fn rewind_end_card(v: &mut Session, by: Duration) {
        v.reel.end_card.as_mut().unwrap().last_tick -= by;
    }

    #[gpui::test]
    fn reset_and_errors_clear_the_end_card(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                show_end_card(v, w, cx);
                v.reel.reset(Some(w), cx);
                assert!(v.reel.end_card.is_none());

                // The next trailer plays instead of being skipped by a stale card.
                v.reel.phase = Phase::Loading;
                v.reel.movie_target = Some((None, "Next".into(), None));
                assert!(v.apply_reel_item(
                    trailers::Next::Play(sample_trailer("Next"), false),
                    w,
                    cx
                ));
                let generation = v.reel.generation;
                v.reel_tick(generation, w, cx);
                assert!(v.reel.active() && v.reel.end_card.is_none());
                assert_eq!(v.reel.title, "Next");

                show_end_card(v, w, cx);
                v.reel.enter_error("Offline".into(), Some(w), cx);
                assert!(v.reel.end_card.is_none());
            });
        });
    }

    #[gpui::test]
    fn hovering_the_end_card_holds_its_timer(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                show_end_card(v, w, cx);
                let generation = v.reel.generation;
                v.reel.end_card.as_mut().unwrap().hovered = true;
                rewind_end_card(v, Duration::from_secs(10));
                assert_eq!(v.reel_tick(generation, w, cx), Some(POLL_END_CARD));
                assert_eq!(v.reel.end_card.as_ref().unwrap().elapsed, 0.);

                v.reel.end_card.as_mut().unwrap().hovered = false;
                assert_eq!(v.reel_tick(generation, w, cx), Some(POLL_END_CARD));
                assert!(v.reel.end_card.as_ref().unwrap().elapsed < 1.);

                rewind_end_card(v, Duration::from_secs(10));
                assert_eq!(v.reel_tick(generation, w, cx), Some(POLL_ACTIVE));
                assert!(v.reel.end_card.is_none());
                assert_eq!(v.reel.title, "Two");
            });
        });
    }

    #[gpui::test]
    fn play_keys_advance_past_the_end_card(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                show_end_card(v, w, cx);
                v.start_reel_poll(w, cx);
                assert!(v.reel.poll_task.is_some());
                v.toggle_reel_pause(w, cx);
                assert!(v.reel.end_card.is_none() && !v.reel.paused);
                assert_eq!(v.reel.title, "Two");
                assert!(v.reel.engine.is_some() && v.reel.poll_task.is_some());

                for key in ["space", "right", "enter"] {
                    show_end_card(v, w, cx);
                    let event = KeyDownEvent {
                        keystroke: gpui::Keystroke::parse(key).unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    v.reel_key(&event, w, cx);
                    assert!(v.reel.end_card.is_none() && !v.reel.paused, "{key}");
                    assert_eq!(v.reel.title, "Two", "{key}");
                    assert!(v.reel.poll_task.is_some(), "{key}");
                }

                // The last card closes the reel.
                show_end_card(v, w, cx);
                v.reel.queue = Default::default();
                v.toggle_reel_pause(w, cx);
                assert!(!v.reel.active());
            });
        });
    }

    #[gpui::test]
    fn hiding_the_window_holds_the_end_card_until_it_returns(cx: &mut TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                show_end_card(v, w, cx);
                v.ensure_reel_subscriptions(w, cx);
                v.start_reel_poll(w, cx);
            });
        });
        cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        cx.run_until_parked();
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(!w.is_visible());
                assert!(!v.reel.paused && v.reel.poll_task.is_some());
                rewind_end_card(v, Duration::from_secs(10));
                let generation = v.reel.generation;
                assert_eq!(v.reel_tick(generation, w, cx), Some(POLL_HIDDEN));
                assert!(v.reel.end_card.as_ref().unwrap().elapsed < 1.);
            });
        });
        cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
        cx.run_until_parked();
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.reel.end_card.is_some() && v.reel.poll_task.is_some());
                rewind_end_card(v, Duration::from_secs(10));
                let generation = v.reel.generation;
                assert_eq!(v.reel_tick(generation, w, cx), Some(POLL_ACTIVE));
                assert_eq!(v.reel.title, "Two");
            });
        });
    }

    #[cfg(debug_assertions)]
    struct ReelHarness {
        session: Entity<Session>,
    }

    #[cfg(debug_assertions)]
    impl gpui::Render for ReelHarness {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = HikUiState::snapshot(cx).theme;
            let panel = self.session.update(cx, |v, cx| v.reel_panel(&t, w, cx));
            div().relative().size_full().flex().flex_col().child(panel)
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn panel_renders_accessible_controls_and_error_retry_states(cx: &mut TestAppContext) {
        cx.update(|cx| {
            hik_gpui::init(
                cx,
                hik_gpui::HikConfig {
                    reduced_motion: true,
                    ..Default::default()
                },
            )
        });
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture = slot.clone();
        let (_host, vcx) = cx.add_window_view(move |w, cx| {
            let s = cx.new(|cx| Session::new(w, cx));
            cx.observe(&s, |_, _, cx| cx.notify()).detach();
            *capture.borrow_mut() = Some(s.clone());
            ReelHarness { session: s }
        });
        vcx.simulate_accessibility_activation();
        vcx.simulate_resize(gpui::size(px(960.), px(540.)));
        let draw = |vcx: &mut gpui::VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
        let session = slot.borrow().clone().unwrap();

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.reel.year = 1994;
                v.reel.phase = Phase::Playing;
                v.reel.total = 3;
                v.reel.current_index = 1;
                v.reel.title = "Pulp Fiction".into();
                v.reel.frame = Some(sample_render_image());
                v.reel.has_frame = true;
                v.reel.fade = 1.;
                cx.notify();
            });
        });
        draw(vcx);
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            for expected in [
                "Time Machine · 1994",
                "Trailer 1 of 3",
                "Pulp Fiction",
                "Pause",
                "Skip trailer",
                "Back to Discovery",
                "Stop trailer reel",
                "Mute",
                "Volume",
            ] {
                assert!(tree.contains(expected), "missing {expected}");
            }
        });

        let position = vcx.debug_bounds("reel-video").unwrap().center();
        vcx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Lines(gpui::point(0., -1.)),
            ..Default::default()
        });
        assert_eq!(
            session.read_with(vcx, |v, app| v.watch.volume.read(app).value()),
            95.
        );
        let pause = vcx.debug_bounds("reel-play-pause").unwrap().center();
        vcx.simulate_click(pause, Default::default());
        draw(vcx);
        assert!(session.read_with(vcx, |v, _| v.reel.paused));
        vcx.update(|w, _| {
            assert!(w.debug_a11y_tree_json().unwrap().contains("Play"));
        });

        let back = vcx.debug_bounds("reel-playing-back").unwrap().center();
        vcx.simulate_click(back, Default::default());
        draw(vcx);
        assert!(session.read_with(vcx, |v, _| !v.reel.active()));

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.reel.year = 1988;
                v.reel.phase = Phase::Empty;
                cx.notify();
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("reel-retry").is_some());
        assert!(vcx.debug_bounds("reel-back").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("No trailers found for 1988"));
            assert!(tree.contains("Try again"));
        });

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.reel.year = 1999;
                v.reel.phase = Phase::Error("Trailer helper unavailable.".into());
                cx.notify();
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("reel-retry").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("1999"));
            assert!(tree.contains("Trailer helper unavailable."));
            assert!(tree.contains("Retry"));
        });
        let close = vcx.debug_bounds("reel-close").unwrap().center();
        vcx.simulate_click(close, Default::default());
        draw(vcx);
        assert!(session.read_with(vcx, |v, _| !v.reel.active()));
    }
}
