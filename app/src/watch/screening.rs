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

#[derive(Default)]
pub(super) struct Screening {
    glow: Glow,
    options: Options,
    phase: Phase,
    cancel: Arc<AtomicBool>,
    ready: Option<Result<Vec<trailers::Trailer>, String>>,
    queue: VecDeque<trailers::Trailer>,
    trailer: Option<Player>,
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
    elapsed: u64,
    art: Option<Arc<RenderImage>>,
    pub(super) awarded: Option<Instant>,
    fade: f32,
    gain: f64,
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
        self.break_start.is_some()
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
    fn next(&mut self, w: &mut Window, cx: &mut App, volume: f64) {
        self.started = None;
        self.fade = 0.;
        self.gain = 1.;
        self.paused = false;
        self.trailer = None;
        if let Some(i) = self.still.take() {
            self.light = Default::default();
            cx.drop_image(i, Some(w));
        }
        self.prep.clear_hover();
        if let Some(video) = self.queue.pop_front() {
            self.prep.advance_trailer();
            self.name = video.title.clone();
            self.phase = Phase::Preview;
            let p = Player::trailer(video);
            self.buffering = true;
            if self.levelling {
                p.level_audio();
            }
            p.detect_bars(self.glow == Glow::Heavy);
            p.volume(volume);
            self.trailer = Some(p);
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
        s.prep.clear_hover();
        s.phase = Phase::Feature;
        s.gain = 1.;
        s.fade = 0.;
        s.started = None;
        s.sound = None;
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
                let Some(player) = &s.trailer else { return };
                let mut state = player.poll();
                if state.ended || state.error.is_some() {
                    if state.error.is_some() {
                        trailers::invalidate(&s.name);
                    }
                    if state.error.is_some() && s.queue.is_empty() {
                        s.notice = Some(("Trailer unavailable. Starting the feature.".into(), now));
                    }
                    s.next(w, cx, volume);
                    self.show();
                    cx.notify();
                    return;
                }
                if state.paused != s.paused || state.buffering != s.buffering {
                    s.paused = state.paused;
                    s.buffering = state.buffering;
                    cx.notify();
                }
                if let Some(frame) = state.frame.take()
                    && let Some(pixels) =
                        image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
                {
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
        s.break_start = None;
        s.gain = 1.;
        s.fade = 0.;
        if let Some(player) = &self.engine {
            player.volume(self.volume.read(cx).value());
            player.resume();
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
            layer = layer.bg(black());
            match s.options.background.as_str() {
                "curtains" => layer = layer.child(curtains::stage(0., false)),
                "blur" => {
                    if let Some(i) = &s.art {
                        layer = layer.child(
                            img(i.clone())
                                .absolute()
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .opacity(0.55),
                        );
                    }
                }
                _ => {}
            }
            let text = if s.options.minutes == 0 {
                "Resume when ready".into()
            } else {
                format!("Auto-resume after {} min", s.options.minutes)
            };
            return layer.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(17.))
                    .bg(black().opacity(0.78))
                    .p(px(19.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(19.))
                            .child("Ice cream break time 🍦"),
                    )
                    .child(div().text_size(px(30.)).child(time(s.elapsed as f64)))
                    .child(div().text_size(px(13.)).child(text))
                    .child(
                        Page::row()
                            .child(
                                HikButton::new("leave-break", "Back")
                                    .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                            )
                            .child(
                                HikButton::new("resume-feature", "Resume")
                                    .variant(ButtonVariant::PrimaryCta)
                                    .on_click(
                                        cx.listener(|v, _, _, cx| v.watch.resume_feature(cx)),
                                    ),
                            ),
                    ),
            );
        }
        let compact = self.shell.is_compact();
        let prep_revealed = s.preparation_revealed(watch, w, cx);
        let preparing = s.phase == Phase::Finding
            || (s.phase == Phase::Preview && s.still.is_none())
            || (s.phase == Phase::Opening && self.watch.image.is_none());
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
                if s.phase == Phase::Preview && visible {
                    layer = layer
                        .child(
                            div()
                                .absolute()
                                .left(px(18.))
                                .top(px(44.))
                                .right(px(18.))
                                .truncate()
                                .child(s.name.clone()),
                        )
                        .child(watch.toggle_button("preview-pause", cx).primary(compact));
                }
            } else {
                layer = layer.child(preparation::quiet_preparation_center(
                    prep_revealed.then(|| s.preparation_status(watch)),
                    compact,
                ));
            }
            if s.phase == Phase::Preview {
                controls = controls.child(
                    Transport::pill("skip-trailer", "Skip trailer")
                        .on_click(cx.listener(|v, _, w, cx| v.watch.skip_programme(false, w, cx))),
                );
            }
            controls = controls.child(
                Transport::pill("skip-feature", "Skip to feature")
                    .on_click(cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx))),
            );
            if let Some(banner) = self.screening_error_banner(cx) {
                layer = layer.child(banner);
            }
        }
        let show_controls = if preparing {
            prep_revealed
        } else {
            visible || s.prep.is_hovered()
        };
        if show_controls {
            layer = layer
                .child(preparation::hover_guard(0, controls, cx))
                .child(preparation::hover_guard(
                    1,
                    div().absolute().left(px(16.)).top(px(8.)).child(
                        HikButton::new("exit-screening", "Back")
                            .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                    ),
                    cx,
                ));
        }
        if compact && !crate::platform::fullscreen(w) {
            layer = layer.child(
                self.shell
                    .compact_drag_area()
                    .absolute()
                    .top_0()
                    .left(px(95.))
                    .right(px(155.))
                    .h(px(42.)),
            );
        }
        layer
    }
    pub(super) fn screening_notice(&self, cx: &Context<Self>) -> Option<Div> {
        let s = &self.watch.screening;
        if s.pre_show() || s.in_break() {
            return None;
        }
        if s.gain < 1. {
            return Some(
                div()
                    .absolute()
                    .inset_0()
                    .bg(black().opacity(1. - s.gain as f32)),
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
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.screening.at = Some(4000.);
                v.watch.screening.gain = 1.;
                v.watch.state.position = 3950.;
                assert!(v.screening_notice(cx).is_some());
                v.watch.screening.options.warning = false;
                assert!(v.screening_notice(cx).is_none());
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
                assert!(!watch.screening.in_break());
                watch.last_seek = Some(Instant::now());
                watch.screening.at = Some(4000.);
                watch.intermission_tick(&state, cx);
                assert!(!watch.screening.in_break());
            })
        });
    }
}
