//! One full-canvas shelf at a time. Wheel momentum cannot skip whole shelves.
use super::ui::{NEXT, PAUSE, PLAY, PREV, icon, meta};
use super::*;
use gpui::{Div, KeyDownEvent, ScrollDelta, ScrollEvent};
use hik_gpui::motion::Curve;
use std::time::Instant;

const UP: &[u8] = include_bytes!("../../../artwork/phosphor/caret-up.svg");
const DOWN: &[u8] = include_bytes!("../../../artwork/phosphor/caret-down.svg");
const THRESHOLD: f32 = 66.;
const SLIDE_MS: f32 = 315.;
const RELEASE_MS: f32 = 145.;
const SETTLE_MS: f32 = 175.;

#[derive(Clone, Copy)]
struct Slide {
    from: usize,
    at: Instant,
    initial: f32,
}
#[derive(Default)]
pub(super) struct Deck {
    pub(super) current: usize,
    pub(super) selection: [usize; ROWS.len()],
    slide: Option<Slide>,
    pull: f32,
    last: Option<Instant>,
    latched: bool,
    pub(super) hovered: Option<Position>,
    hover_job: Option<gpui::Task<()>>,
}
impl Deck {
    fn motion(&self, now: Instant) -> Option<(usize, f32, f32)> {
        let s = self.slide?;
        let progress = now.saturating_duration_since(s.at).as_secs_f32() * 1000. / SLIDE_MS;
        if progress >= 1. {
            return None;
        }
        let direction = self.current as f32 - s.from as f32;
        let offset = s.initial + (-direction - s.initial) * Curve::MaterialInOut.eval(progress);
        Some((s.from, offset, offset + direction))
    }
    fn nudge(&self, now: Instant) -> f32 {
        let Some(last) = self.last else {
            return 0.;
        };
        let dt = now.saturating_duration_since(last).as_secs_f32() * 1000.;
        let fade = ((dt - RELEASE_MS) / SETTLE_MS).clamp(0., 1.);
        -0.063 * (self.pull / THRESHOLD).clamp(-1., 1.) * (1. - Curve::EaseOut.eval(fade))
    }
    fn wheel(&mut self, pixels: f32, now: Instant, trackpad: bool) -> i32 {
        if pixels.abs() < 0.1 {
            return 0;
        }
        let released = self.last.is_none_or(|last| {
            now.saturating_duration_since(last) >= Duration::from_millis(RELEASE_MS as u64)
        });
        if released || self.pull.signum() != pixels.signum() && self.pull != 0. {
            self.pull = 0.;
            self.latched = false;
        }
        self.last = Some(now);
        if self.motion(now).is_some() || self.latched && trackpad {
            return 0;
        }
        self.pull = (self.pull + pixels).clamp(-THRESHOLD, THRESHOLD);
        if self.pull.abs() >= THRESHOLD {
            self.latched = true;
            return self.pull.signum() as i32;
        }
        0
    }
    fn step(&mut self, step: i32, now: Instant, reduced: bool) -> bool {
        let target = self
            .current
            .saturating_add_signed(step as isize)
            .min(ROWS.len() - 1);
        if target == self.current || self.motion(now).is_some() {
            return false;
        }
        self.slide = (!reduced).then_some(Slide {
            from: self.current,
            at: now,
            initial: self.nudge(now),
        });
        self.current = target;
        self.pull = 0.;
        self.hovered = None;
        self.hover_job = None;
        true
    }
}

impl Discovery {
    pub(super) fn hero_position(&self, row: usize) -> Option<Position> {
        let index = self.deck.selection[row];
        let shelf = self.rows.get(row)?;
        (!shelf.entries.is_empty())
            .then_some((row, index.min(shelf.entries.len().saturating_sub(1))))
    }
    pub(super) fn card_layout(&self) -> (usize, f32) {
        let inset = if self.width < 610. { 16. } else { 24. };
        let available = (self.width - 2. * inset).max(150.);
        let target = if self.grid() {
            154.
        } else {
            ((self.height - 300.) / 2.2).clamp(107., 159.)
        };
        let mut cols = (((available + 14.) / (target + 14.)).floor() as usize).max(1);
        if !self.grid() {
            // Reserve space for the toolbar, cue, title and two or three overview lines.
            let reserve = if self.height > 705. {
                385.
            } else if self.height > 600. {
                365.
            } else {
                317.
            };
            let max = ((self.height - reserve) / 1.43).clamp(105., 199.);
            cols = cols.max(((available + 14.) / (max + 14.)).ceil() as usize);
        }
        let width = ((available + 14.) / cols as f32 - 14.).floor();
        (cols, width)
    }
}

impl Session {
    pub(super) fn hover_discovery(&mut self, pos: Position, inside: bool, cx: &mut Context<Self>) {
        if self.discovery.grid() {
            if inside {
                self.preview_discovery(pos, cx);
            }
            return;
        }
        let d = &mut self.discovery;
        if !inside {
            if d.deck.hovered == Some(pos) {
                d.deck.hovered = None;
                d.deck.hover_job = None;
            }
            return;
        }
        if pos.0 != d.deck.current || d.deck.motion(Instant::now()).is_some() {
            return;
        }
        d.deck.hovered = Some(pos);
        let executor = cx.background_executor().clone();
        d.deck.hover_job = Some(cx.spawn(async move |this, cx| {
            executor.timer(Duration::from_millis(120)).await;
            let _ = this.update(cx, |v, cx| {
                if v.discovery.deck.hovered == Some(pos) && v.discovery.deck.current == pos.0 {
                    v.preview_discovery(pos, cx);
                }
            });
        }));
    }
    pub(super) fn change_shelf(&mut self, step: i32, cx: &mut Context<Self>) {
        if self.discovery.grid()
            || self.discovery.editing
            || self.page != PageId::Discovery
            || self.discovery.rows.len() != ROWS.len()
        {
            return;
        }
        if self.discovery.deck.step(
            step,
            Instant::now(),
            HikUiState::snapshot(cx).reduced_motion || self.preferences.snapshot().instant_shelves,
        ) {
            let current = self.discovery.deck.current;
            self.discovery.focused = self.discovery.hero_position(current);
            self.discovery.hovering = false;
            self.discovery_art(cx);
            cx.notify();
        }
    }
    fn shelf_wheel(&mut self, event: &ScrollEvent, w: &mut Window, cx: &mut Context<Self>) {
        if event.modifiers.control
            || self.discovery.editing
            || self.shell.overlays().top(cx).is_some()
        {
            return;
        }
        let delta = event.delta.pixel_delta(px(24.));
        if delta.y.abs() <= delta.x.abs() {
            return;
        }
        cx.stop_propagation();
        let step = self.discovery.deck.wheel(
            -delta.y.as_f32(),
            Instant::now(),
            matches!(event.delta, ScrollDelta::Pixels(_)),
        );
        if step != 0 {
            self.change_shelf(step, cx);
        }
        if !HikUiState::snapshot(cx).reduced_motion && !self.preferences.snapshot().instant_shelves
        {
            w.refresh();
        }
    }
    pub(crate) fn discovery_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reel.active() || self.discovery.showdown.is_some() {
            self.activity_keys(e, w, cx);
            return;
        }
        if self.discovery.grid()
            || self.discovery.editing
            || self.shell.overlays().top(cx).is_some()
            || self.discovery.search.focus_handle(cx).is_focused(w)
            || e.is_held
        {
            return;
        }
        let step = match e.keystroke.key.as_str() {
            "pageup" => -1,
            "pagedown" => 1,
            _ => return,
        };
        self.change_shelf(step, cx);
        cx.stop_propagation();
    }

    pub(super) fn discovery_deck(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let now = Instant::now();
        let reduced =
            HikUiState::snapshot(cx).reduced_motion || self.preferences.snapshot().instant_shelves;
        let motion = if reduced { None } else { d.deck.motion(now) };
        let nudge = if reduced { 0. } else { d.deck.nudge(now) };
        let mut root = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .text_color(gpui::white())
            .child(self.category_background(t, motion));
        if motion.is_some() || nudge.abs() > 0.0001 {
            let owner = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |_, cx| cx.notify());
            });
        }
        let mut offset = nudge;
        if let Some((from, outgoing, incoming)) = motion {
            root = root.child(self.category_panel(from, outgoing, t, cx));
            offset = incoming;
        }
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("categories")
                    .absolute()
                    .inset_0()
                    .on_scroll(cx.listener(Self::shelf_wheel))
                    .child(root.child(self.category_panel(d.deck.current, offset, t, cx))),
            )
            .children(self.warning(cx).map(|banner| {
                div()
                    .absolute()
                    .top(px(80.))
                    .left(px(22.))
                    .right(px(22.))
                    .child(banner)
            }))
    }
    fn category_background(&self, t: &HikTheme, motion: Option<(usize, f32, f32)>) -> Div {
        let d = &self.discovery;
        let radius = artwork::canvas_inner_radius(t, self.shell.is_compact());
        let image = |i| {
            d.hero_position(i)
                .and_then(|pos| d.entry(pos))
                .and_then(|e| d.image(e.banner()).or_else(|| d.image(e.poster())))
        };
        let previous = motion.and_then(|(from, _, _)| image(from));
        let opacity = if previous.is_some() {
            motion.map_or(1., |(_, _, incoming)| (1. - incoming.abs()).clamp(0., 1.))
        } else {
            1.
        };
        let dark = gpui::black();
        artwork::Backdrop::new(gpui::rgba(0x121219ff), radius)
            .previous(previous)
            .image(image(d.deck.current))
            .opacity(opacity)
            .scrim(artwork::Scrim::horizontal(
                dark.opacity(0.77),
                dark.opacity(0.04),
            ))
            .scrim(artwork::Scrim::bottom_up(
                dark.opacity(0.95),
                dark.opacity(0.04),
            ))
            .scrim(artwork::Scrim::top_down(
                dark.opacity(0.54),
                dark.opacity(0.),
            ))
            .render()
    }
    fn category_panel(&self, index: usize, offset: f32, t: &HikTheme, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let inset = if d.width < 610. { 16. } else { 24. };
        let short = d.height < 535.;
        let tiny = d.height < 365.;
        let panel = div()
            .absolute()
            .size_full()
            .top(gpui::relative(offset))
            .overflow_hidden();
        let Some(row) = d.rows.get(index) else {
            return panel;
        };
        let pos = d.hero_position(index);
        let entry = pos.and_then(|p| d.entry(p));
        let mut group = div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .px(px(inset))
            .pb(px(if short { 12. } else { 22. }))
            .gap(px(if short { 9. } else { 17. }));
        if let (Some(p), Some(e)) = (pos, entry)
            && !tiny
        {
            let credit = &e.item.credit;
            let mut copy = div()
                .when(short, |el| el.flex_1())
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .debug_selector(move || format!("title-{index}"))
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(gpui::white().opacity(0.86))
                        .child(meta(self, e)),
                )
                .child(
                    div()
                        .text_size(px(if short {
                            23.
                        } else if d.width < 680. {
                            29.
                        } else {
                            37.
                        }))
                        .line_height(px(if short { 29. } else { 44. }))
                        .font_weight(FontWeight::BOLD)
                        .truncate()
                        .child(credit.title.clone()),
                );
            if d.height > 600. && !credit.overview.is_empty() {
                copy = copy.child(
                    div()
                        .max_w(px(590.))
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .line_clamp(if d.height > 705. { 3 } else { 2 })
                        .child(credit.overview.clone()),
                );
            }
            let mut nav = div().flex().items_center().gap(px(6.));
            if !short {
                nav = nav.child(self.discovery_action(p, e, "feature-action", cx));
                if e.owned.is_some() && !credit.tv {
                    nav = nav.child(HikButton::new("feature-info", "Details").on_click(
                        cx.listener(move |v, _, w, cx| v.open_discovery_entry(p, false, w, cx)),
                    ));
                }
            }
            if row.entries.len() > 1 {
                let paused = d.paused;
                nav = nav.child(div().flex_1()).child(
                    icon("feature-prev", "Previous title", PREV)
                        .small(true)
                        .on_click(cx.listener(|v, _, _, cx| v.advance(-1, cx))),
                );
                if !HikUiState::snapshot(cx).reduced_motion
                    && !self.preferences.snapshot().disable_rotation
                {
                    nav = nav.child(
                        icon(
                            "feature-pause",
                            if paused {
                                "Resume rotation"
                            } else {
                                "Pause rotation"
                            },
                            if paused { PLAY } else { PAUSE },
                        )
                        .small(true)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.discovery.paused = !v.discovery.paused;
                            cx.notify();
                        })),
                    );
                }
                nav = nav.child(
                    icon("feature-next", "Next title", NEXT)
                        .small(true)
                        .on_click(cx.listener(|v, _, _, cx| v.advance(1, cx))),
                );
            }
            let hero = div()
                .id(("spotlight", index))
                .on_hover(cx.listener(|v, h: &bool, _, _| v.discovery.hovering = *h))
                .flex()
                .gap(px(10.))
                .when(!short, |el| el.flex_col())
                .when(short, |el| el.items_center())
                .child(copy)
                .child(nav);
            group = group.child(hero);
        }
        let shelf = self.discovery_row(index, row, t, cx);
        panel.child(
            div()
                .id(("shelf", index))
                .debug_selector(move || format!("shelf-{index}"))
                .size_full()
                .relative()
                .child(group.child(shelf)),
        )
    }
    pub(super) fn shelf_arrows(&self, index: usize, cx: &Context<Self>) -> Div {
        let prev = icon(format!("up-{index}"), "Previous category · Page Up", UP)
            .small(true)
            .disabled(index == 0)
            .on_click(cx.listener(|v, _, _, cx| v.change_shelf(-1, cx)));
        let next = icon(format!("down-{index}"), "Next category · Page Down", DOWN)
            .small(true)
            .disabled(index + 1 == ROWS.len())
            .on_click(cx.listener(|v, _, _, cx| v.change_shelf(1, cx)));
        div().flex().gap(px(5.)).child(prev).child(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resistance_slide_reversal_and_reduced_motion() {
        let mut deck = Deck::default();
        let now = Instant::now();
        assert_eq!(deck.wheel(24., now, true), 0);
        assert!(deck.nudge(now) < 0.);
        assert_eq!(deck.wheel(50., now, true), 1);
        assert!(deck.step(1, now, false));
        let middle = now + Duration::from_millis(155);
        let (_, outgoing, incoming) = deck.motion(middle).unwrap();
        assert!(outgoing < 0. && incoming > 0.);
        assert_eq!(deck.wheel(100., middle, true), 0);
        let settled = now + Duration::from_millis(600);
        assert!(deck.motion(settled).is_none());
        assert_eq!(deck.wheel(-90., settled, true), -1);
        assert!(deck.step(-1, settled, true));
        assert!(deck.motion(settled).is_none());
        assert!(!deck.step(-1, settled, true));
    }
}
