use super::*;
use crate::{cinema::Options, curtains, trailers};
use gpui::Div;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
};

mod preparation;

#[derive(Default, PartialEq, Eq)]
enum Phase {
    Finding,
    Preview,
    Opening,
    #[default]
    Feature,
}

struct BreakResume {
    started: Instant,
    elapsed_secs: f32,
    curtains: bool,
}

#[derive(Clone, Copy, Debug)]
struct BreakResumeState {
    card_opacity: f32,
    curtain_open: f32,
    curtain_light: f32,
    veil_opacity: f32,
    done: bool,
}

impl BreakResume {
    const CURTAIN_TOTAL_SECS: f32 = 2.4;
    const FADE_TOTAL_SECS: f32 = 1.35;

    fn eval(elapsed: f32, curtains: bool) -> BreakResumeState {
        let t = if elapsed.is_finite() {
            elapsed.max(0.)
        } else {
            0.
        };
        let ease = |from: f32, to: f32| {
            hik_gpui::motion::Curve::MaterialInOut.eval((t - from) / (to - from))
        };
        if curtains {
            let card_opacity = 1. - ease(0., 0.45);
            let curtain_open = ease(0.45, 2.0);
            let curtain_light = ease(0., 0.55) * (1. - 0.5 * curtain_open);
            let veil_opacity = 1. - ease(1.4, Self::CURTAIN_TOTAL_SECS);
            BreakResumeState {
                card_opacity,
                curtain_open,
                curtain_light,
                veil_opacity,
                done: t >= Self::CURTAIN_TOTAL_SECS,
            }
        } else {
            let card_opacity = 1. - ease(0., 0.35);
            let veil_opacity = 1. - ease(0.35, Self::FADE_TOTAL_SECS);
            BreakResumeState {
                card_opacity,
                curtain_open: 1.,
                curtain_light: 0.,
                veil_opacity,
                done: t >= Self::FADE_TOTAL_SECS,
            }
        }
    }

    fn state(&self, now: Instant) -> BreakResumeState {
        Self::eval(now.saturating_duration_since(self.started).as_secs_f32(), self.curtains)
    }

    fn is_done(&self, now: Instant) -> bool {
        self.state(now).done
    }
}

#[derive(Default)]
pub(super) struct Screening {
    glow: Glow,
    options: Options,
    phase: Phase,
    cancel: Arc<AtomicBool>,
    ready: Option<Result<Vec<trailers::Trailer>, String>>,
    queue: VecDeque<trailers::Trailer>,
    current_trailer: Option<trailers::Trailer>,
    trailer: Option<Player>,
    preview_state: Snapshot,
    failed_trailer: Option<(trailers::Trailer, String)>,
    consecutive_failures: u32,
    name: String,
    still: Option<Arc<RenderImage>>,
    light: ambient::Ambient,
    active_aspect: f32,
    frame_aspect: f32,
    paused: bool,
    buffering: bool,
    levelling: bool,
    started: Option<Instant>,
    sound: Option<curtains::Sound>,
    notice: Option<(String, Instant)>,
    at: Option<f64>,
    break_start: Option<Instant>,
    break_resume: Option<BreakResume>,
    elapsed: u64,
    art: Option<Arc<RenderImage>>,
    pub(super) awarded: Option<Instant>,
    fade: f32,
    gain: f64,
    gain_at: Option<Instant>,
    hidden: bool,
    prep: preparation::Preparation,
}
impl Drop for Screening {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Screening {
    pub(super) fn set_glow(&mut self, mode: Glow) {
        self.glow = mode;
        if let Some(p) = &self.trailer {
            p.detect_bars(mode == Glow::Heavy);
        }
        if mode == Glow::Off {
            self.light = Default::default();
        }
    }
    pub(super) fn preview_light(&self) -> Option<ambient::Edges> {
        self.still.as_ref().map(|_| {
            self.light
                .edges()
                .map(|edge| edge.map(|c| c.opacity(self.fade)))
        })
    }
    pub(super) fn preview_engine(&self) -> Option<&Player> {
        (self.phase == Phase::Preview)
            .then_some(self.trailer.as_ref())
            .flatten()
    }
    pub(super) fn preview_tracks(&self) -> Option<&Arc<player::Tracks>> {
        (self.phase == Phase::Preview && self.trailer.is_some())
            .then_some(&self.preview_state.tracks)
    }
    pub(super) fn preview_tracks_mut(&mut self) -> Option<&mut Arc<player::Tracks>> {
        (self.phase == Phase::Preview && self.trailer.is_some())
            .then_some(&mut self.preview_state.tracks)
    }
    pub(super) fn preview_position(&self) -> Option<(f64, f64, bool)> {
        (self.phase == Phase::Preview && self.trailer.is_some()).then_some((
            self.preview_state.position,
            self.preview_state.duration,
            self.preview_state.seekable,
        ))
    }
    pub(super) fn seek_preview(&mut self, seconds: f64) -> bool {
        if self.phase == Phase::Preview
            && seconds.is_finite()
            && self.preview_state.seekable
            && self.preview_state.duration > 0.
            && let Some(player) = &self.trailer
        {
            player.seek(seconds.clamp(0., self.preview_state.duration));
            return true;
        }
        false
    }
    pub(super) fn preview_playing(&self) -> bool {
        self.preview_paused() == Some(false) && self.still.is_some() && !self.buffering
    }
    pub(super) fn preview_paused(&self) -> Option<bool> {
        (self.phase == Phase::Preview).then_some(self.paused)
    }
    pub(super) fn pre_show(&self) -> bool {
        self.phase != Phase::Feature
    }
    pub(super) fn in_break(&self) -> bool {
        self.break_start.is_some() || self.break_resume.is_some()
    }
    pub(super) fn resuming_break(&self) -> bool {
        self.break_resume.is_some()
    }
    pub(super) fn drop_images(&mut self, w: &mut Window, cx: &mut App) {
        for image in [self.art.take(), self.still.take()].into_iter().flatten() {
            cx.drop_image(image, Some(w));
        }
    }
    pub(super) fn toggle_preview(&mut self) {
        if let Some(p) = &self.trailer {
            p.toggle();
        }
    }
    pub(super) fn volume(&mut self, v: f64) {
        if let Some(p) = &self.trailer {
            p.volume(v);
        }
        if v == 0. {
            self.sound = None;
        }
    }
    fn progress(&self) -> f32 {
        let duration = if self.options.fade { 2. } else { 8. };
        self.started.map_or(0., |start| {
            (start.elapsed().as_secs_f32() / duration).min(1.)
        })
    }
    fn start_trailer(&mut self, video: trailers::Trailer, w: &mut Window, cx: &mut App, volume: f64) {
        self.started = None;
        self.fade = 0.;
        self.gain = 1.;
        self.paused = false;
        self.trailer = None;
        self.preview_state = Snapshot::default();
        self.failed_trailer = None;
        if let Some(i) = self.still.take() {
            self.light = Default::default();
            cx.drop_image(i, Some(w));
        }
        self.prep.clear_hover();
        self.name = video.title.clone();
        self.current_trailer = Some(video.clone());
        self.phase = Phase::Preview;
        let p = Player::trailer(video);
        self.buffering = true;
        p.boxed_subtitles(true);
        if self.levelling {
            p.level_audio();
        }
        p.detect_bars(self.glow == Glow::Heavy);
        p.volume(volume);
        self.trailer = Some(p);
    }
    fn next(&mut self, w: &mut Window, cx: &mut App, volume: f64) {
        self.started = None;
        self.fade = 0.;
        self.gain = 1.;
        self.paused = false;
        self.trailer = None;
        self.current_trailer = None;
        self.preview_state = Snapshot::default();
        self.failed_trailer = None;
        if let Some(i) = self.still.take() {
            self.light = Default::default();
            cx.drop_image(i, Some(w));
        }
        self.prep.clear_hover();
        if let Some(video) = self.queue.pop_front() {
            self.prep.advance_trailer();
            self.start_trailer(video, w, cx, volume);
        } else {
            self.phase = Phase::Opening;
        }
    }
}

impl Session {
    pub(super) fn prepare_screening(
        &mut self,
        server: Server,
        movie: Movie,
        art: Option<artwork::Artwork>,
        mut options: Options,
        cinema: bool,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.watch.screening_id;
        if movie.is_episode() {
            self.watch
                .seek
                .update(cx, |s, cx| s.set_intermission(None, cx));
            self.watch.screening = Screening::default();
            return;
        }
        // A title opened directly from Discovery may never enter the grid cache.
        if art.is_none() && movie.has_poster && !movie.series {
            let server = server.clone();
            let id = movie.id.clone();
            let renderer = cx.svg_renderer();
            let worker = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let poster = worker
                    .spawn(
                        async move { artwork::Artwork::decode(server.poster(&id).ok()?, renderer) },
                    )
                    .await;
                if let Some(poster) = poster {
                    let _ = this.update(cx, |v, _| {
                        if v.watch.screening_id == epoch {
                            v.tickets.supply_poster(poster);
                        }
                    });
                }
            })
            .detach();
        }
        let at = cinema::intermission(&movie.chapters, movie.duration, movie.resume, &options);
        self.watch
            .seek
            .update(cx, |s, cx| s.set_intermission(at, cx));
        if at.is_some() && options.background == "blur" {
            let id = movie.id.clone();
            let worker = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let image = worker
                    .spawn(async move {
                        let pic = server
                            .art(&id, "Backdrop", 480)
                            .ok()
                            .and_then(|b| image::load_from_memory(&b).ok())
                            .map(|i| {
                                let mut pixels = i.to_rgba8();
                                for p in pixels.pixels_mut() {
                                    p.0.swap(0, 2);
                                }
                                pixels
                            })
                            .or_else(|| {
                                let img = art?.image;
                                let size = img.size(0);
                                image::RgbaImage::from_raw(
                                    size.width.0 as u32,
                                    size.height.0 as u32,
                                    img.as_bytes(0)?.to_vec(),
                                )
                            })?;
                        let small = image::imageops::thumbnail(&pic, 160, 100);
                        let blurred = image::imageops::blur(&small, 3.);
                        Some(Arc::new(RenderImage::new(smallvec::smallvec![
                            image::Frame::new(blurred)
                        ])))
                    })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if v.watch.screening_id == epoch {
                        v.watch.screening.art = image;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        options.fade |= HikUiState::snapshot(cx).reduced_motion;
        let find = cinema && options.count > 0 && self.catalog.current().is_some();
        let mut screening = Screening::default();
        screening.levelling = self.preferences.snapshot().volume_levelling;
        screening.phase = if find {
            Phase::Finding
        } else if cinema {
            Phase::Opening
        } else {
            Phase::Feature
        };
        if find {
            screening.prep.begin_finding(options.count.min(8));
        }
        screening.options = options;
        screening.at = at;
        screening.gain = 1.;
        self.watch.screening = screening;
        if find {
            let client = self.catalog.current().unwrap().client.clone();
            let s = &self.watch.screening;
            let cancel = s.cancel.clone();
            let region = s.options.region.clone();
            let count = s.options.count.min(8);
            let worker = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let result =
                    worker
                        .spawn(async move {
                            trailers::programme(&client, &movie, &region, count, &cancel)
                        })
                        .await;
                let _ = this.update(cx, |v, cx| {
                    if v.watch.screening_id == epoch && v.watch.screening.phase == Phase::Finding {
                        v.watch.screening.ready = Some(result);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}
impl Playback {
    pub(crate) fn hide_screening(&mut self) {
        let s = &mut self.screening;
        s.hidden = true;
        if let Some(p) = &s.trailer {
            p.pause();
        }
        if s.phase == Phase::Opening {
            s.sound = None;
            s.started = None;
        }
    }
    fn finish_intro(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        let break_at = s.at;
        s.prep.clear_hover();
        s.phase = Phase::Feature;
        s.gain = 1.;
        s.fade = 0.;
        s.started = None;
        s.sound = None;
        s.failed_trailer = None;
        s.current_trailer = None;
        s.preview_state = Snapshot::default();
        let chapters = self.chapters.clone();
        self.seek.update(cx, |slider, cx| {
            slider.set_chapters(chapters, cx);
            slider.set_intermission(break_at, cx);
        });
        if let Some(p) = &self.engine {
            p.volume(self.volume.read(cx).value());
            if !s.hidden {
                p.resume();
            }
        }
        self.controls_until = Instant::now();
        cx.notify();
    }
    pub(super) fn advance_programme(&mut self, w: &mut Window, cx: &mut Context<Session>) {
        let volume = self.volume.read(cx).value();
        let s = &mut self.screening;
        if s.hidden && hik_gpui::backend::system::resident(cx) {
            return;
        }
        s.hidden = false;
        let now = Instant::now();
        let image_ready = self.image.is_some();
        s.tick_preparation(image_ready, now, cx);
        match s.phase {
            Phase::Finding => {
                if let Some(result) = s.ready.take() {
                    match result {
                        Ok(list) => {
                            s.prep.trailers_loaded(list.len());
                            s.queue = list.into();
                        }
                        Err(msg) => s.notice = Some((msg, now)),
                    }
                    s.next(w, cx, volume);
                    self.show();
                    cx.notify();
                }
            }
            Phase::Preview => {
                if s.failed_trailer.is_some() {
                    return;
                }
                let Some(player) = &s.trailer else { return };
                let mut state = player.poll();
                if let Some(error) = state.error.take() {
                    trailers::invalidate(&s.name);
                    let mut failed = s.current_trailer.take().unwrap_or(trailers::Trailer {
                        title: s.name.clone(),
                        url: String::new(),
                        audio: None,
                        user_agent: None,
                        local_path: None,
                    });
                    if let Some(local) = failed.local_path.take() {
                        let _ = std::fs::remove_file(local);
                    }
                    s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                    s.trailer = None;
                    s.paused = false;
                    s.buffering = false;
                    if let Some(i) = s.still.take() {
                        s.light = Default::default();
                        cx.drop_image(i, Some(w));
                    }
                    s.failed_trailer = Some((failed, error));
                    self.show();
                    cx.notify();
                    return;
                }
                if state.ended {
                    s.next(w, cx, volume);
                    self.show();
                    cx.notify();
                    return;
                }
                let mut redraw = state.paused != s.paused
                    || state.buffering != s.buffering
                    || state.position.floor() != s.preview_state.position.floor()
                    || state.duration.floor() != s.preview_state.duration.floor()
                    || !Arc::ptr_eq(&state.tracks, &s.preview_state.tracks);
                s.paused = state.paused;
                s.buffering = state.buffering;
                if let Some(frame) = state.frame.take()
                    && let Some(pixels) =
                        image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
                {
                    s.consecutive_failures = 0;
                    s.active_aspect = frame.active_aspect;
                    s.frame_aspect = frame.width as f32 / frame.height as f32;
                    if s.glow != Glow::Off {
                        s.light.update(frame.width, frame.height, pixels.as_raw());
                    }
                    if let Some(old) =
                        s.still
                            .replace(Arc::new(RenderImage::new(smallvec::smallvec![
                                image::Frame::new(pixels)
                            ])))
                    {
                        cx.drop_image(old, Some(w));
                    }
                    let start = s.started.get_or_insert(now);
                    let fade_in = start.elapsed().as_secs_f32() / 0.35;
                    let fade_out = if state.duration > 0. {
                        ((state.duration - state.position) / 0.35) as f32
                    } else {
                        1.
                    };
                    s.fade = fade_in.min(fade_out).clamp(0., 1.);
                    if (f64::from(s.fade) - s.gain).abs() > 0.01 {
                        s.gain = s.fade.into();
                        player.volume(s.gain * volume);
                    }
                    redraw = true;
                }
                let sync_pos = state.position;
                let sync_dur = state.duration;
                let sync_seekable = state.seekable && state.duration > 0.;
                s.preview_state = state;
                if self
                    .last_seek
                    .is_none_or(|last| last.elapsed() > Duration::from_millis(400))
                {
                    self.seek.update(cx, |slider, cx| {
                        slider.set_chapters(Vec::new(), cx);
                        slider.set_intermission(None, cx);
                        slider.sync(sync_pos, sync_dur, sync_seekable, cx);
                    });
                }
                if redraw {
                    cx.notify();
                }
            }
            Phase::Opening => {
                if self.image.is_none() {
                    return;
                }
                if s.started.is_none() {
                    s.started = Some(now);
                    if !s.options.fade {
                        s.sound =
                            curtains::Sound::start(s.options.music, s.options.ambience, volume);
                    }
                }
                if s.progress() >= 1. {
                    self.finish_intro(cx);
                }
                cx.notify();
            }
            Phase::Feature => {}
        }
    }
    fn retry_failed_trailer(&mut self, w: &mut Window, cx: &mut Context<Session>) {
        let volume = self.volume.read(cx).value();
        let Some((video, _)) = self.screening.failed_trailer.take() else {
            return;
        };
        self.screening.start_trailer(video, w, cx, volume);
        self.show();
        cx.notify();
    }
    fn next_after_failed_trailer(&mut self, w: &mut Window, cx: &mut Context<Session>) {
        let volume = self.volume.read(cx).value();
        self.screening.failed_trailer = None;
        self.screening.next(w, cx, volume);
        self.show();
        cx.notify();
    }
    fn skip_programme(&mut self, all: bool, w: &mut Window, cx: &mut Context<Session>) {
        let image_ready = self.image.is_some();
        let s = &mut self.screening;
        s.prep.clear_hover();
        if s.phase == Phase::Opening {
            if !image_ready {
                s.prep.reveal(Instant::now());
            }
            self.finish_intro(cx);
            return;
        }
        if all {
            s.cancel.store(true, Ordering::Release);
            s.queue.clear();
            s.ready = None;
        }
        let volume = self.volume.read(cx).value();
        s.next(w, cx, volume);
        s.prep.reveal(Instant::now());
        self.show();
        cx.notify();
    }
    pub(super) fn resume_feature(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        if s.break_resume.is_some() {
            return;
        }
        let elapsed_secs = s
            .break_start
            .take()
            .map_or(s.elapsed as f32, |started| started.elapsed().as_secs_f32());
        let curtains = s.options.background == "curtains" && !HikUiState::snapshot(cx).reduced_motion;
        s.break_resume = Some(BreakResume {
            started: Instant::now(),
            elapsed_secs,
            curtains,
        });
        cx.notify();
    }
    fn finish_break_resume(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        s.break_start = None;
        s.break_resume = None;
        s.gain = 1.;
        s.gain_at = None;
        s.fade = 0.;
        if let Some(player) = &self.engine {
            player.volume(self.volume.read(cx).value());
            if !s.hidden {
                player.resume();
            }
        }
        self.show();
        cx.notify();
    }
    pub(super) fn intermission_tick(&mut self, state: &Snapshot, cx: &mut Context<Session>) {
        let image_ready = self.image.is_some();
        let s = &mut self.screening;
        s.tick_preparation(image_ready, Instant::now(), cx);
        if s.awarded.is_some_and(|t| t.elapsed().as_secs() > 4) {
            s.awarded = None;
            cx.notify();
        }
        if let Some(resume) = &s.break_resume {
            if !hik_gpui::backend::system::resident(cx) {
                s.hidden = false;
                if resume.is_done(Instant::now()) {
                    self.finish_break_resume(cx);
                } else {
                    cx.notify();
                }
            }
            return;
        }
        if let Some(start) = s.break_start {
            let elapsed = start.elapsed().as_secs();
            if s.elapsed != elapsed {
                s.elapsed = elapsed;
                cx.notify();
            }
            let limit = u64::from(s.options.minutes) * 60;
            if limit > 0
                && elapsed >= limit
                && !hik_gpui::backend::system::resident(cx)
                && !s.hidden
            {
                self.resume_feature(cx);
            } else if !hik_gpui::backend::system::resident(cx) {
                s.hidden = false;
            }
            return;
        }
        let Some(at) = s.at else { return };
        let left = at - state.position;
        if left <= 0. {
            s.at = None;
            self.seek.update(cx, |s, cx| s.set_intermission(None, cx));
            if left >= -1.
                && self.state.position < at
                && !state.ended
                && self
                    .last_seek
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
            {
                s.break_start = Some(Instant::now());
                if let Some(p) = &self.engine {
                    p.pause();
                }
                cx.notify();
                return;
            }
        }
        let gain = if s.at.is_some() {
            left.clamp(0., 1.)
        } else {
            1.
        };
        if (s.gain - gain).abs() > 0.001 {
            s.gain = gain;
            s.gain_at = (gain < 1.).then(Instant::now);
            if let Some(p) = &self.engine {
                p.volume(gain * self.volume.read(cx).value());
            }
            cx.notify();
        }
    }
}
impl Session {
    pub(super) fn programme_overlay(&self, w: &Window, cx: &Context<Self>) -> Div {
        let watch = &self.watch;
        let s = &watch.screening;
        let visible = Instant::now() < watch.controls_until
            || s.paused
            || HikUiState::snapshot(cx).focus_ring_visible;
        let mut layer = div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .text_color(white());
        let mut controls = div()
            .absolute()
            .bottom(px(20.))
            .right(px(20.))
            .flex()
            .gap(px(8.));
        if s.in_break() {
            let ui = HikUiState::snapshot(cx);
            let t = &ui.theme;
            let now = Instant::now();
            let resume_state = s.break_resume.as_ref().map(|resume| resume.state(now));
            let elapsed_secs = if let Some(resume) = &s.break_resume {
                resume.elapsed_secs
            } else {
                s.break_start
                    .map_or(s.elapsed as f32, |started| started.elapsed().as_secs_f32())
            };
            let veil_opacity = resume_state.map_or(1.0, |st| st.veil_opacity);
            let curtain_open = resume_state.map_or(0.0, |st| st.curtain_open);
            let curtain_light = resume_state.map_or(0.0, |st| st.curtain_light);
            if veil_opacity > 0.001 {
                layer = layer.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(black().opacity(veil_opacity)),
                );
            }
            match s.options.background.as_str() {
                "curtains" => {
                    if let Some(resume) = &s.break_resume {
                        if resume.curtains {
                            layer = layer.child(curtains::reopen(curtain_open, curtain_light));
                        } else if veil_opacity > 0.001 {
                            layer = layer.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .opacity(veil_opacity)
                                    .child(curtains::stage(0., false)),
                            );
                        }
                    } else {
                        layer = layer.child(curtains::stage(0., false));
                    }
                }
                "blur" => {
                    if veil_opacity > 0.001
                        && let Some(i) = &s.art
                    {
                        layer = layer.child(
                            img(i.clone())
                                .absolute()
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .opacity(0.55 * veil_opacity),
                        );
                    }
                }
                _ => {}
            }
            let total_secs = u64::from(s.options.minutes).saturating_mul(60);
            let timer_text = if total_secs > 0 {
                let remaining = total_secs.saturating_sub(elapsed_secs.floor() as u64);
                time(remaining as f64)
            } else {
                time(elapsed_secs.floor() as f64)
            };
            let progress = if total_secs > 0 {
                (elapsed_secs / total_secs as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let intro_opacity = if let Some(st) = resume_state {
                st.card_opacity
            } else if ui.reduced_motion {
                1.0
            } else {
                (elapsed_secs / 0.35).clamp(0.0, 1.0)
            };
            if (resume_state.is_some() || !ui.reduced_motion)
                && w.is_visible()
                && !hik_gpui::backend::system::resident(cx)
            {
                w.request_animation_frame();
            }
            if intro_opacity <= 0.001 {
                return layer;
            }
            let resume_at = time(self.watch.state.position.max(0.0));
            let title_line = if self.watch.title.is_empty() {
                format!("Resumes at {resume_at}")
            } else {
                format!("{}  ·  Resumes at {resume_at}", self.watch.title)
            };
            let hint_line = if s.options.minutes == 0 {
                "Resume whenever you’re ready".into()
            } else {
                format!("Auto-resumes after {} min", s.options.minutes)
            };
            // Gentle floating ice cream emojis around the curtains.
            let phase = if ui.reduced_motion {
                0.0
            } else {
                elapsed_secs * 1.15
            };
            let floaters: [(&str, f32, f32, f32, f32, f32); 6] = [
                ("🍦", 0.14, 0.22, 30., 0.34, 0.0),
                ("🍨", 0.84, 0.20, 28., 0.30, 1.1),
                ("🍧", 0.10, 0.72, 26., 0.26, 2.2),
                ("🍦", 0.88, 0.70, 32., 0.32, 3.3),
                ("🍨", 0.24, 0.84, 22., 0.22, 4.4),
                ("🍧", 0.76, 0.82, 24., 0.24, 5.5),
            ];
            let mut backdrop_layer = layer;
            for (glyph, rx, ry, size, alpha, offset) in floaters {
                let bob = (phase + offset).sin() * 8.0;
                backdrop_layer = backdrop_layer.child(
                    div()
                        .absolute()
                        .left(gpui::relative(rx))
                        .top(gpui::relative(ry))
                        .mt(px(bob))
                        .text_size(px(size))
                        .opacity(alpha * intro_opacity)
                        .child(glyph),
                );
            }
            let card = div()
                .w(px(348.))
                .max_w(gpui::relative(0.9))
                .opacity(intro_opacity)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(9.))
                .rounded(px(18.))
                .bg(gpui::rgba(0x121118d4))
                .border_1()
                .border_color(white().opacity(0.14))
                .shadow(t.float_shadows())
                .px(px(22.))
                .pt(px(20.))
                .pb(px(18.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::rgb(0xf6c453))
                        .child("●  INTERMISSION  ·  ICE CREAM BREAK 🍦"),
                )
                .child(
                    div()
                        .font_family("Geist Mono")
                        .text_size(px(40.))
                        .line_height(px(44.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(white())
                        .child(timer_text),
                )
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(white().opacity(0.76))
                        .child(title_line),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(white().opacity(0.55))
                        .child(hint_line),
                )
                .when(total_secs > 0, |el| {
                    el.child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .my(px(4.))
                            .rounded_full()
                            .bg(white().opacity(0.12))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(progress))
                                    .rounded_full()
                                    .bg(linear_gradient(
                                        90.,
                                        linear_color_stop(gpui::rgb(0xf59e0b), 0.0),
                                        linear_color_stop(gpui::rgb(0xfde68a), 1.0),
                                    )),
                            ),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .pt(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div().flex_1().child(
                                HikButton::new("leave-break", "Back")
                                    .full_width(true)
                                    .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                            ),
                        )
                        .child(
                            div().flex_1().child(
                                HikButton::new("resume-feature", "Resume now")
                                    .variant(ButtonVariant::PrimaryCta)
                                    .full_width(true)
                                    .on_click(
                                        cx.listener(|v, _, _, cx| v.watch.resume_feature(cx)),
                                    ),
                            ),
                        ),
                );
            return backdrop_layer.child(card);
        }
        let compact = self.shell.is_compact();
        let prep_revealed = s.preparation_revealed(watch, w, cx);
        let preparing = s.phase == Phase::Finding
            || (s.phase == Phase::Preview && s.still.is_none() && s.failed_trailer.is_none())
            || (s.phase == Phase::Opening && self.watch.image.is_none());
        let trailer_hud = s.phase == Phase::Preview && s.still.is_some() && s.failed_trailer.is_none();
        if let Some((ref failed, _)) = s.failed_trailer {
            let t = &HikUiState::snapshot(cx).theme;
            let recommend_skip = s.consecutive_failures >= 3;
            let mut card_body = div().flex().flex_col().gap(px(12.)).w_full();
            if recommend_skip {
                card_body = card_body.child(
                    HikBanner::new("trailer-skip-rec", "Several trailers failed in a row")
                        .tone(BannerTone::Warn)
                        .description(
                            "You may want to skip the remaining trailers and start your movie now.",
                        ),
                );
            } else {
                card_body = card_body.child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.text_secondary)
                        .child(format!(
                            "Couldn’t play “{}”. Retry it, try the next trailer, or jump straight to your movie.",
                            failed.title
                        )),
                );
            }
            let mut actions = Page::row().justify_end();
            actions = actions.child(
                HikButton::new("retry-trailer", "Retry trailer")
                    .small(compact)
                    .when(!recommend_skip, |b| b.variant(ButtonVariant::PrimaryCta))
                    .on_click(cx.listener(|v, _, w, cx| v.watch.retry_failed_trailer(w, cx))),
            );
            if !s.queue.is_empty() {
                actions = actions.child(
                    HikButton::new("next-trailer", "Next trailer")
                        .small(compact)
                        .on_click(cx.listener(|v, _, w, cx| v.watch.next_after_failed_trailer(w, cx))),
                );
            }
            actions = actions.child(
                HikButton::new("skip-feature", "Skip to feature")
                    .small(compact)
                    .when(recommend_skip, |b| b.variant(ButtonVariant::PrimaryCta))
                    .on_click(cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx))),
            );
            card_body = card_body.child(actions);
            let mut prompt = div()
                .absolute()
                .inset_0()
                .bg(black())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .p(px(20.))
                .child(
                    div().w_full().max_w(px(460.)).child(
                        HikCard::new(format!("Trailer unavailable · {}", failed.title))
                            .child(card_body),
                    ),
                );
            if !compact {
                prompt = prompt.child(
                    div().absolute().left(px(16.)).top(px(8.)).child(
                        HikButton::new("exit-screening", "Back")
                            .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                    ),
                );
            } else if !crate::platform::fullscreen(w) {
                prompt = prompt.child(
                    self.shell
                        .compact_drag_area()
                        .absolute()
                        .top_0()
                        .left(px(8.))
                        .right(px(186.))
                        .h(px(42.)),
                );
            }
            return prompt;
        }
        if s.phase == Phase::Opening {
            let p = s.progress();
            if s.options.fade {
                layer = layer.bg(black().opacity(1. - p));
            } else {
                layer = layer.child(curtains::stage(p, s.options.branding));
            }
            if self.watch.image.is_none() {
                layer = layer.child(preparation::quiet_preparation_center(
                    prep_revealed.then(|| s.preparation_status(watch)),
                    compact,
                ));
            }
            if let Some(banner) = self.screening_error_banner(cx) {
                layer = layer.child(banner);
            }
            controls = controls.child(
                Transport::pill("skip-intro", "Skip intro")
                    .on_click(cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx))),
            );
        } else {
            layer = layer.bg(black());
            if let Some(i) = &s.still {
                let trailer_controls = visible
                    || self.media.open()
                    || s.buffering
                    || watch.seek.read(cx).dragging()
                    || watch.volume.read(cx).dragging();
                layer = layer
                    .child(
                        img(i.clone())
                            .absolute()
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .opacity(s.fade),
                    )
                    .when(watch.glow != Glow::Off, |el| {
                        el.child(watch.frame_glow(
                            s.frame_aspect,
                            s.active_aspect,
                            s.preview_light().unwrap(),
                        ))
                    });
                if s.preview_state.tracks.boxed && !s.preview_state.tracks.text.is_empty() {
                    let prefs = self.preferences.snapshot();
                    layer = layer.child(caption::overlay(
                        &s.preview_state.tracks.text,
                        prefs.boxed_subtitles,
                        self.media.size.read(cx).value().round() as u16,
                        &prefs.subtitle_color,
                        compact,
                        trailer_controls,
                        cx,
                    ));
                }
                if trailer_controls {
                    let gradient = |angle| {
                        linear_gradient(
                            angle,
                            linear_color_stop(black().opacity(0.87), 0.),
                            linear_color_stop(black().opacity(0.), 1.),
                        )
                    };
                    let inset = if compact { 10. } else { 18. };
                    let skip_pills = div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .flex_none()
                        .child(
                            Transport::pill("skip-trailer", "Skip trailer").on_click(cx.listener(
                                |v, _, w, cx| v.watch.skip_programme(false, w, cx),
                            )),
                        )
                        .child(
                            Transport::pill("skip-feature", "Skip to feature").on_click(
                                cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx)),
                            ),
                        );
                    layer = layer
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(black().opacity(if s.paused { 0.22 } else { 0.05 })),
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
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(if compact { 66. } else { 118. }))
                                .bg(gradient(0.)),
                        );
                    if !compact {
                        let header = div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Transport::new(
                                    "exit-screening",
                                    "Back to library",
                                    include_bytes!("../../../artwork/phosphor/arrow-left.svg"),
                                )
                                .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                            )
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
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(16.))
                                            .child(s.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(white().opacity(0.8))
                                            .child("Theatrical trailer"),
                                    ),
                            )
                            .child(skip_pills);
                        layer = layer.child(
                            div()
                                .absolute()
                                .top(px(15.))
                                .left(px(inset))
                                .right(px(inset))
                                .child(header),
                        );
                    } else {
                        layer = layer.child(
                            div()
                                .absolute()
                                .bottom(px(72.))
                                .right(px(inset))
                                .child(skip_pills),
                        );
                    }
                    let centre = if s.buffering && !s.paused {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(HikSpinner::new("buffer", "Buffering trailer"))
                            .child("Buffering…")
                    } else {
                        self.centre_controls(compact, cx)
                    };
                    layer = layer
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(centre),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom(px(if compact { 6. } else { 11. }))
                                .left(px(inset))
                                .right(px(inset))
                                .child(self.player_footer(compact, w, cx)),
                        );
                }
            } else {
                layer = layer.child(preparation::quiet_preparation_center(
                    prep_revealed.then(|| s.preparation_status(watch)),
                    compact,
                ));
                if s.phase == Phase::Preview {
                    controls = controls.child(
                        Transport::pill("skip-trailer", "Skip trailer").on_click(
                            cx.listener(|v, _, w, cx| v.watch.skip_programme(false, w, cx)),
                        ),
                    );
                }
                controls = controls.child(
                    Transport::pill("skip-feature", "Skip to feature")
                        .on_click(cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx))),
                );
            }
            if let Some(banner) = self.screening_error_banner(cx) {
                layer = layer.child(banner);
            }
        }
        let show_controls = !trailer_hud
            && if preparing {
                prep_revealed
            } else {
                visible || s.prep.is_hovered()
            };
        if show_controls {
            layer = layer.child(preparation::hover_guard(0, controls, cx));
            if !compact {
                layer = layer.child(preparation::hover_guard(
                    1,
                    div().absolute().left(px(16.)).top(px(8.)).child(
                        HikButton::new("exit-screening", "Back")
                            .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                    ),
                    cx,
                ));
            }
        }
        if compact && !crate::platform::fullscreen(w) {
            layer = layer.child(
                self.shell
                    .compact_drag_area()
                    .absolute()
                    .top_0()
                    .left(px(8.))
                    .right(px(186.))
                    .h(px(42.)),
            );
        }
        layer
    }
    pub(super) fn screening_notice(&self, w: &Window, cx: &Context<Self>) -> Option<Div> {
        let s = &self.watch.screening;
        if s.pre_show() || s.in_break() {
            return None;
        }
        // Episodes have no scheduled break and leave the shared gain at zero.
        if s.at.is_some() && s.gain < 1. {
            let live_gain = if !self.watch.state.paused
                && let Some(updated) = s.gain_at
            {
                let speed = if self.watch.state.tracks.speed.is_finite()
                    && self.watch.state.tracks.speed > 0.
                {
                    self.watch.state.tracks.speed
                } else {
                    1.
                };
                if w.is_visible() {
                    w.request_animation_frame();
                }
                (s.gain - updated.elapsed().as_secs_f64() * speed).clamp(0., 1.)
            } else {
                s.gain
            };
            return Some(
                div()
                    .absolute()
                    .inset_0()
                    .bg(black().opacity(1. - live_gain as f32)),
            );
        }
        let banner = div()
            .absolute()
            .top(px(55.))
            .rounded(px(12.))
            .bg(black().opacity(0.82))
            .px(px(14.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(14.));
        if let Some(at) = s.at
            && s.options.warning
        {
            let remaining = (at - self.watch.state.position).ceil() as i32;
            if (1..=60).contains(&remaining) {
                return Some(
                    banner
                        .child(format!("Ice cream break in {remaining}s 🍦"))
                        .child(
                            HikButton::new("skip-break", "Skip break")
                                .small(true)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.watch.screening.at = None;
                                    v.watch
                                        .seek
                                        .update(cx, |s, cx| s.set_intermission(None, cx));
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        s.awarded
            .map(|_| banner.child("Ticket added to your Ticket Book"))
            .or_else(|| {
                self.watch
                    .image
                    .is_some()
                    .then(|| self.screening_error_banner(cx))
                    .flatten()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn episode_playback_has_no_intermission_veil(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                // Episodes keep the default screening and never schedule a break.
                v.watch.screening = Screening::default();
                for paused in [false, true] {
                    v.watch.state.paused = paused;
                    assert!(v.screening_notice(w, cx).is_none());
                }
            })
        });
    }

    #[gpui::test]
    fn movie_fade_requires_a_scheduled_break(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.watch.screening.options.warning = false;
                v.watch.screening.at = Some(4000.);
                v.watch.screening.gain = 1.;
                // Pause mid-fade so the veil stays at a fixed opacity.
                let state = Snapshot {
                    position: 3999.5,
                    paused: true,
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                v.watch.state = state;
                assert!(v.screening_notice(w, cx).is_some());
                v.watch.screening.at = None;
                assert!(v.screening_notice(w, cx).is_none());
            })
        });
    }

    #[gpui::test]
    fn failed_lookup_and_skip_preserve_intro(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                let watch = &mut v.watch;
                watch.screening.phase = Phase::Finding;
                watch.screening.ready = Some(Err("No trailers".into()));
                watch.advance_programme(w, cx);
                assert!(watch.screening.phase == Phase::Opening);
                assert!(watch.screening.notice.is_some());
                watch.skip_programme(true, w, cx);
                assert!(!watch.screening.pre_show());
                watch.screening.phase = Phase::Finding;
                watch.skip_programme(true, w, cx);
                assert!(watch.screening.cancel.load(Ordering::Acquire));
                assert!(watch.screening.phase == Phase::Opening);
            })
        });
    }

    #[gpui::test]
    fn break_warning_manual_timed_and_seek(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.watch.screening.at = Some(4000.);
                v.watch.screening.gain = 1.;
                v.watch.state.position = 3950.;
                assert!(v.screening_notice(w, cx).is_some());
                v.watch.screening.options.warning = false;
                assert!(v.screening_notice(w, cx).is_none());
                let watch = &mut v.watch;
                let state = Snapshot {
                    position: 4000.,
                    ..Default::default()
                };
                watch.state.position = 3999.;
                watch.intermission_tick(&state, cx);
                assert!(watch.screening.in_break());
                watch.screening.break_start = Some(Instant::now() - Duration::from_secs(61));
                watch.intermission_tick(&state, cx);
                assert!(watch.screening.elapsed >= 61 && watch.screening.in_break());
                watch.screening.options.minutes = 1;
                watch.intermission_tick(&state, cx);
                assert!(watch.screening.in_break());
                assert!(watch.screening.resuming_break());
                // Mid-transition stays in break so playback waits until fully faded back in.
                watch.intermission_tick(&state, cx);
                assert!(watch.screening.in_break());
                if let Some(resume) = &mut watch.screening.break_resume {
                    resume.started = Instant::now() - Duration::from_secs(3);
                }
                watch.intermission_tick(&state, cx);
                assert!(!watch.screening.in_break());
                assert!(!watch.screening.resuming_break());
                watch.last_seek = Some(Instant::now());
                watch.screening.at = Some(4000.);
                watch.intermission_tick(&state, cx);
                assert!(!watch.screening.in_break());
            })
        });
    }

    #[test]
    fn break_resume_opens_curtains_and_waits_for_full_fade_in() {
        let start = BreakResume::eval(0., true);
        assert_eq!(start.card_opacity, 1.);
        assert_eq!(start.curtain_open, 0.);
        assert_eq!(start.veil_opacity, 1.);
        assert!(!start.done);

        let parting = BreakResume::eval(1.2, true);
        assert_eq!(parting.card_opacity, 0.);
        assert!(parting.curtain_open > 0. && parting.curtain_open < 1.);
        assert_eq!(parting.veil_opacity, 1.);
        assert!(!parting.done);

        let fading_in = BreakResume::eval(2.05, true);
        assert_eq!(fading_in.curtain_open, 1.);
        assert!(fading_in.veil_opacity > 0. && fading_in.veil_opacity < 1.);
        assert!(!fading_in.done);

        let finished = BreakResume::eval(BreakResume::CURTAIN_TOTAL_SECS, true);
        assert_eq!(finished.card_opacity, 0.);
        assert_eq!(finished.curtain_open, 1.);
        assert_eq!(finished.veil_opacity, 0.);
        assert!(finished.done);

        let fade_mid = BreakResume::eval(0.85, false);
        assert_eq!(fade_mid.card_opacity, 0.);
        assert!(fade_mid.veil_opacity > 0. && fade_mid.veil_opacity < 1.);
        assert!(!fade_mid.done);

        let fade_done = BreakResume::eval(BreakResume::FADE_TOTAL_SECS, false);
        assert_eq!(fade_done.veil_opacity, 0.);
        assert!(fade_done.done);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn failed_trailer_waits_for_user_and_recommends_skip_after_three_failures(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(16, 9))
                ])));
                v.watch.screening.phase = Phase::Preview;
                v.watch.screening.consecutive_failures = 3;
                v.watch.screening.queue.push_back(trailers::Trailer {
                    title: "Next Trailer".into(),
                    url: "https://example.invalid/next.mp4".into(),
                    audio: None,
                    user_agent: None,
                    local_path: None,
                });
                v.watch.screening.failed_trailer = Some((
                    trailers::Trailer {
                        title: "Broken Trailer".into(),
                        url: "https://example.invalid/broken.mp4".into(),
                        audio: None,
                        user_agent: None,
                        local_path: None,
                    },
                    "Playback failed".into(),
                ));
                cx.notify();
            });
        });
        draw(cx);
        assert!(cx.debug_bounds("retry-trailer").is_some());
        assert!(cx.debug_bounds("next-trailer").is_some());
        assert!(cx.debug_bounds("skip-feature").is_some());
        assert!(cx.debug_bounds("trailer-skip-rec").is_some());
        let skip = cx.debug_bounds("skip-feature").unwrap().center();
        cx.simulate_click(skip, Default::default());
        draw(cx);
        assert!(view.read_with(cx, |v, _| v.watch.screening.phase == Phase::Opening));
    }
}
