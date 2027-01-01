use super::*;
use crate::{cinema::Options, curtains, trailers};
use gpui::Div;
use std::sync::atomic::{AtomicBool, Ordering};

mod flavour;
mod preparation;
mod trivia;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum SectionAudience {
    /// Not yet rolled for the current movie section.
    #[default]
    Pending,
    /// Rolled 1 subtle cue for this section at the given playback timestamp (seconds).
    Scheduled(f64),
    /// Section has completed its roll (either rolled 0 cues, played its 1 cue, or was skipped past).
    Done,
}

/// Roll at most one mid-movie audience cue (50/50 chance of 0 vs 1) inside the
/// playback section `[section_start, section_end]` (in seconds).
fn roll_section_audience_cue(section_start: f64, section_end: f64, sample: u128) -> Option<f64> {
    if !section_start.is_finite() || !section_end.is_finite() {
        return None;
    }
    let span = section_end - section_start;
    if span < 30. {
        return None;
    }
    if (sample & 1) == 0 {
        return None;
    }
    // Leave breathing room after the section starts and before the intermission warning or credits.
    let mut lo = section_start + (span * 0.15).clamp(45., 300.);
    let mut hi = section_end - (span * 0.15).clamp(75., 360.);
    if lo >= hi {
        lo = section_start + span * 0.25;
        hi = section_start + span * 0.75;
    }
    let frac = ((sample >> 1) % 10_000) as f64 / 10_000.;
    Some(lo + frac * (hi - lo))
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    Finding,
    Preview,
    Opening,
    #[default]
    Feature,
}

const END_CARD_SECS: f32 = 4.0;
const INITIAL_PREFETCH_CAP: Duration = Duration::from_secs(12);

#[derive(Clone)]
struct TrailerEndCard {
    title: String,
    tmdb: Option<u64>,
    year: Option<i32>,
    poster_path: Option<String>,
    poster: Option<Arc<RenderImage>>,
    elapsed: f32,
    last_tick: Instant,
    hovered: bool,
    dismissed: bool,
}

pub(super) struct TrailerEndCardView {
    pub id: &'static str,
    pub watchlist_id: &'static str,
    pub next_id: &'static str,
    pub next_label: &'static str,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<Arc<RenderImage>>,
    pub saved: bool,
    pub hovered: bool,
    pub remaining: f32,
    pub golden: bool,
    pub compact: bool,
    pub single_movie: bool,
}

pub(super) fn render_trailer_end_card(
    view: TrailerEndCardView,
    t: &HikTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_watchlist: impl Fn(&hik_gpui::widgets::ButtonClick, &mut Window, &mut App) + 'static,
    on_next: impl Fn(&hik_gpui::widgets::ButtonClick, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let (card_w, pad, gap) = if view.compact {
        (420., 16., 16.)
    } else {
        (540., 22., 22.)
    };
    let (poster_w, poster_h) = if view.compact {
        (92., 138.)
    } else {
        (128., 192.)
    };
    let poster_box = div()
        .flex_none()
        .w(px(poster_w))
        .h(px(poster_h))
        .rounded(px(12.))
        .overflow_hidden()
        .bg(gpui::rgba(0x1d1c27ff))
        .border_1()
        .border_color(white().opacity(0.14))
        .shadow(t.float_shadows())
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(image) = view.poster {
            gpui::img(image)
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element()
        } else {
            crate::logo::mark(if view.compact { 28. } else { 36. }).into_any_element()
        });

    let mut eyebrow = div().flex().items_center().gap(px(8.)).child(
        div()
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(gpui::rgb(0xf6c453))
            .child("THEATRICAL TRAILER"),
    );
    if let Some(year) = view.year {
        eyebrow = eyebrow
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(white().opacity(0.35))
                    .child("·"),
            )
            .child(
                div()
                    .font_family("Geist Mono")
                    .text_size(px(11.5))
                    .text_color(white().opacity(0.68))
                    .child(year.to_string()),
            );
    }

    let status_note = if view.hovered {
        "Paused while hovering"
    } else if view.single_movie {
        "Finishing up…"
    } else {
        "Up next…"
    };

    let bar_fill = if view.golden {
        gpui::Hsla::from(gpui::rgb(0xf6c453)).opacity(0.85)
    } else {
        white().opacity(0.55)
    };
    let remaining = view.remaining.clamp(0., 1.);

    let right_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(14.))
        .py(px(2.))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(eyebrow)
                .child(
                    div()
                        .w_full()
                        .text_size(px(if view.compact { 17. } else { 21. }))
                        .line_height(px(if view.compact { 22. } else { 27. }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(white())
                        .child(view.title),
                )
                .child(
                    div()
                        .w_full()
                        .pt(px(2.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(white().opacity(0.56))
                                .child(status_note),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(3.))
                                .rounded_full()
                                .bg(white().opacity(0.10))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(gpui::relative(remaining))
                                        .bg(bar_fill),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div().flex_1().min_w_0().child(
                        HikButton::new(
                            view.watchlist_id,
                            if view.saved {
                                "✓  In watchlist"
                            } else {
                                "+  Add to watchlist"
                            },
                        )
                        .small(view.compact)
                        .when(view.saved, |b| b.variant(ButtonVariant::Active))
                        .full_width(true)
                        .on_click(on_watchlist),
                    ),
                )
                .child(
                    div()
                        .w(px(if view.compact { 92. } else { 116. }))
                        .flex_none()
                        .child(
                            HikButton::new(view.next_id, view.next_label)
                                .small(view.compact)
                                .variant(ButtonVariant::PrimaryCta)
                                .full_width(true)
                                .on_click(on_next),
                        ),
                ),
        );

    let selector = view.id;
    div()
        .id(view.id)
        .debug_selector(move || selector.into())
        .on_hover(on_hover)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .w(px(card_w))
        .max_w(gpui::relative(0.92))
        .flex()
        .flex_row()
        .items_stretch()
        .gap(px(gap))
        .rounded(px(20.))
        .bg(gpui::rgba(0x14131cf0))
        .border_1()
        .border_color(if view.golden {
            gpui::Hsla::from(gpui::rgb(0xf6c453)).opacity(0.45)
        } else {
            white().opacity(0.14)
        })
        .shadow(t.float_shadows())
        .p(px(pad))
        .child(poster_box)
        .child(right_col)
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
        Self::eval(
            now.saturating_duration_since(self.started).as_secs_f32(),
            self.curtains,
        )
    }

    fn is_done(&self, now: Instant) -> bool {
        self.state(now).done
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct BreakSeekGuard {
    /// Duration was unknown on restart; recompute mark from `section_start` when duration arrives.
    pending_duration: bool,
    /// Hold intermission evaluation unarmed until `state.seek_seq >= required_seq`
    /// (every `Player::seek` dispatched at or before this guard has completed in libmpv).
    awaiting_seek_seq: Option<u64>,
    /// Hold intermission evaluation unarmed while an authoritative seek is deferred
    /// (waiting on a scheduled `PlayAt` on the next poll or `WaitingForDuration`).
    awaiting_deferred_seek: bool,
    /// Hold intermission evaluation unarmed while a non-seekable transcode stream
    /// replacement is queued or negotiating (launching the replacement builds a fresh `Screening`).
    awaiting_transcode_replace: bool,
    /// Pre-guard playback position preserved for automatic drift/`PlayAt` crossings until
    /// `state.seek_seq >= seq` completes (or until the replacement transcode stream publishes
    /// a valid duration snapshot when `seq` is `None`), so held snapshots from libmpv or
    /// seamless transcode replacements cannot mask `prev_pos < at`.
    crossing_origin: Option<(f64, Option<u64>)>,
    /// Set on explicit member seeks (`seek_to` / `Seek` / `PauseAt` / `LoadItem`) until
    /// `state.seek_seq >= seq` completes, so even a slow (>2s) seek landing just past `at`
    /// still suppresses break entry.
    suppress_crossing_until_seq: Option<u64>,
}

impl BreakSeekGuard {
    fn is_active(&self) -> bool {
        self.pending_duration
            || self.awaiting_seek_seq.is_some()
            || self.awaiting_deferred_seek
            || self.awaiting_transcode_replace
    }
}

#[derive(Default)]
pub(super) struct Screening {
    glow: Glow,
    options: Options,
    phase: Phase,
    cancel: Arc<AtomicBool>,
    queue: trailers::Queue,
    diagnostics: trailers::Diagnostics,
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
    ticket_rip_sound: Option<curtains::Sound>,
    audience_sound: Option<curtains::Sound>,
    audience_cue: SectionAudience,
    section_start: f64,
    movie_duration: f64,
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
    sleep_paused: bool,
    pub(super) golden_curtains: bool,
    break_theme: flavour::BreakTheme,
    seat_stub: flavour::SeatStub,
    ticket_rip_started: Option<Instant>,
    ticket_rip_style: crate::tickets::TicketRipStyle,
    lobby_slide: Option<(Instant, usize)>,
    lobby_slide_count: usize,
    end_card: Option<TrailerEndCard>,
    seerr: Option<crate::seerr::Seerr>,
    trailer_poster: Option<Arc<RenderImage>>,
    poster_gen: u64,
    finding_started: Option<Instant>,
    last_loaded_count: usize,
    initial_prefetch_done: bool,
    is_episode: bool,
    pending_duration_break: bool,
    break_dismissed: bool,
    break_seek_guard: BreakSeekGuard,
    intermission_entered_at: Option<f64>,
    trivia: trivia::TriviaSession,
    prep: preparation::Preparation,
}
impl Drop for Screening {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Screening {
    pub(super) fn clear_sleep_pause(&mut self) {
        self.sleep_paused = false;
    }

    pub(super) fn intermission_mark(&self) -> Option<f64> {
        if self.break_seek_guard.is_active()
            || matches!(self.break_seek_guard.crossing_origin, Some((_, None)))
        {
            None
        } else {
            self.at
        }
    }

    pub(super) fn raw_intermission_mark(&self) -> Option<f64> {
        self.at
    }

    pub(super) fn crossing_origin_pos(&self) -> Option<f64> {
        self.break_seek_guard.crossing_origin.map(|(pos, _)| pos)
    }

    pub(super) fn pending_replacement_target(&self) -> Option<f64> {
        matches!(self.break_seek_guard.crossing_origin, Some((_, None)))
            .then_some(self.section_start)
    }

    pub(super) fn arm_seek_seq_guard(
        &mut self,
        seq: u64,
        origin: Option<f64>,
        suppress_crossing: bool,
    ) {
        if seq == 0 || self.is_episode || self.break_dismissed || self.in_break() {
            return;
        }
        if self.at.is_some() || self.pending_duration_break {
            self.break_seek_guard.awaiting_seek_seq = Some(seq);
            if suppress_crossing {
                self.break_seek_guard.crossing_origin = None;
                self.break_seek_guard.suppress_crossing_until_seq = Some(seq);
            } else {
                self.break_seek_guard.suppress_crossing_until_seq = None;
                let prev_origin = self
                    .break_seek_guard
                    .crossing_origin
                    .map(|(pos, _)| pos)
                    .or_else(|| origin.filter(|p| p.is_finite()));
                self.break_seek_guard.crossing_origin = prev_origin.map(|pos| (pos, Some(seq)));
            }
        }
    }

    pub(super) fn clear_transcode_break_guard(&mut self) -> bool {
        std::mem::replace(&mut self.break_seek_guard.awaiting_transcode_replace, false)
    }

    pub(super) fn clear_deferred_break_guard(&mut self) {
        self.break_seek_guard.awaiting_deferred_seek = false;
        self.break_seek_guard.pending_duration = false;
    }

    #[cfg(test)]
    pub(super) fn set_metadata_intermission_for_test(&mut self, duration: f64, at: Option<f64>) {
        self.options.breaks = true;
        self.options.threshold = 60;
        self.movie_duration = duration;
        self.at = at;
    }

    #[cfg(test)]
    pub(super) fn enter_opening_for_test(&mut self) {
        self.phase = Phase::Opening;
    }

    pub(super) fn take_intermission_entered(&mut self) -> Option<f64> {
        self.intermission_entered_at.take()
    }

    pub(super) fn has_trailers(&self) -> bool {
        matches!(self.phase, Phase::Finding | Phase::Preview)
    }

    pub(super) fn is_episode(&self) -> bool {
        self.is_episode
    }

    pub(super) fn is_break_dismissed(&self) -> bool {
        self.break_dismissed
    }

    pub(super) fn feature_gain(&self) -> f64 {
        if self.at.is_some() && self.gain_at.is_some() {
            self.gain.clamp(0., 1.)
        } else {
            1.
        }
    }

    pub(super) fn dismiss_end_card_if_open(&mut self) -> bool {
        if let Some(card) = &mut self.end_card {
            card.dismissed = true;
            return true;
        }
        false
    }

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
    pub(super) fn cinema_number(&self) -> u8 {
        self.seat_stub.screen
    }
    pub(super) fn seat_code(&self) -> String {
        self.seat_stub.seat_code()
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
        let end_poster = self.end_card.as_mut().and_then(|c| c.poster.take());
        for image in [
            self.art.take(),
            self.still.take(),
            self.trailer_poster.take(),
            end_poster,
        ]
        .into_iter()
        .flatten()
        {
            cx.drop_image(image, Some(w));
        }
    }

    fn clear_end_card(&mut self, w: Option<&mut Window>, cx: &mut App) {
        if let Some(mut card) = self.end_card.take()
            && let Some(image) = card.poster.take()
        {
            cx.drop_image(image, w);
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
            self.ticket_rip_sound = None;
            self.audience_sound = None;
        }
    }
    fn progress(&self) -> f32 {
        let duration = if self.options.fade { 2. } else { 8. };
        self.started.map_or(0., |start| {
            (start.elapsed().as_secs_f32() / duration).min(1.)
        })
    }
    fn start_trailer(
        &mut self,
        video: trailers::Trailer,
        w: &mut Window,
        cx: &mut Context<Session>,
        volume: f64,
    ) {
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
        if let Some(i) = self.trailer_poster.take() {
            cx.drop_image(i, Some(w));
        }
        self.poster_gen = self.poster_gen.wrapping_add(1);
        let poster_gen = self.poster_gen;
        if let (Some(client), Some(path)) = (self.seerr.clone(), video.poster.clone()) {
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
                        let s = &mut v.watch.screening;
                        if s.poster_gen != poster_gen {
                            cx.drop_image(image, None);
                            return;
                        }
                        if let Some(card) = &mut s.end_card {
                            if let Some(old) = card.poster.replace(image) {
                                cx.drop_image(old, None);
                            }
                            cx.notify();
                        } else if s.trailer.is_some() {
                            if let Some(old) = s.trailer_poster.replace(image) {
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
        self.prep.clear_hover();
        self.name = video.title.clone();
        self.current_trailer = Some(video.clone());
        self.clear_end_card(Some(w), cx);
        self.initial_prefetch_done = true;
        self.phase = Phase::Preview;
        let p = Player::trailer(video);
        self.buffering = true;
        if let Some((pw, ph)) = viewport_pixels(w.viewport_size(), w.scale_factor()) {
            p.set_viewport(pw, ph);
        }
        p.boxed_subtitles(true);
        if self.levelling {
            p.level_audio();
        }
        p.detect_bars(self.glow == Glow::Heavy);
        p.volume(volume);
        self.trailer = Some(p);
    }
    fn next(&mut self, w: &mut Window, cx: &mut Context<Session>, volume: f64) {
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
        if let Some(i) = self.trailer_poster.take() {
            cx.drop_image(i, Some(w));
        }
        self.poster_gen = self.poster_gen.wrapping_add(1);
        self.prep.clear_hover();
        self.clear_end_card(Some(w), cx);
        self.phase = Phase::Finding;
        self.load_next(w, cx, volume);
    }
    fn load_next(&mut self, w: &mut Window, cx: &mut Context<Session>, volume: f64) {
        if !self.initial_prefetch_done {
            let requested = self.prep.requested_trailers;
            let cap_reached = self
                .finding_started
                .is_some_and(|t| t.elapsed() >= INITIAL_PREFETCH_CAP);
            let ready = self.queue.ready_for_playback(requested)
                || self.queue.is_finished()
                || (self.queue.has_first() && cap_reached);
            if !ready {
                return;
            }
        }
        match self.queue.next() {
            trailers::Next::Waiting => {}
            trailers::Next::Play(video, retry) => {
                if !retry {
                    self.prep.advance_trailer();
                }
                self.start_trailer(video, w, cx, volume);
            }
            trailers::Next::Done(message) => {
                if let Some(message) = message {
                    self.notice = Some((message, Instant::now()));
                }
                self.phase = Phase::Opening;
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum ScreeningStart {
    Cinema,
    Feature {
        preserve_break_dismissed: bool,
        seamless_switch: bool,
        preserved_crossing: Option<(f64, f64)>,
    },
}

impl Session {
    pub(super) fn prepare_screening(
        &mut self,
        server: Server,
        movie: Movie,
        art: Option<artwork::Artwork>,
        mut options: Options,
        start: ScreeningStart,
        cx: &mut Context<Self>,
    ) {
        let (cinema, preserve_break_dismissed, seamless_switch, preserved_crossing) = match start {
            ScreeningStart::Cinema => (true, false, false, None),
            ScreeningStart::Feature {
                preserve_break_dismissed,
                seamless_switch,
                preserved_crossing,
            } => (
                false,
                preserve_break_dismissed,
                seamless_switch,
                preserved_crossing,
            ),
        };
        let epoch = self.watch.screening_id;
        if movie.is_episode() {
            self.watch
                .seek
                .update(cx, |s, cx| s.set_intermission(None, cx));
            let mut screening = Screening::default();
            screening.is_episode = true;
            self.watch.screening = screening;
            return;
        }
        // A title opened directly from Discovery may never enter the grid cache.
        if art.is_none() && movie.has_poster && !movie.series {
            let server = server.clone();
            let id = movie.id.clone();
            let poster_tag = movie.poster_tag.clone();
            let renderer = cx.svg_renderer();
            let worker = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let poster = worker
                    .spawn(async move {
                        artwork::Artwork::decode(
                            server.poster_with_tag(&id, poster_tag.as_deref()).ok()?,
                            renderer,
                        )
                    })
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
        let wt_seed = self
            .watch_together
            .room
            .as_ref()
            .map(|room| room.trailer_seed(movie.tmdb().unwrap_or(0)));
        if self.watch_together_active() {
            options.minutes = 0;
        }
        let (at, crossing_origin) = if preserve_break_dismissed {
            (None, None)
        } else if let Some((preserved_at, origin)) = preserved_crossing
            && preserved_at.is_finite()
            && origin.is_finite()
            && movie.resume >= preserved_at
            && origin < preserved_at
        {
            (Some(preserved_at), Some((origin, None)))
        } else {
            (
                cinema::intermission(&movie.chapters, movie.duration, movie.resume, &options),
                None,
            )
        };
        self.watch
            .seek
            .update(cx, |s, cx| s.set_intermission(at, cx));
        if at.is_some() && options.background == "blur" {
            let id = movie.id.clone();
            let backdrop_tag = movie.backdrop_tag.clone();
            let worker = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let image = worker
                    .spawn(async move {
                        let pic = server
                            .art_with_tag(&id, "Backdrop", 480, backdrop_tag.as_deref())
                            .ok()
                            .and_then(|b| {
                                let mut reader = image::ImageReader::new(std::io::Cursor::new(b))
                                    .with_guessed_format()
                                    .ok()?;
                                let mut limits = image::Limits::default();
                                limits.max_image_width = Some(4096);
                                limits.max_image_height = Some(4096);
                                limits.max_alloc = Some(32 * 1024 * 1024);
                                reader.limits(limits);
                                reader.decode().ok()
                            })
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
        let reduced_motion = HikUiState::snapshot(cx).reduced_motion;
        options.fade |= reduced_motion;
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
            screening.finding_started = Some(Instant::now());
        }
        let golden = curtains::roll_golden();
        let play_rip = cinema
            && options.ambience
            && (!hik_gpui::backend::system::resident(cx)
                || self.preferences.snapshot().play_hidden);
        let volume = if self.watch.reel_muted {
            0.
        } else {
            self.watch.volume.read(cx).value()
        };
        screening.options = options;
        screening.at = at;
        screening.break_seek_guard.crossing_origin = crossing_origin;
        screening.break_dismissed = preserve_break_dismissed;
        screening.pending_duration_break =
            !preserve_break_dismissed && (!movie.duration.is_finite() || movie.duration <= 0.);
        screening.section_start = movie.resume.max(0.);
        screening.movie_duration = movie.duration;
        screening.gain = 1.;
        screening.golden_curtains = golden;
        screening.break_theme = flavour::BreakTheme::random();
        screening.seat_stub = flavour::SeatStub::random(golden);
        screening.ticket_rip_started = cinema.then(Instant::now);
        screening.ticket_rip_style = crate::tickets::TicketRipStyle::random();
        if play_rip {
            screening.ticket_rip_sound = curtains::Sound::play_ticket_rip(reduced_motion, volume);
        }
        screening.trivia = trivia::TriviaSession::new(uuid::Uuid::new_v4().as_u128());
        self.watch.screening = screening;
        if !seamless_switch
            && let Some(room) = self.watch_together.room.as_mut()
            && room.initiated_trailer_pause_item.is_none()
            && room
                .playing_item_id
                .as_deref()
                .is_some_and(|id| syncplay::same_id(id, &movie.id))
        {
            if self.watch.screening.pre_show() {
                room.begin_trailer_hold();
            } else {
                room.clear_trailer_hold();
            }
        }
        if find {
            let client = self.catalog.current().unwrap().client.clone();
            let s = &mut self.watch.screening;
            s.seerr = Some(client.clone());
            s.diagnostics = self.tools.trailers.clone();
            let sources = trailers::Sources {
                servers: self.library.servers(),
                diagnostics: s.diagnostics.clone(),
            };
            let cancel = s.cancel.clone();
            let region = s.options.region.clone();
            let count = s.options.count.min(8);
            s.queue = trailers::Queue::start(cancel.clone(), move |emit| {
                trailers::programme_seeded(
                    &client, &movie, &region, count, wt_seed, &cancel, &sources, emit,
                )
            });
        }
    }
}
impl Playback {
    pub(crate) fn hide_screening(&mut self) {
        let s = &mut self.screening;
        s.hidden = true;
        s.ticket_rip_sound = None;
        s.audience_sound = None;
        if let Some(p) = &s.trailer {
            p.pause();
        }
        if s.phase == Phase::Opening {
            s.sound = None;
            s.started = None;
        }
    }
    pub(super) fn pause_for_sleep(&mut self) {
        self.hide_screening();
        self.screening.sleep_paused = true;
    }
    fn finish_intro(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        let break_at = s.at;
        let hidden = s.hidden;
        s.prep.clear_hover();
        s.phase = Phase::Feature;
        s.gain = 1.;
        s.gain_at = None;
        s.fade = 0.;
        s.started = None;
        s.sound = None;
        s.ticket_rip_sound = None;
        s.failed_trailer = None;
        s.current_trailer = None;
        s.ticket_rip_started = None;
        s.lobby_slide = None;
        s.clear_end_card(None, cx);
        if let Some(i) = s.trailer_poster.take() {
            cx.drop_image(i, None);
        }
        s.poster_gen = s.poster_gen.wrapping_add(1);
        s.preview_state = Snapshot::default();
        self.seek_hud = None;
        self.toggle_pulse = None;
        let chapters = self.chapters.clone();
        self.seek.update(cx, |slider, cx| {
            slider.set_chapters(chapters, cx);
            slider.set_intermission(break_at, cx);
        });
        let volume = self.effective_volume(cx);
        if let Some(p) = &self.engine {
            p.volume(volume);
            if !hidden && !self.hold_playback {
                p.resume();
            }
        }
        self.controls_until = Instant::now();
        cx.notify();
    }

    pub(super) fn finish_pre_show_immediately(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Session>,
    ) {
        if !self.screening.pre_show() {
            return;
        }
        let s = &mut self.screening;
        s.sleep_paused = false;
        s.cancel.store(true, Ordering::Release);
        s.queue = Default::default();
        s.trailer = None;
        s.current_trailer = None;
        s.failed_trailer = None;
        s.lobby_slide = None;
        s.clear_end_card(Some(w), cx);
        if let Some(i) = s.still.take() {
            s.light = Default::default();
            cx.drop_image(i, Some(w));
        }
        if let Some(i) = s.trailer_poster.take() {
            cx.drop_image(i, Some(w));
        }
        s.sound = None;
        s.ticket_rip_sound = None;
        s.audience_sound = None;
        s.ticket_rip_started = None;
        self.finish_intro(cx);
    }

    pub(super) fn advance_programme(&mut self, w: &mut Window, cx: &mut Context<Session>) {
        let viewport = self.video_viewport_pixels(w);
        let volume = if self.reel_muted {
            0.
        } else {
            self.volume.read(cx).value()
        };
        let s = &mut self.screening;
        if s.sleep_paused || (s.hidden && hik_gpui::backend::system::resident(cx)) {
            return;
        }
        s.hidden = false;
        let now = Instant::now();
        let image_ready = self.image.is_some();
        s.tick_preparation(image_ready, now, cx);
        match s.phase {
            Phase::Finding => {
                let loaded = s.queue.loaded();
                let count_changed = loaded != s.last_loaded_count;
                s.last_loaded_count = loaded;
                s.load_next(w, cx, volume);
                if s.phase != Phase::Finding {
                    self.show();
                    cx.notify();
                } else if count_changed {
                    cx.notify();
                }
            }
            Phase::Preview => {
                if s.failed_trailer.is_some() {
                    return;
                }
                if let Some(card) = &mut s.end_card {
                    let dur = if HikUiState::snapshot(cx).reduced_motion {
                        END_CARD_SECS + 0.5
                    } else {
                        END_CARD_SECS
                    };
                    if !card.hovered {
                        card.elapsed += now.saturating_duration_since(card.last_tick).as_secs_f32();
                    }
                    card.last_tick = now;
                    if card.dismissed || (!card.hovered && card.elapsed >= dur) {
                        s.clear_end_card(Some(w), cx);
                        s.next(w, cx, volume);
                        self.show();
                    }
                    cx.notify();
                    return;
                }
                if let Some((started, _)) = s.lobby_slide {
                    let dur =
                        flavour::lobby_slide_duration(HikUiState::snapshot(cx).reduced_motion);
                    if started.elapsed().as_secs_f32() >= dur {
                        s.lobby_slide = None;
                        s.next(w, cx, volume);
                        self.show();
                    }
                    cx.notify();
                    return;
                }
                let Some(player) = &s.trailer else {
                    s.next(w, cx, volume);
                    self.show();
                    cx.notify();
                    return;
                };
                if let Some((pw, ph)) = viewport {
                    player.set_viewport(pw, ph);
                }
                let mut state = player.poll();
                if let Some(error) = state.error.take() {
                    s.diagnostics.record(trailers::Failure::Mpv);
                    let Some(failed) = s.current_trailer.take() else {
                        s.next(w, cx, volume);
                        return;
                    };
                    failed.invalidate();
                    s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                    if !failed.can_retry() {
                        s.next(w, cx, volume);
                        self.show();
                        cx.notify();
                        return;
                    }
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
                    let finished = s.current_trailer.take();
                    let finished_title = finished
                        .as_ref()
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| s.name.clone());
                    let finished_tmdb = finished.as_ref().and_then(|t| t.tmdb);
                    let finished_year = finished.as_ref().and_then(|t| t.year);
                    let finished_poster_path = finished.as_ref().and_then(|t| t.poster.clone());
                    s.trailer = None;
                    s.paused = false;
                    s.buffering = false;
                    if let Some(i) = s.still.take() {
                        s.light = Default::default();
                        cx.drop_image(i, Some(w));
                    }
                    if !finished_title.trim().is_empty() {
                        let poster = s.trailer_poster.take();
                        s.end_card = Some(TrailerEndCard {
                            title: finished_title,
                            tmdb: finished_tmdb,
                            year: finished_year,
                            poster_path: finished_poster_path,
                            poster,
                            elapsed: 0.,
                            last_tick: now,
                            hovered: false,
                            dismissed: false,
                        });
                    } else if s.options.count > 0 {
                        let slide_idx = s.lobby_slide_count;
                        s.lobby_slide_count = s.lobby_slide_count.saturating_add(1);
                        s.lobby_slide = Some((now, slide_idx));
                    } else {
                        s.next(w, cx, volume);
                    }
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
                    && let Ok(image_frame) = gpui::ImageFrame::from_bgra(
                        frame.width,
                        frame.height,
                        frame.pixels,
                        Duration::ZERO,
                    )
                {
                    s.consecutive_failures = 0;
                    s.active_aspect = frame.active_aspect;
                    s.frame_aspect = frame.width as f32 / frame.height as f32;
                    if s.glow != Glow::Off {
                        s.light
                            .update(frame.width, frame.height, image_frame.as_bytes());
                    }
                    if let Some(old) = s
                        .still
                        .replace(Arc::new(RenderImage::from_frames([image_frame])))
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
        let volume = if self.reel_muted {
            0.
        } else {
            self.volume.read(cx).value()
        };
        let Some((video, _)) = self.screening.failed_trailer.take() else {
            return;
        };
        let s = &mut self.screening;
        s.queue
            .retry(video, s.cancel.clone(), s.diagnostics.clone());
        s.next(w, cx, volume);
        self.show();
        cx.notify();
    }
    fn next_after_failed_trailer(&mut self, w: &mut Window, cx: &mut Context<Session>) {
        let volume = if self.reel_muted {
            0.
        } else {
            self.volume.read(cx).value()
        };
        self.screening.failed_trailer = None;
        self.screening.next(w, cx, volume);
        self.show();
        cx.notify();
    }
    pub(super) fn skip_programme(&mut self, all: bool, w: &mut Window, cx: &mut Context<Session>) {
        let image_ready = self.image.is_some();
        let volume = if self.reel_muted {
            0.
        } else {
            self.volume.read(cx).value()
        };
        let s = &mut self.screening;
        s.sleep_paused = false;
        s.prep.clear_hover();
        s.lobby_slide = None;
        s.clear_end_card(Some(w), cx);
        if s.phase == Phase::Opening {
            if !image_ready {
                s.prep.reveal(Instant::now());
            }
            self.finish_intro(cx);
            return;
        }
        if all {
            s.cancel.store(true, Ordering::Release);
            s.queue = Default::default();
            s.ticket_rip_started = None;
            s.ticket_rip_sound = None;
        }
        s.next(w, cx, volume);
        s.prep.reveal(Instant::now());
        self.show();
        cx.notify();
    }
    pub(super) fn resume_feature(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        s.sleep_paused = false;
        if s.break_resume.is_some() {
            return;
        }
        let elapsed_secs = s
            .break_start
            .take()
            .map_or(s.elapsed as f32, |started| started.elapsed().as_secs_f32());
        let curtains =
            s.options.background == "curtains" && !HikUiState::snapshot(cx).reduced_motion;
        s.break_resume = Some(BreakResume {
            started: Instant::now(),
            elapsed_secs,
            curtains,
        });
        cx.notify();
    }
    fn finish_break_resume(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        let hidden = s.hidden;
        s.break_start = None;
        s.break_resume = None;
        s.break_dismissed = true;
        s.break_seek_guard = BreakSeekGuard::default();
        s.section_start = self.state.position.max(0.);
        s.audience_cue = SectionAudience::Pending;
        s.gain = 1.;
        s.gain_at = None;
        s.fade = 0.;
        let volume = self.effective_volume(cx);
        if let Some(player) = &self.engine {
            player.volume(volume);
            if !hidden && !self.hold_playback {
                player.resume();
            }
        }
        self.show();
        cx.notify();
    }
    pub(super) fn finish_break_immediately(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        s.sleep_paused = false;
        s.break_start = None;
        s.break_resume = None;
        s.break_dismissed = true;
        s.break_seek_guard = BreakSeekGuard::default();
        s.section_start = self.state.position.max(0.);
        s.audience_cue = SectionAudience::Pending;
        s.gain = 1.;
        s.gain_at = None;
        s.fade = 0.;
        let volume = self.effective_volume(cx);
        if let Some(player) = &self.engine {
            player.volume(volume);
        }
        self.show();
        cx.notify();
    }
    pub(super) fn dismiss_intermission(&mut self, cx: &mut Context<Session>) {
        let s = &mut self.screening;
        s.at = None;
        s.pending_duration_break = false;
        s.break_dismissed = true;
        s.break_seek_guard = BreakSeekGuard::default();
        self.seek
            .update(cx, |slider, cx| slider.set_intermission(None, cx));
        cx.notify();
    }
    pub(super) fn align_screening_for_watch_together(&mut self, cx: &mut Context<Session>) {
        self.align_screening_for_watch_together_at(self.state.position.max(0.), false, cx);
    }
    pub(super) fn align_screening_for_watch_together_at(
        &mut self,
        start_secs: f64,
        reset_break: bool,
        cx: &mut Context<Session>,
    ) {
        let start = if start_secs.is_finite() {
            start_secs.max(0.)
        } else {
            0.
        };
        let restore_gain = {
            let s = &mut self.screening;
            s.options.minutes = 0;
            if reset_break && !s.is_episode {
                s.break_dismissed = false;
                s.section_start = start;
                s.break_seek_guard.crossing_origin = None;
                s.audience_cue = SectionAudience::Pending;
                if s.gain < 1. {
                    s.gain = 1.;
                    s.gain_at = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if restore_gain {
            let volume = self.effective_volume(cx);
            if let Some(p) = &self.engine {
                p.volume(volume);
            }
        }
        let s = &mut self.screening;
        if s.is_episode || s.break_dismissed || s.in_break() {
            if s.is_episode || s.break_dismissed {
                s.at = None;
                s.pending_duration_break = false;
                s.break_seek_guard = BreakSeekGuard::default();
                self.seek
                    .update(cx, |slider, cx| slider.set_intermission(None, cx));
            }
            return;
        }
        let duration = if s.movie_duration.is_finite() && s.movie_duration > 0. {
            s.movie_duration
        } else {
            self.state.duration
        };
        if !duration.is_finite() || duration <= 0. {
            if reset_break {
                s.at = None;
                s.pending_duration_break = true;
                self.seek
                    .update(cx, |slider, cx| slider.set_intermission(None, cx));
                self.reconcile_break_seek_guard(start, false, false);
            }
            // Keep any valid mark computed from metadata until playback reports a duration.
            return;
        }
        let at = cinema::intermission(&self.chapters, duration, start, &s.options);
        s.at = at;
        s.pending_duration_break = false;
        self.seek
            .update(cx, |slider, cx| slider.set_intermission(at, cx));
        if reset_break {
            self.reconcile_break_seek_guard(start, false, false);
        } else if at.is_none() {
            self.screening.break_seek_guard = BreakSeekGuard::default();
        } else if self.screening.break_seek_guard.pending_duration {
            self.screening.break_seek_guard.pending_duration = false;
        }
    }
    pub(super) fn reconcile_break_seek_guard(
        &mut self,
        target_secs: f64,
        defer_seek: bool,
        transcode_pending: bool,
    ) {
        let latest_seq = self.engine.as_ref().map_or(0, Player::seek_seq);
        let applied_seq = self.state.seek_seq;
        let current_pos = self.state.position;
        let duration_pending = matches!(
            self.pending_sync_seek,
            Some(PendingSyncSeek::WaitingForDuration { .. })
        );
        let s = &mut self.screening;
        if s.is_episode || s.break_dismissed || s.in_break() {
            s.break_seek_guard = BreakSeekGuard::default();
            return;
        }
        let target = if target_secs.is_finite() {
            target_secs.max(0.)
        } else {
            0.
        };
        let seek_in_flight = latest_seq > applied_seq;
        let awaiting_seek_seq = seek_in_flight.then_some(latest_seq);
        let prev_origin = s
            .break_seek_guard
            .crossing_origin
            .filter(|&(_, seq)| seq.is_none_or(|seq| seq > applied_seq));
        let prev_suppress = s
            .break_seek_guard
            .suppress_crossing_until_seq
            .filter(|&seq| seq > applied_seq);
        if s.pending_duration_break && s.at.is_none() {
            let needs_defer = defer_seek && (seek_in_flight || current_pos > target + 1.0);
            s.break_seek_guard = BreakSeekGuard {
                pending_duration: seek_in_flight
                    || needs_defer
                    || duration_pending
                    || transcode_pending,
                awaiting_seek_seq,
                awaiting_deferred_seek: needs_defer || duration_pending,
                awaiting_transcode_replace: transcode_pending,
                crossing_origin: prev_origin,
                suppress_crossing_until_seq: prev_suppress,
            };
            return;
        }
        let Some(mark) = s.at else {
            s.break_seek_guard = BreakSeekGuard::default();
            return;
        };
        let needs_defer = defer_seek
            && target < mark
            && (seek_in_flight
                || current_pos >= mark
                || (current_pos >= mark - 5.0 && current_pos > target + 1.0));
        s.break_seek_guard = BreakSeekGuard {
            pending_duration: false,
            awaiting_seek_seq,
            awaiting_deferred_seek: needs_defer || (duration_pending && target < mark),
            awaiting_transcode_replace: transcode_pending,
            crossing_origin: prev_origin,
            suppress_crossing_until_seq: prev_suppress,
        };
    }

    /// Converts an in-flight automatic (`PlayAt` / `DriftSeek`) seek or pending seamless
    /// transcode crossing into explicit member-seek suppression when `PauseAt`, `Seek`,
    /// or `LoadItem` supersedes it.
    pub(super) fn upgrade_pending_seek_to_explicit(
        &mut self,
        target_secs: f64,
        cx: &mut Context<Session>,
    ) -> bool {
        let latest_seq = self
            .engine
            .as_ref()
            .map_or(0, crate::player::Player::seek_seq);
        let applied_seq = self.state.seek_seq;
        let s = &mut self.screening;
        if s.is_episode || s.break_dismissed || s.in_break() {
            return false;
        }
        let target_seq = s
            .break_seek_guard
            .awaiting_seek_seq
            .unwrap_or(0)
            .max(latest_seq);
        if target_seq > applied_seq {
            if s.at.is_some() || s.pending_duration_break {
                s.break_seek_guard.awaiting_seek_seq = Some(target_seq);
                s.break_seek_guard.crossing_origin = None;
                s.break_seek_guard.suppress_crossing_until_seq = Some(target_seq);
            }
            true
        } else if matches!(s.break_seek_guard.crossing_origin, Some((_, None))) {
            s.break_seek_guard.crossing_origin = None;
            if s.at
                .is_some_and(|at| target_secs.is_finite() && target_secs >= at)
            {
                s.at = None;
                s.break_dismissed = true;
                s.break_seek_guard = BreakSeekGuard::default();
                self.seek
                    .update(cx, |slider, cx| slider.set_intermission(None, cx));
            }
            true
        } else {
            false
        }
    }
    pub(super) fn cancel_screening_for_group_stop(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Session>,
    ) {
        let s = &mut self.screening;
        s.cancel.store(true, Ordering::Release);
        s.queue = Default::default();
        s.trailer = None;
        s.current_trailer = None;
        s.failed_trailer = None;
        s.clear_end_card(Some(w), cx);
        if let Some(i) = s.trailer_poster.take() {
            cx.drop_image(i, Some(w));
        }
        s.poster_gen = s.poster_gen.wrapping_add(1);
        s.lobby_slide = None;
        s.break_start = None;
        s.break_resume = None;
        s.break_seek_guard = BreakSeekGuard::default();
        s.sound = None;
        s.ticket_rip_sound = None;
        s.audience_sound = None;
        if let Some(i) = s.still.take() {
            s.light = Default::default();
            cx.drop_image(i, Some(w));
        }
        s.phase = Phase::Feature;
        cx.notify();
    }
    pub(super) fn enter_group_intermission(&mut self, at: f64, cx: &mut Context<Session>) {
        if self.screening.in_break() || self.screening.pre_show() {
            return;
        }
        let can_seek = self.can_seek();
        if let Some(p) = &self.engine {
            p.pause();
            if at.is_finite() && at >= 0. && (self.state.position - at).abs() > 1.0 && can_seek {
                p.seek(at.clamp(0., self.state.duration.max(at)));
            }
        }
        let s = &mut self.screening;
        s.at = None;
        s.break_dismissed = true;
        s.break_seek_guard = BreakSeekGuard::default();
        s.break_start = Some(Instant::now());
        s.break_resume = None;
        s.audience_sound = None;
        s.gain = 1.;
        s.gain_at = None;
        self.seek
            .update(cx, |slider, cx| slider.set_intermission(None, cx));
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
        if s.sleep_paused {
            return;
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
        if s.pending_duration_break
            && !s.is_episode
            && !s.break_dismissed
            && s.at.is_none()
            && !s.in_break()
            && state.duration.is_finite()
            && state.duration > 0.
        {
            s.pending_duration_break = false;
            s.movie_duration = state.duration;
            let start = if s.break_seek_guard.pending_duration {
                s.section_start
            } else {
                state.position.max(0.)
            };
            let at = cinema::intermission(&self.chapters, state.duration, start, &s.options);
            s.at = at;
            s.break_seek_guard.pending_duration = false;
            if at.is_none() {
                s.break_seek_guard = BreakSeekGuard::default();
            }
            self.seek
                .update(cx, |slider, cx| slider.set_intermission(at, cx));
        }
        if !s.pending_duration_break {
            s.break_seek_guard.pending_duration = false;
        }
        if let Some(required_seq) = s.break_seek_guard.awaiting_seek_seq
            && ((s.at.is_none() && !s.pending_duration_break)
                || state.seek_seq >= required_seq
                || state.ended)
        {
            s.break_seek_guard.awaiting_seek_seq = None;
        }
        if s.at.is_none() && !s.pending_duration_break {
            s.break_seek_guard = BreakSeekGuard::default();
        }
        let pending_transcode_load = matches!(s.break_seek_guard.crossing_origin, Some((_, None)))
            && (!state.duration.is_finite()
                || state.duration <= 0.
                || state.buffering
                || state.error.is_some());
        if s.break_seek_guard.is_active() || pending_transcode_load {
            // Retire any completed seek-bound fields even while another guard
            // (`awaiting_deferred_seek` / `awaiting_transcode_replace`) keeps the
            // break unarmed, so a subsequent seek cannot inherit a stale origin.
            if let Some(seq) = s.break_seek_guard.suppress_crossing_until_seq
                && state.seek_seq >= seq
            {
                s.break_seek_guard.suppress_crossing_until_seq = None;
            }
            if let Some((_, Some(seq))) = s.break_seek_guard.crossing_origin
                && state.seek_seq >= seq
            {
                s.break_seek_guard.crossing_origin = None;
            }
            // Hold intermission evaluation and audio gain unarmed until all in-flight
            // seeks (or a queued transcode replacement) have completed in the player.
            if s.gain < 1. {
                s.gain = 1.;
                s.gain_at = None;
                let volume = self.effective_volume(cx);
                if let Some(p) = &self.engine {
                    p.volume(volume);
                }
            }
            return;
        }
        // Evaluate suppression and crossing origin BEFORE retiring them once
        // `state.seek_seq` reaches their target sequence (or once a replacement
        // transcode stream publishes a confirmed non-preload snapshot).
        let suppress_crossing = s.break_seek_guard.suppress_crossing_until_seq.is_some();
        if let Some(seq) = s.break_seek_guard.suppress_crossing_until_seq
            && state.seek_seq >= seq
        {
            s.break_seek_guard.suppress_crossing_until_seq = None;
        }
        let crossing_origin = s.break_seek_guard.crossing_origin.map(|(pos, _)| pos);
        if let Some((_, seq)) = s.break_seek_guard.crossing_origin
            && seq.is_none_or(|seq| state.seek_seq >= seq)
        {
            s.break_seek_guard.crossing_origin = None;
        }
        if let Some(at) = s.at {
            let left = at - state.position;
            if left <= 0. {
                s.at = None;
                s.break_dismissed = true;
                self.seek.update(cx, |s, cx| s.set_intermission(None, cx));
                let prev_pos = crossing_origin.unwrap_or(self.state.position);
                if left >= -3.0
                    && prev_pos < at
                    && !suppress_crossing
                    && !state.ended
                    && state.error.is_none()
                    && self
                        .last_seek
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
                {
                    s.break_start = Some(Instant::now());
                    s.intermission_entered_at = Some(at);
                    s.audience_sound = None;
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
                let effective = self.effective_volume(cx);
                if let Some(p) = &self.engine {
                    p.volume(effective);
                }
                cx.notify();
            }
        }
        let s = &mut self.screening;
        // Optional subtle mid-movie theatre audience ambience: at most 1 cue per
        // movie section (50/50 chance of 0 vs 1), never during pause, break, or fade.
        if s.options.audience_during_movie
            && !s.pre_show()
            && !s.in_break()
            && !s.hidden
            && !self.reel_muted
            && !state.paused
            && !state.buffering
            && !state.ended
            && s.gain >= 0.99
        {
            let duration = if state.duration.is_finite() && state.duration > 0. {
                state.duration
            } else {
                s.movie_duration
            };
            let section_end = s.at.unwrap_or(duration);
            if s.audience_cue == SectionAudience::Pending && section_end > s.section_start {
                let sample = uuid::Uuid::new_v4().as_u128();
                s.audience_cue =
                    match roll_section_audience_cue(s.section_start, section_end, sample) {
                        Some(pos) => SectionAudience::Scheduled(pos),
                        None => SectionAudience::Done,
                    };
            }
            if let SectionAudience::Scheduled(target) = s.audience_cue
                && state.position >= target
            {
                let recently_seeked = self
                    .last_seek
                    .is_some_and(|t| t.elapsed() <= Duration::from_secs(2));
                if !recently_seeked && state.position <= target + 15. {
                    let volume = self.volume.read(cx).value();
                    s.audience_sound = curtains::Sound::play_audience_cue(volume);
                }
                s.audience_cue = SectionAudience::Done;
            }
        } else if state.paused || state.buffering || state.ended || s.hidden {
            s.audience_sound = None;
        }
    }
}
impl Session {
    pub(super) fn programme_overlay(
        &self,
        corner_radius: f32,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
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
                        .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
                        .bg(black().opacity(veil_opacity)),
                );
            }
            let shimmer = if ui.reduced_motion { 0. } else { elapsed_secs };
            match s.options.background.as_str() {
                "curtains" => {
                    if let Some(resume) = &s.break_resume {
                        if resume.curtains {
                            layer = layer.child(curtains::reopen(
                                curtain_open,
                                curtain_light,
                                s.golden_curtains,
                                shimmer,
                            ));
                        } else if veil_opacity > 0.001 {
                            layer =
                                layer.child(
                                    div().absolute().inset_0().opacity(veil_opacity).child(
                                        curtains::stage(0., false, s.golden_curtains, shimmer),
                                    ),
                                );
                        }
                    } else {
                        layer = layer.child(curtains::stage(0., false, s.golden_curtains, shimmer));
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
                                .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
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
                return layer.when(corner_radius > 0., |el| {
                    el.child(watch.corner_mask(t.bg_shell, corner_radius))
                });
            }
            let resume_at = time(self.watch.state.position.max(0.0));
            let title_line = if self.watch.title.is_empty() {
                format!("Resumes at {resume_at}")
            } else {
                format!("{}  ·  Resumes at {resume_at}", self.watch.title)
            };
            let wt_intermission = self
                .watch_together_controls_playback()
                .then(|| self.watch_together.room.as_ref().map(|r| r.intermission))
                .flatten();
            let hint_line = match wt_intermission {
                Some(syncplay::IntermissionReady::ReadyWaitingForGroup { .. }) => {
                    "Resuming for the group…".into()
                }
                Some(_) => "Paused for the group — anyone can resume when ready".into(),
                None if s.options.minutes == 0 => "Resume whenever you’re ready".into(),
                None => format!("Auto-resumes after {} min", s.options.minutes),
            };
            let mut backdrop_layer = flavour::paint_break_layer(
                layer,
                s.break_theme,
                elapsed_secs,
                intro_opacity,
                ui.reduced_motion,
            );
            if corner_radius > 0. {
                backdrop_layer = backdrop_layer.child(watch.corner_mask(t.bg_shell, corner_radius));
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
                .border_color(if s.golden_curtains {
                    gpui::Hsla::from(gpui::rgb(0xf6c453)).opacity(0.38)
                } else {
                    white().opacity(0.14)
                })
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
                        .child(s.break_theme.eyebrow(s.golden_curtains)),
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
                .child(
                    div()
                        .font_family("Geist Mono")
                        .text_size(px(10.))
                        .text_color(if s.golden_curtains {
                            gpui::Hsla::from(gpui::rgb(0xfde68a)).opacity(0.78)
                        } else {
                            white().opacity(0.38)
                        })
                        .child(s.seat_stub.label()),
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
                        .map(|row| match wt_intermission {
                            Some(syncplay::IntermissionReady::ReadyWaitingForGroup { .. }) => row
                                .child(
                                    div().flex_1().child(
                                        HikButton::new("leave-group-break-ready", "Leave group")
                                            .full_width(true)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.leave_watch_together_group(cx);
                                            })),
                                    ),
                                )
                                .child(
                                    div().flex_1().child(
                                        HikButton::new("resume-anyway", "Resume for everyone")
                                            .variant(ButtonVariant::PrimaryCta)
                                            .full_width(true)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                let pos = v.watch.state.position;
                                                if let Some(room) = v.watch_together.room.as_mut() {
                                                    room.resume_from_intermission(pos);
                                                }
                                                cx.notify();
                                            })),
                                    ),
                                ),
                            Some(_) => row
                                .child(
                                    div().flex_1().child(
                                        HikButton::new("leave-group-break", "Leave group")
                                            .full_width(true)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.leave_watch_together_group(cx);
                                            })),
                                    ),
                                )
                                .child(
                                    div().flex_1().child(
                                        HikButton::new("intermission-ready", "Resume for everyone")
                                            .variant(ButtonVariant::PrimaryCta)
                                            .full_width(true)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                let pos = v.watch.state.position;
                                                if let Some(room) = v.watch_together.room.as_mut() {
                                                    room.resume_from_intermission(pos);
                                                }
                                                cx.notify();
                                            })),
                                    ),
                                ),
                            None => row
                                .child(
                                    div().flex_1().child(
                                        HikButton::new("leave-break", "Back")
                                            .full_width(true)
                                            .on_click(
                                                cx.listener(|v, _, w, cx| v.back_to_library(w, cx)),
                                            ),
                                    ),
                                )
                                .child(
                                    div().flex_1().child(
                                        HikButton::new("resume-feature", "Resume now")
                                            .variant(ButtonVariant::PrimaryCta)
                                            .full_width(true)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.watch.resume_feature(cx)
                                            })),
                                    ),
                                ),
                        }),
                );
            let q = s.trivia.current();
            let slots = s.trivia.choice_order();
            let correct_slot = s.trivia.correct_slot();
            let selected = s.trivia.selected;
            let mut choices_col = div().w_full().flex().flex_col().gap(px(6.));
            for (slot, &raw_idx) in slots.iter().enumerate() {
                let text = q.choices[raw_idx];
                let label = match selected {
                    Some(_) if slot == correct_slot => format!("✓  {text}"),
                    Some(pick) if pick == slot => format!("✗  {text}"),
                    _ => text.to_owned(),
                };
                let btn_id = match slot {
                    0 => "trivia-choice-0",
                    1 => "trivia-choice-1",
                    2 => "trivia-choice-2",
                    _ => "trivia-choice-3",
                };
                let mut btn = HikButton::new(btn_id, label)
                    .small(true)
                    .full_width(true)
                    .disabled(selected.is_some())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.watch.screening.trivia.choose(slot);
                        cx.notify();
                    }));
                if selected.is_some() && slot == correct_slot {
                    btn = btn.variant(ButtonVariant::PrimaryCta);
                }
                choices_col = choices_col.child(btn);
            }
            let score_badge = if s.trivia.answered > 0 {
                format!("SCORE  {}/{}", s.trivia.correct, s.trivia.answered)
            } else {
                "INTERMISSION QUIZ".to_owned()
            };
            let trivia_card = div()
                .debug_selector(|| "break-trivia-card".into())
                .w(px(348.))
                .max_w(gpui::relative(0.9))
                .opacity(intro_opacity)
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(10.))
                .rounded(px(18.))
                .bg(gpui::rgba(0x121118d4))
                .border_1()
                .border_color(if s.golden_curtains {
                    gpui::Hsla::from(gpui::rgb(0xf6c453)).opacity(0.38)
                } else {
                    white().opacity(0.14)
                })
                .shadow(t.float_shadows())
                .px(px(20.))
                .pt(px(18.))
                .pb(px(16.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::rgb(0xf6c453))
                                .child("🎬  MOVIE TRIVIA"),
                        )
                        .child(
                            div()
                                .font_family("Geist Mono")
                                .text_size(px(10.))
                                .text_color(white().opacity(0.55))
                                .child(score_badge),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .text_size(px(13.))
                        .line_height(px(18.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(white())
                        .child(q.prompt),
                )
                .child(choices_col)
                .when_some(selected, |el, pick| {
                    let prefix = if pick == correct_slot {
                        "✓ Correct! "
                    } else {
                        "Not quite — "
                    };
                    el.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(if pick == correct_slot {
                                        gpui::rgb(0x86efac).into()
                                    } else {
                                        white().opacity(0.76)
                                    })
                                    .child(format!("{prefix}{}", q.fact)),
                            )
                            .child(
                                HikButton::new("trivia-next", "Next question")
                                    .small(true)
                                    .full_width(true)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.watch.screening.trivia.next_question();
                                        cx.notify();
                                    })),
                            ),
                    )
                });
            let cards = div()
                .max_w(gpui::relative(0.94))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(16.))
                .child(card)
                .when(!self.shell.is_compact(), |el| el.child(trivia_card));
            return backdrop_layer.child(cards);
        }
        let compact = self.shell.is_compact();
        let prep_revealed = s.preparation_revealed(watch, w, cx);
        let preparing = s.phase == Phase::Finding
            || (s.phase == Phase::Preview
                && s.still.is_none()
                && s.lobby_slide.is_none()
                && s.end_card.is_none()
                && s.failed_trailer.is_none())
            || (s.phase == Phase::Opening && self.watch.image.is_none());
        let trailer_hud =
            s.phase == Phase::Preview && s.still.is_some() && s.failed_trailer.is_none();
        if let Some((ref failed, ref message)) = s.failed_trailer {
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
                        .child(message.clone()),
                );
            }
            let mut actions = Page::row().justify_end();
            actions = actions.child(
                HikButton::new("retry-trailer", "Retry trailer")
                    .small(compact)
                    .when(!recommend_skip, |b| b.variant(ButtonVariant::PrimaryCta))
                    .on_click(cx.listener(|v, _, w, cx| v.watch.retry_failed_trailer(w, cx))),
            );
            if s.queue
                .total(s.prep.requested_trailers)
                .is_none_or(|total| s.prep.trailer_index < total)
            {
                actions = actions.child(
                    HikButton::new("next-trailer", "Next trailer")
                        .small(compact)
                        .on_click(
                            cx.listener(|v, _, w, cx| v.watch.next_after_failed_trailer(w, cx)),
                        ),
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
                .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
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
                    div().absolute().left(px(18.)).top(px(15.)).child(
                        Transport::pill("exit-screening", "Back")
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
            let ui = HikUiState::snapshot(cx);
            let shimmer = if ui.reduced_motion {
                0.
            } else {
                s.started.map_or(0., |t| t.elapsed().as_secs_f32())
            };
            if s.options.fade {
                layer = layer
                    .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
                    .bg(black().opacity(1. - p));
            } else {
                layer = layer.child(curtains::stage(
                    p,
                    s.options.branding,
                    s.golden_curtains,
                    shimmer,
                ));
                if s.golden_curtains
                    && !ui.reduced_motion
                    && w.is_visible()
                    && !hik_gpui::backend::system::resident(cx)
                {
                    w.request_animation_frame();
                }
            }
            if !s.options.fade && corner_radius > 0. {
                layer = layer.child(watch.corner_mask(ui.theme.bg_shell, corner_radius));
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
            layer = layer
                .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
                .bg(black());
            if let Some(i) = &s.still {
                let trailer_controls = visible
                    || self.media.open()
                    || s.buffering
                    || watch.seek.read(cx).dragging()
                    || watch.volume.read(cx).dragging();
                layer = layer
                    .child(surround::contained_video(i.clone(), corner_radius, s.fade))
                    .when(watch.glow != Glow::Off, |el| {
                        el.child(watch.frame_glow(
                            s.frame_aspect,
                            s.active_aspect,
                            s.preview_light().unwrap(),
                            corner_radius,
                        ))
                    })
                    .child(
                        div()
                            .debug_selector(|| "trailer-click-surface".into())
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
                    );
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
                    let trailer_entry = s.current_trailer.as_ref().map(|tr| {
                        crate::watchlist::WatchlistEntry::from_trailer(tr.title.clone(), tr.tmdb)
                            .with_meta(tr.year, tr.poster.clone())
                    });
                    let mut skip_pills = div().flex().items_center().gap(px(8.)).flex_none();
                    if let Some(entry) = trailer_entry {
                        let saved = self.watchlist.contains_entry(&entry);
                        let label = if saved { "In watchlist" } else { "+ Watchlist" };
                        skip_pills =
                            skip_pills.child(Transport::pill("trailer-watchlist", label).on_click(
                                cx.listener(move |v, _, _, cx| {
                                    v.toggle_watchlist_entry(entry.clone(), cx);
                                }),
                            ));
                    }
                    let skip_pills = skip_pills
                        .child(Transport::pill("skip-trailer", "Skip trailer").on_click(
                            cx.listener(|v, _, w, cx| v.watch.skip_programme(false, w, cx)),
                        ))
                        .child(Transport::pill("skip-feature", "Skip to feature").on_click(
                            cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx)),
                        ));
                    layer = layer
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
                                .bg(black().opacity(if s.paused { 0.22 } else { 0.05 })),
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
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(if compact { 66. } else { 118. }))
                                .when(corner_radius > 0., |el| el.rounded_b(px(corner_radius)))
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
                            .children(self.watch_together_hud_badge())
                            .child(skip_pills);
                        layer = layer.child(
                            div()
                                .absolute()
                                .top(px(15.))
                                .left(px(inset))
                                .right(px(inset))
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .child(header),
                        );
                    } else {
                        layer = layer.child(
                            div()
                                .absolute()
                                .bottom(px(72.))
                                .right(px(inset))
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .child(skip_pills),
                        );
                    }
                    if s.buffering && !s.paused {
                        layer = layer.child(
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
                                        .child(HikSpinner::new("buffer", "Buffering trailer"))
                                        .child("Buffering…"),
                                ),
                        );
                    }
                    layer = layer.child(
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
            } else if let Some(ref card) = s.end_card {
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
                let end_box = render_trailer_end_card(
                    TrailerEndCardView {
                        id: "trailer-end-card",
                        watchlist_id: "end-card-watchlist",
                        next_id: "end-card-next",
                        next_label: "Next",
                        title: card.title.clone(),
                        year: card.year,
                        poster: card.poster.clone(),
                        saved,
                        hovered: card.hovered,
                        remaining: 1. - (card.elapsed / dur),
                        golden: s.golden_curtains,
                        compact,
                        single_movie: false,
                    },
                    t,
                    cx.listener(|v, over: &bool, _, _| {
                        if let Some(c) = &mut v.watch.screening.end_card {
                            c.hovered = *over;
                            c.last_tick = Instant::now();
                        }
                    }),
                    cx.listener(move |v, _, _, cx| {
                        v.toggle_watchlist_entry(entry.clone(), cx);
                    }),
                    cx.listener(|v, _, w, cx| {
                        v.watch.skip_programme(false, w, cx);
                    }),
                );
                layer = layer.child(end_box);
                controls = controls.child(
                    Transport::pill("skip-feature", "Skip to feature")
                        .on_click(cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx))),
                );
            } else if let Some((started, slide_idx)) = s.lobby_slide {
                let ui = HikUiState::snapshot(cx);
                layer = layer.child(flavour::lobby_slide_overlay(
                    slide_idx,
                    started.elapsed().as_secs_f32(),
                    s.golden_curtains,
                    ui.reduced_motion,
                    corner_radius,
                ));
                if !ui.reduced_motion && w.is_visible() && !hik_gpui::backend::system::resident(cx)
                {
                    w.request_animation_frame();
                }
                controls =
                    controls
                        .child(Transport::pill("skip-slide", "Next").on_click(
                            cx.listener(|v, _, w, cx| v.watch.skip_programme(false, w, cx)),
                        ))
                        .child(Transport::pill("skip-feature", "Skip to feature").on_click(
                            cx.listener(|v, _, w, cx| v.watch.skip_programme(true, w, cx)),
                        ));
            } else {
                layer = layer.child(preparation::quiet_preparation_center(
                    prep_revealed.then(|| s.preparation_status(watch)),
                    compact,
                ));
                if s.phase == Phase::Preview {
                    controls =
                        controls.child(Transport::pill("skip-trailer", "Skip trailer").on_click(
                            cx.listener(|v, _, w, cx| v.watch.skip_programme(false, w, cx)),
                        ));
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
                    div().absolute().left(px(18.)).top(px(15.)).child(
                        Transport::pill("exit-screening", "Back")
                            .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                    ),
                    cx,
                ));
            }
        }
        if let Some(started) = s.ticket_rip_started {
            let ui = HikUiState::snapshot(cx);
            let elapsed = started.elapsed().as_secs_f32();
            let st = flavour::eval_ticket_rip(s.ticket_rip_style, elapsed, ui.reduced_motion);
            if !st.done && st.card_opacity > 0.005 {
                let preview = self.tickets.rip_preview(
                    &self.watch.title,
                    s.cinema_number(),
                    &s.seat_code(),
                    s.golden_curtains,
                );
                layer = layer.child(crate::tickets::rip_overlay(preview, st, ui.reduced_motion));
                if !ui.reduced_motion && w.is_visible() && !hik_gpui::backend::system::resident(cx)
                {
                    w.request_animation_frame();
                }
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
    pub(super) fn screening_notice(
        &self,
        corner_radius: f32,
        w: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let s = &self.watch.screening;
        if s.pre_show() || s.in_break() {
            return None;
        }
        // Episodes have no scheduled break and leave the shared gain at zero.
        let armed_at = s.intermission_mark();
        let changeover =
            armed_at.and_then(|at| flavour::reel_changeover_mark(at - self.watch.state.position));
        if armed_at.is_some() && s.gain < 1. {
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
                    .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
                    .bg(black().opacity(1. - live_gain as f32))
                    .children(changeover),
            );
        }
        if let Some(mark) = changeover {
            return Some(mark);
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
        if let Some(at) = armed_at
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
                                    v.watch.dismiss_intermission(cx);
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
                    assert!(v.screening_notice(0., w, cx).is_none());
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
                assert!(v.screening_notice(0., w, cx).is_some());
                v.watch.screening.at = None;
                assert!(v.screening_notice(0., w, cx).is_none());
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
                watch.screening.queue = trailers::Queue::fixture([Err("No trailers".into())]);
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
                assert!(v.screening_notice(0., w, cx).is_some());
                v.watch.screening.options.warning = false;
                assert!(v.screening_notice(0., w, cx).is_none());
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
                v.watch.screening.prep.requested_trailers = 2;
                v.watch.screening.queue =
                    trailers::Queue::fixture([Ok(trailers::Trailer::fixture("Next Trailer"))]);
                v.watch.screening.failed_trailer = Some((
                    trailers::Trailer::fixture("Broken Trailer"),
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

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn subtitles_reappear_after_ice_cream_break_and_curtain_reopen(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(16, 9))
                ])));
                v.watch.screening.options.background = "curtains".into();
                v.watch.screening.golden_curtains = true;
                v.watch.screening.at = Some(1800.);
                v.watch.state.position = 1799.5;
                v.watch.state.tracks = Arc::new(player::Tracks {
                    loaded: true,
                    boxed: true,
                    text: "Line before ice cream break".into(),
                    ..Default::default()
                });
                cx.notify();
            });
        });
        draw(cx);
        assert!(cx.debug_bounds("subtitle-caption").is_some());

        cx.update(|_, app| {
            view.update(app, |v, cx| {
                let state = Snapshot {
                    position: 1800.2,
                    tracks: Arc::clone(&v.watch.state.tracks),
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                v.watch.state = state;
                assert!(v.watch.screening.in_break());
                cx.notify();
            });
        });
        draw(cx);
        assert!(cx.debug_bounds("subtitle-caption").is_none());

        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.resume_feature(cx);
                if let Some(resume) = &mut v.watch.screening.break_resume {
                    resume.started = Instant::now() - Duration::from_secs(3);
                }
                let state = Snapshot {
                    position: v.watch.state.position,
                    tracks: Arc::clone(&v.watch.state.tracks),
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                assert!(!v.watch.screening.in_break());
            });
        });
        draw(cx);
        assert!(
            cx.debug_bounds("subtitle-caption").is_some(),
            "subtitle caption should reappear immediately after break resume"
        );

        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.state.tracks = Arc::new(player::Tracks {
                    loaded: true,
                    boxed: true,
                    text: "Line after ice cream break".into(),
                    ..Default::default()
                });
                cx.notify();
            });
        });
        draw(cx);
        assert!(cx.debug_bounds("subtitle-caption").is_some());
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn all_break_themes_and_ticket_rip_render_cleanly(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);

        // Every ticket rip style renders cleanly at screening start and clears after TICKET_RIP_DURATION.
        for style in crate::tickets::TicketRipStyle::ALL {
            cx.update(|_, app| {
                view.update(app, |v, cx| {
                    v.page = PageId::Player;
                    v.watch.title = "Interstellar".into();
                    v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                        image::Frame::new(image::RgbaImage::new(16, 9))
                    ])));
                    v.watch.screening.phase = Phase::Opening;
                    v.watch.screening.golden_curtains =
                        style == crate::tickets::TicketRipStyle::HingeTear;
                    v.watch.screening.seat_stub = flavour::SeatStub::from_roll(0, true);
                    v.watch.screening.ticket_rip_style = style;
                    v.watch.screening.ticket_rip_started =
                        Some(Instant::now() - Duration::from_millis(800));
                    cx.notify();
                });
            });
            draw(cx);
            assert!(
                cx.debug_bounds("cinema-ticket-rip").is_some(),
                "missing ticket rip for {style:?}"
            );
        }

        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.screening.ticket_rip_started =
                    Some(Instant::now() - Duration::from_secs(4));
                cx.notify();
            });
        });
        draw(cx);
        assert!(cx.debug_bounds("cinema-ticket-rip").is_none());

        // Every Ice Cream Break theme renders cleanly over curtains without panics.
        for theme in flavour::BreakTheme::ALL {
            cx.update(|_, app| {
                view.update(app, |v, cx| {
                    v.watch.screening.phase = Phase::Feature;
                    v.watch.screening.break_start = Some(Instant::now() - Duration::from_secs(5));
                    v.watch.screening.break_theme = theme;
                    v.watch.screening.options.background = "curtains".into();
                    cx.notify();
                });
            });
            draw(cx);
            assert!(cx.debug_bounds("resume-feature").is_some(), "{theme:?}");
            assert!(cx.debug_bounds("break-trivia-card").is_some(), "{theme:?}");
        }

        // Clicking an answer updates score and reveals the Next question button.
        let correct_slot = view.read_with(cx, |v, _| v.watch.screening.trivia.correct_slot());
        let choice_id = match correct_slot {
            0 => "trivia-choice-0",
            1 => "trivia-choice-1",
            2 => "trivia-choice-2",
            _ => "trivia-choice-3",
        };
        let choice_center = cx.debug_bounds(choice_id).unwrap().center();
        cx.simulate_click(choice_center, Default::default());
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| (
                v.watch.screening.trivia.answered,
                v.watch.screening.trivia.correct
            )),
            (1, 1)
        );
        let next_btn = cx.debug_bounds("trivia-next").unwrap().center();
        cx.simulate_click(next_btn, Default::default());
        draw(cx);
        assert!(view.read_with(cx, |v, _| v.watch.screening.trivia.selected.is_none()));

        // Mid-movie section audience roll is an exact 50/50 of 0 vs 1 cue within safe bounds.
        let mut hits = 0usize;
        for sample in 0u128..200 {
            if let Some(pos) = roll_section_audience_cue(0., 5400., sample) {
                hits += 1;
                assert!((300.0..=5040.0).contains(&pos), "pos={pos}");
            }
        }
        assert_eq!(hits, 100);
        assert!(roll_section_audience_cue(0., 20., 1).is_none());
        let second_half = roll_section_audience_cue(4500., 9000., 5001).unwrap();
        assert!((4800.0..=8640.0).contains(&second_half));

        // Works even without an intermission (`at = None`) and resets cleanly after a break.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.screening.options.audience_during_movie = true;
                v.watch.screening.phase = Phase::Feature;
                v.watch.screening.break_start = None;
                v.watch.screening.break_resume = None;
                v.watch.screening.at = None;
                v.watch.screening.gain = 1.;
                v.watch.screening.section_start = 0.;
                v.watch.screening.movie_duration = 5400.;
                v.watch.screening.audience_cue = SectionAudience::Scheduled(1200.);
                v.watch
                    .volume
                    .update(cx, |vol, cx| vol.sync(0., 100., true, cx));
                let state = Snapshot {
                    position: 1201.,
                    duration: 5400.,
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                assert_eq!(v.watch.screening.audience_cue, SectionAudience::Done);
                // Rewinding never triggers a second cue in the same section.
                let rewound = Snapshot {
                    position: 1100.,
                    duration: 5400.,
                    ..Default::default()
                };
                v.watch.intermission_tick(&rewound, cx);
                assert_eq!(v.watch.screening.audience_cue, SectionAudience::Done);
                // Resuming from an Ice Cream Break opens a new section for a fresh 50/50 roll.
                v.watch.state.position = 4500.;
                v.watch.screening.break_start = Some(Instant::now());
                v.watch.resume_feature(cx);
                v.watch.finish_break_resume(cx);
                assert_eq!(v.watch.screening.section_start, 4500.);
                assert_eq!(v.watch.screening.audience_cue, SectionAudience::Pending);

                // Sleep timer pause blocks automatic intermission resume and curtain finish until explicit user resume.
                v.watch.screening.options.minutes = 5;
                v.watch.screening.break_start = Some(Instant::now() - Duration::from_secs(600));
                v.watch.screening.break_resume = None;
                v.watch.pause_for_sleep();
                v.watch.intermission_tick(&state, cx);
                assert!(v.watch.screening.break_start.is_some());
                assert!(v.watch.screening.break_resume.is_none());
                assert!(v.watch.screening.hidden);
                assert!(v.watch.screening.sleep_paused);

                v.watch.screening.break_start = None;
                v.watch.screening.break_resume = Some(BreakResume {
                    started: Instant::now() - Duration::from_secs(30),
                    elapsed_secs: 300.,
                    curtains: false,
                });
                v.watch.intermission_tick(&state, cx);
                assert!(v.watch.screening.break_resume.is_some());
                assert!(v.watch.screening.hidden);

                // Explicit user resume clears sleep_paused.
                v.watch.resume_feature(cx);
                assert!(!v.watch.screening.sleep_paused);
            });
        });
    }

    #[gpui::test]
    fn lazy_duration_break_schedules_once_and_never_rearms_after_skip(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                // Initial duration unknown (0.0): pending_duration_break fires once when duration arrives.
                v.watch.screening = Screening::default();
                v.watch.screening.options.breaks = true;
                v.watch.screening.options.threshold = 60;
                v.watch.screening.options.minutes = 0;
                v.watch.screening.pending_duration_break = true;
                v.watch.screening.movie_duration = 0.;
                v.watch.screening.at = None;
                let state = Snapshot {
                    position: 1.,
                    duration: 5400.,
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                assert!(!v.watch.screening.pending_duration_break);
                assert_eq!(v.watch.screening.movie_duration, 5400.);

                // Clicking "Skip break" dismisses the break for the screening's lifetime:
                // neither subsequent ticks nor SyncPlay reconnect alignment may re-arm it.
                v.watch.dismiss_intermission(cx);
                v.watch.intermission_tick(&state, cx);
                assert_eq!(v.watch.screening.intermission_mark(), None);
                v.watch.state.position = 0.;
                v.watch.state.duration = 0.;
                v.watch.align_screening_for_watch_together(cx);
                assert_eq!(v.watch.screening.intermission_mark(), None);

                // In a fresh non-dismissed screening, align_screening_for_watch_together
                // respects threshold=60, breaks=false, and episode exclusion.
                v.watch.screening = Screening::default();
                v.watch.screening.options.breaks = true;
                v.watch.screening.options.threshold = 60;
                v.watch.screening.options.minutes = 5;
                v.watch.screening.movie_duration = 5400.;
                v.watch.state.position = 0.;
                v.watch.state.duration = 0.;
                v.watch.align_screening_for_watch_together(cx);
                assert_eq!(v.watch.screening.options.minutes, 0);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                v.watch.screening.options.breaks = false;
                v.watch.align_screening_for_watch_together(cx);
                assert_eq!(v.watch.screening.intermission_mark(), None);

                v.watch.screening.options.breaks = true;
                v.watch.screening.is_episode = true;
                v.watch.align_screening_for_watch_together(cx);
                assert_eq!(v.watch.screening.intermission_mark(), None);
            });
        });
    }

    #[gpui::test]
    fn drift_seek_does_not_suppress_break_but_member_seek_does(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.screening = Screening::default();
                v.watch.screening.at = Some(2700.);
                v.watch.screening.gain = 1.;
                v.watch.state.position = 2699.2;
                v.watch.state.duration = 5400.;
                v.watch.last_seek = None;

                // Automatic drift seek does NOT set last_seek.
                v.seek_feature_locally_with_record(2702.0, false);
                assert!(v.watch.last_seek.is_none());

                // Crossing `at` within the widened [-3.0, 0.0] window enters break cleanly.
                let state = Snapshot {
                    position: 2702.0,
                    duration: 5400.,
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                assert!(v.watch.screening.in_break());
                assert_eq!(v.watch.screening.take_intermission_entered(), Some(2700.));

                // finish_break_immediately clears break with NO curtain reopen animation.
                v.watch.finish_break_immediately(cx);
                assert!(!v.watch.screening.in_break());
                assert!(!v.watch.screening.resuming_break());

                // With an in-flight drift seek (`seek_seq = 3`) from 2698.9s to 2702s,
                // libmpv reports 2702s on a held snapshot (`seek_seq = 2`) before playback
                // restarts (`seek_seq = 3`). Preserving `crossing_origin` ensures `2698.9 ->
                // 2702 @ old seq -> 2702 @ completed seq` still enters intermission cleanly.
                v.watch.screening = Screening::default();
                v.watch.screening.at = Some(2700.);
                v.watch.screening.gain = 1.;
                v.watch.state.seekable = true;
                v.watch.state.position = 2698.9;
                v.watch.state.duration = 5400.;
                v.watch.last_seek = None;
                v.watch.screening.arm_seek_seq_guard(3, Some(2698.9), false);
                assert_eq!(v.watch.screening.intermission_mark(), None);
                let held_2702 = Snapshot {
                    position: 2702.0,
                    duration: 5400.,
                    seek_seq: 2,
                    ..Default::default()
                };
                v.watch.intermission_tick(&held_2702, cx);
                v.watch.state = held_2702;
                assert!(!v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                let drifted = Snapshot {
                    position: 2702.0,
                    duration: 5400.,
                    seek_seq: 3,
                    ..Default::default()
                };
                v.watch.intermission_tick(&drifted, cx);
                assert!(v.watch.screening.in_break());
                assert_eq!(v.watch.screening.take_intermission_entered(), Some(2700.));
                v.watch.finish_break_immediately(cx);

                // A slow (>6s) explicit member seek must keep both `awaiting_seek_seq`
                // and suppression active across stale snapshots (both below-mark and
                // above-mark) until `seek_seq` actually completes:
                // (a) slow explicit seek 2698.9s -> 2702s dismisses without entering;
                // (b) slow rewind 3000s -> 0s keeps the recalculated 2700s break intact
                //     across stale 3000s snapshots until seq 5 completes at 0s.
                v.watch.screening = Screening::default();
                v.watch.screening.at = Some(2700.);
                v.watch.screening.gain = 1.;
                v.watch.state.seekable = true;
                v.watch.state.position = 2698.9;
                v.watch.state.duration = 5400.;
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(7));
                v.watch.screening.arm_seek_seq_guard(4, None, true);
                let stale_below_mark = Snapshot {
                    position: 2698.9,
                    duration: 5400.,
                    seek_seq: 2,
                    ..Default::default()
                };
                v.watch.intermission_tick(&stale_below_mark, cx);
                v.watch.state = stale_below_mark;
                assert_eq!(
                    v.watch.screening.break_seek_guard.awaiting_seek_seq,
                    Some(4)
                );
                assert_eq!(
                    v.watch
                        .screening
                        .break_seek_guard
                        .suppress_crossing_until_seq,
                    Some(4)
                );
                let slow_member = Snapshot {
                    position: 2702.0,
                    duration: 5400.,
                    seek_seq: 4,
                    ..Default::default()
                };
                v.watch.intermission_tick(&slow_member, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                assert_eq!(v.watch.screening.break_seek_guard.awaiting_seek_seq, None);
                assert_eq!(
                    v.watch
                        .screening
                        .break_seek_guard
                        .suppress_crossing_until_seq,
                    None
                );

                // (b) Slow rewind from 3000s -> 0s (seq 5): stale above-mark 3000s snapshot
                // after >6s must NOT dismiss the recalculated 2700s break before seq 5 lands.
                v.watch.screening = Screening::default();
                v.watch.screening.at = Some(2700.);
                v.watch.screening.gain = 1.;
                v.watch.state.seekable = true;
                v.watch.state.position = 3000.0;
                v.watch.state.duration = 5400.;
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(7));
                v.watch.screening.arm_seek_seq_guard(5, None, true);
                let stale_above_mark = Snapshot {
                    position: 3000.0,
                    duration: 5400.,
                    seek_seq: 2,
                    ..Default::default()
                };
                v.watch.intermission_tick(&stale_above_mark, cx);
                v.watch.state = stale_above_mark;
                assert!(!v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                assert_eq!(
                    v.watch.screening.break_seek_guard.awaiting_seek_seq,
                    Some(5)
                );
                let rewound = Snapshot {
                    position: 0.0,
                    duration: 5400.,
                    seek_seq: 5,
                    ..Default::default()
                };
                v.watch.intermission_tick(&rewound, cx);
                v.watch.state = rewound;
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // (c) Completing a seek while another guard flag (`awaiting_deferred_seek`)
                // still holds the break unarmed must retire that seek's `crossing_origin`
                // so a later automatic seek from the settled position does not inherit
                // the pre-seek origin.
                v.watch.screening = Screening::default();
                v.watch.screening.at = Some(2700.);
                v.watch.screening.gain = 1.;
                v.watch.state.seekable = true;
                v.watch.state.position = 3000.0;
                v.watch.state.duration = 5400.;
                v.watch.last_seek = None;
                v.watch.screening.arm_seek_seq_guard(1, Some(3000.0), false);
                v.watch.screening.break_seek_guard.awaiting_deferred_seek = true;
                let settled_before_mark = Snapshot {
                    position: 2690.0,
                    duration: 5400.,
                    seek_seq: 1,
                    ..Default::default()
                };
                v.watch.intermission_tick(&settled_before_mark, cx);
                v.watch.state = settled_before_mark;
                assert_eq!(v.watch.screening.crossing_origin_pos(), None);
                v.watch.screening.clear_deferred_break_guard();
                v.watch.screening.arm_seek_seq_guard(2, Some(2690.0), false);
                assert_eq!(v.watch.screening.crossing_origin_pos(), Some(2690.0));
                let cross_after_settle = Snapshot {
                    position: 2702.0,
                    duration: 5400.,
                    seek_seq: 2,
                    ..Default::default()
                };
                v.watch.intermission_tick(&cross_after_settle, cx);
                assert!(v.watch.screening.in_break());
                assert_eq!(v.watch.screening.take_intermission_entered(), Some(2700.));
                v.watch.finish_break_immediately(cx);

                // Explicit member seek sets last_seek and suppresses crossing `at`.
                v.watch.screening.at = Some(2700.);
                v.watch.state.position = 2699.2;
                v.watch.last_seek = Some(Instant::now());
                v.watch.intermission_tick(&state, cx);
                assert!(!v.watch.screening.in_break());
                assert_eq!(v.watch.screening.intermission_mark(), None);
            });
        });
    }

    #[gpui::test]
    fn finish_pre_show_immediately_and_effective_volume_reel_mute(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.watch.screening.phase = Phase::Preview;
                assert!(v.watch.screening.pre_show());
                assert!(v.watch.screening.has_trailers());
                v.watch.finish_pre_show_immediately(w, cx);
                assert!(!v.watch.screening.pre_show());
                assert!(!v.watch.screening.has_trailers());
                // Idempotent no-op once already in Phase::Feature.
                v.watch.finish_pre_show_immediately(w, cx);
                assert!(!v.watch.screening.pre_show());

                v.watch
                    .volume
                    .update(cx, |vol, cx| vol.sync(80., 100., true, cx));
                assert_eq!(v.watch.effective_volume(cx), 80.);
                v.watch.set_reel_muted(true, cx);
                assert_eq!(v.watch.effective_volume(cx), 0.);
                v.watch.set_reel_muted(false, cx);
                assert_eq!(v.watch.effective_volume(cx), 80.);
            });
        });
    }

    #[gpui::test]
    fn seamless_stream_replacement_preserves_dismissed_break(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let (server, worker) = crate::jellyfin::syncplay::mock_room_server(1);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                let options = crate::cinema::Options {
                    breaks: true,
                    threshold: 60,
                    ..Default::default()
                };
                let mut movie = crate::jellyfin::Movie::parse(
                    &serde_json::json!({
                        "Id": "film-1",
                        "Name": "Long Film",
                        "RunTimeTicks": 54_000_000_000_u64,
                    }),
                    &server.id,
                )
                .unwrap();
                v.prepare_screening(
                    server.clone(),
                    movie.clone(),
                    None,
                    options.clone(),
                    ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: false,
                        preserved_crossing: None,
                    },
                    cx,
                );
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // User clicks "Skip break" before a seamless quality switch / transcode seek.
                v.watch.dismiss_intermission(cx);
                assert!(v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);

                // Also verify that a seamless replacement preserves TrailerHold::ReadyWaitingForGroup.
                let (socket, _tx) = crate::jellyfin::socket::SyncSocket::test_channel();
                let group = crate::jellyfin::syncplay::SyncPlayGroup {
                    group_id: "g1".into(),
                    group_name: "Movie Night".into(),
                    state: crate::jellyfin::syncplay::GroupState::Paused,
                    participants: vec!["Alex".into()],
                    last_updated_at: None,
                };
                let mut room = syncplay::WatchTogether::connect(server.clone(), group, socket);
                room.playing_item_id = Some("film-1".into());
                room.trailer_hold = syncplay::TrailerHold::ReadyWaitingForGroup;
                v.watch_together.room = Some(room);

                let preserved = v.watch.screening.is_break_dismissed();
                movie.resume = 1200.;
                v.prepare_screening(
                    server.clone(),
                    movie.clone(),
                    None,
                    options.clone(),
                    ScreeningStart::Feature {
                        preserve_break_dismissed: preserved,
                        seamless_switch: true,
                        preserved_crossing: None,
                    },
                    cx,
                );
                assert!(v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().trailer_hold,
                    syncplay::TrailerHold::ReadyWaitingForGroup
                );
                v.watch_together.room = None;

                // Neither subsequent ticks nor SyncPlay reconnect alignment re-arms the dismissed break.
                let state = Snapshot {
                    position: 1205.,
                    duration: 5400.,
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
                v.watch.align_screening_for_watch_together(cx);
                assert_eq!(v.watch.screening.intermission_mark(), None);

                // Automatic transcode alignment (`PlayAt` from 2698.9s -> 2702s on a
                // non-seekable transcode) preserves break-crossing intent through
                // seamless replacement, holds across preload snapshots (both duration==0
                // and progressive 0s/buffering), and enters intermission once the
                // replacement stream confirms 2702s.
                movie.resume = 2702.;
                v.watch.state = Snapshot::default();
                v.watch.last_seek = None;
                v.prepare_screening(
                    server.clone(),
                    movie.clone(),
                    None,
                    options.clone(),
                    ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                assert_eq!(v.watch.screening.intermission_mark(), None);
                let preload_zero_dur = Snapshot {
                    position: 2702.,
                    duration: 0.,
                    buffering: true,
                    ..Default::default()
                };
                v.watch.intermission_tick(&preload_zero_dur, cx);
                v.watch.state = preload_zero_dur;
                assert!(!v.watch.screening.in_break());
                assert_eq!(v.watch.screening.crossing_origin_pos(), Some(2698.9));
                let preload_progressive = Snapshot {
                    position: 2702.,
                    duration: 5400.,
                    buffering: true,
                    ..Default::default()
                };
                v.watch.intermission_tick(&preload_progressive, cx);
                v.watch.state = preload_progressive;
                assert!(!v.watch.screening.in_break());
                assert_eq!(v.watch.screening.crossing_origin_pos(), Some(2698.9));
                assert_eq!(v.watch.screening.pending_replacement_target(), Some(2702.));
                // If replacement startup fails before rendering (player sets error and
                // clears buffering), the error snapshot must NOT confirm the crossing or
                // enter intermission.
                let failed_startup = Snapshot {
                    position: 2702.,
                    duration: 5400.,
                    buffering: false,
                    error: Some("Cannot play this copy.".into()),
                    ..Default::default()
                };
                v.watch.intermission_tick(&failed_startup, cx);
                assert!(!v.watch.screening.in_break());
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.crossing_origin_pos(), Some(2698.9));
                let confirmed = Snapshot {
                    position: 2702.,
                    duration: 5400.,
                    ..Default::default()
                };
                v.watch.intermission_tick(&confirmed, cx);
                assert!(v.watch.screening.in_break());
                assert_eq!(v.watch.screening.take_intermission_entered(), Some(2700.));
                v.watch.finish_break_immediately(cx);

                // If PauseAt(2702.) arrives after replacement launch while the progressive
                // transcode is still preloading, upgrade_pending_seek_to_explicit dismisses
                // the preserved break so slow (>2s) FFmpeg startup never enters intermission.
                movie.resume = 2702.;
                v.watch.state = Snapshot {
                    position: 2702.,
                    duration: 0.,
                    buffering: true,
                    ..Default::default()
                };
                v.watch.last_seek = None;
                v.prepare_screening(
                    server,
                    movie,
                    None,
                    options,
                    ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                assert!(v.watch.upgrade_pending_seek_to_explicit(2702., cx));
                assert!(v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                let preload_prog = Snapshot {
                    position: 0.,
                    duration: 5400.,
                    buffering: true,
                    ..Default::default()
                };
                v.watch.intermission_tick(&preload_prog, cx);
                v.watch.state = preload_prog;
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(5));
                let late_paused = Snapshot {
                    position: 2702.,
                    duration: 5400.,
                    paused: true,
                    ..Default::default()
                };
                v.watch.intermission_tick(&late_paused, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.watch.screening.is_break_dismissed());
            });
        });
        let _ = worker.join();
    }
}
