//! One full-canvas shelf at a time. Wheel momentum cannot skip whole shelves.
use super::ui::{NEXT, PAUSE, PLAY, PREV, icon, meta};
use super::*;
use gpui::{Div, KeyDownEvent, ScrollDelta, ScrollEvent};
use hik_gpui::motion::Curve;
use std::time::Instant;

const UP: &[u8] = include_bytes!("../../../artwork/phosphor/caret-up.svg");
const DOWN: &[u8] = include_bytes!("../../../artwork/phosphor/caret-down.svg");
const THRESHOLD: f32 = 66.;
const SLIDE_MS: f32 = 380.;
const ROLL_MS: f32 = 360.;
const RELEASE_MS: f32 = 145.;
const SETTLE_MS: f32 = 175.;
pub(super) const CARD_GAP: f32 = 14.;
const STAGE_PAD_TOP: f32 = 8.;

#[derive(Clone, Copy)]
struct Slide {
    from: usize,
    at: Instant,
    initial: f32,
    queued: Option<i32>,
}

#[derive(Clone, Copy)]
pub(super) struct VerticalMotion {
    pub(super) from: usize,
    pub(super) direction: f32,
    pub(super) raw: f32,
    pub(super) outgoing: f32,
    pub(super) incoming: f32,
}

#[derive(Clone, Copy)]
struct HorizontalRoll {
    row: usize,
    from_pos: f32,
    to_pos: f32,
    at: Instant,
}

#[derive(Default)]
pub(super) struct Deck {
    pub(super) current: usize,
    pub(super) selection: [usize; ROWS.len()],
    slide: Option<Slide>,
    roll: Option<HorizontalRoll>,
    pull: f32,
    last: Option<Instant>,
    latched: bool,
    pull_x: f32,
    last_x: Option<Instant>,
    latched_x: bool,
    pub(super) hovered: Option<Position>,
    hover_job: Option<gpui::Task<()>>,
}

impl Deck {
    fn vertical(&self, now: Instant) -> Option<VerticalMotion> {
        let s = self.slide?;
        let raw = now.saturating_duration_since(s.at).as_secs_f32() * 1000. / SLIDE_MS;
        if raw >= 1. {
            return None;
        }
        let direction = (self.current as f32 - s.from as f32).signum();
        let eased = Curve::HikOut.eval(raw);
        let outgoing = s.initial + (-direction - s.initial) * eased;
        let incoming = direction * (1. - eased);
        Some(VerticalMotion {
            from: s.from,
            direction,
            raw,
            outgoing,
            incoming,
        })
    }

    fn motion(&self, now: Instant) -> Option<(usize, f32, f32)> {
        let m = self.vertical(now)?;
        Some((m.from, m.outgoing, m.incoming))
    }

    pub(super) fn roll_pos(
        &self,
        row: usize,
        settled_start: usize,
        now: Instant,
        reduced: bool,
    ) -> (f32, bool) {
        if reduced {
            return (settled_start as f32, false);
        }
        let Some(r) = self.roll.filter(|r| r.row == row) else {
            return (settled_start as f32, false);
        };
        let raw = now.saturating_duration_since(r.at).as_secs_f32() * 1000. / ROLL_MS;
        if raw >= 1. {
            return (settled_start as f32, false);
        }
        let pos = r.from_pos + (r.to_pos - r.from_pos) * Curve::HikOut.eval(raw);
        (pos, true)
    }

    pub(super) fn roll_span(&self, row: usize, now: Instant) -> Option<(usize, usize)> {
        let r = self.roll.filter(|r| r.row == row)?;
        let raw = now.saturating_duration_since(r.at).as_secs_f32() * 1000. / ROLL_MS;
        if raw >= 1. {
            return None;
        }
        let lo = r.from_pos.min(r.to_pos).floor().max(0.) as usize;
        let hi = r.from_pos.max(r.to_pos).ceil().max(0.) as usize;
        Some((lo, hi))
    }

    pub(super) fn start_roll(
        &mut self,
        row: usize,
        settled_start: usize,
        target: usize,
        now: Instant,
        reduced: bool,
    ) {
        let (current_pos, _) = self.roll_pos(row, settled_start, now, reduced);
        self.pull_x = 0.;
        if reduced || (current_pos - target as f32).abs() < 0.001 {
            self.roll = None;
        } else {
            self.roll = Some(HorizontalRoll {
                row,
                from_pos: current_pos,
                to_pos: target as f32,
                at: now,
            });
        }
        self.hovered = None;
        self.hover_job = None;
    }

    fn nudge(&self, now: Instant) -> f32 {
        let Some(last) = self.last else {
            return 0.;
        };
        let dt = now.saturating_duration_since(last).as_secs_f32() * 1000.;
        let fade = ((dt - RELEASE_MS) / SETTLE_MS).clamp(0., 1.);
        -0.063 * (self.pull / THRESHOLD).clamp(-1., 1.) * (1. - Curve::EaseOut.eval(fade))
    }

    fn horiz_nudge(&self, now: Instant) -> f32 {
        let Some(last) = self.last_x else {
            return 0.;
        };
        let dt = now.saturating_duration_since(last).as_secs_f32() * 1000.;
        let fade = ((dt - RELEASE_MS) / SETTLE_MS).clamp(0., 1.);
        -24. * (self.pull_x / THRESHOLD).clamp(-1., 1.) * (1. - Curve::EaseOut.eval(fade))
    }

    fn begin_gesture(&mut self) {
        self.last = None;
        self.latched = false;
        self.pull = 0.;
        self.last_x = None;
        self.latched_x = false;
        self.pull_x = 0.;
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
        let sliding = self.motion(now).is_some();
        if (trackpad && self.latched) || (!trackpad && sliding && !released) {
            return 0;
        }
        self.pull = (self.pull + pixels).clamp(-THRESHOLD, THRESHOLD);
        if self.pull.abs() >= THRESHOLD {
            self.latched = true;
            let direction = self.pull.signum() as i32;
            // A fresh swipe can finish before the previous slide settles.
            // Retain just one intent, never a backlog of momentum events.
            if sliding && let Some(slide) = &mut self.slide {
                slide.queued = Some(direction);
                self.pull = 0.;
                return 0;
            }
            return direction;
        }
        0
    }

    fn wheel_x(&mut self, pixels: f32, now: Instant, trackpad: bool) -> i32 {
        if pixels.abs() < 0.1 {
            return 0;
        }
        let released = self.last_x.is_none_or(|last| {
            now.saturating_duration_since(last) >= Duration::from_millis(RELEASE_MS as u64)
        });
        if released || self.pull_x.signum() != pixels.signum() && self.pull_x != 0. {
            self.pull_x = 0.;
            self.latched_x = false;
        }
        self.last_x = Some(now);
        if trackpad && self.latched_x {
            return 0;
        }
        self.pull_x = (self.pull_x + pixels).clamp(-THRESHOLD, THRESHOLD);
        if self.pull_x.abs() >= THRESHOLD {
            self.latched_x = true;
            let direction = self.pull_x.signum() as i32;
            self.pull_x = 0.;
            return direction;
        }
        0
    }

    fn take_queued(&mut self, now: Instant) -> Option<i32> {
        if self.motion(now).is_none() {
            self.slide.take()?.queued
        } else {
            None
        }
    }

    fn step(&mut self, step: i32, row_count: usize, now: Instant, reduced: bool) -> bool {
        if row_count == 0 {
            return false;
        }
        let target = self
            .current
            .saturating_add_signed(step as isize)
            .min(row_count - 1);
        if target == self.current || self.motion(now).is_some() {
            return false;
        }
        self.slide = (!reduced).then_some(Slide {
            from: self.current,
            at: now,
            initial: self.nudge(now),
            queued: None,
        });
        self.roll = None;
        self.current = target;
        self.pull = 0.;
        self.pull_x = 0.;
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

    pub(super) fn deck_inset(&self) -> f32 {
        if self.width < 610. { 16. } else { 24. }
    }

    pub(super) fn deck_peek(&self) -> f32 {
        if self.width >= 760. {
            28.
        } else if self.width >= 610. {
            18.
        } else {
            0.
        }
    }

    pub(super) fn card_layout(&self) -> (usize, f32) {
        let inset = self.deck_inset();
        let side = if self.grid() {
            inset
        } else {
            inset.max(self.deck_peek() + CARD_GAP)
        };
        let available = (self.width - 2. * side).max(150.);
        let target = if self.grid() {
            154.
        } else {
            ((self.height - 300.) / 2.2).clamp(107., 159.)
        };
        let mut cols = (((available + CARD_GAP) / (target + CARD_GAP)).floor() as usize).max(1);
        if !self.grid() {
            // Reserve space for the toolbar, cue, title and two or three overview lines.
            let reserve = if self.height > 705. {
                385.
            } else if self.height > 600. {
                365.
            } else {
                317.
            } + ui::CARD_FOOTER_HEIGHT;
            let max = ((self.height - reserve) / 1.5).clamp(105., 199.);
            cols = cols.max(((available + CARD_GAP) / (max + CARD_GAP)).ceil() as usize);
        }
        let width = ((available + CARD_GAP) / cols as f32 - CARD_GAP).floor();
        (cols, width)
    }

    /// Continuous pixel X coordinate of card `0` on a full-width horizontal shelf
    /// strip when positioned at fractional card start `pos`.
    ///
    /// - `pos == 0`: aligns card `0` with `deck_inset()` while leaving the next card's
    ///   tail peeking on the right edge.
    /// - middle pages: centers the visible page so both left and right neighbor cards
    ///   peek symmetrically in the margins.
    /// - settled final page (`!more`): aligns the last card with the right inset while
    ///   leaving the previous card peeking on the left.
    pub(super) fn shelf_strip_origin(&self, pos: f32, count: usize, more: bool) -> f32 {
        let inset = self.deck_inset();
        let (columns, width) = self.card_layout();
        let stride = width + CARD_GAP;
        let page_span = columns as f32 * width + columns.saturating_sub(1) as f32 * CARD_GAP;
        let max_start = count.saturating_sub(columns);
        let left_edge = inset;
        let center_edge = ((self.width - page_span) * 0.5).max(inset);
        let right_edge = (self.width - inset - page_span).max(inset);

        let base_x = if max_start == 0 {
            left_edge
        } else if max_start == 1 {
            let end_edge = if more { center_edge } else { right_edge };
            left_edge + (end_edge - left_edge) * pos.clamp(0., 1.)
        } else if pos <= 1. {
            left_edge + (center_edge - left_edge) * pos.clamp(0., 1.)
        } else if !more && pos >= (max_start - 1) as f32 {
            let t = (pos - (max_start - 1) as f32).clamp(0., 1.);
            center_edge + (right_edge - center_edge) * t
        } else {
            center_edge
        };
        base_x - pos * stride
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
        let (columns, _) = self.discovery.card_layout();
        let d = &mut self.discovery;
        if !inside {
            if d.deck.hovered == Some(pos) {
                d.deck.hovered = None;
                d.deck.hover_job = None;
            }
            return;
        }
        let now = Instant::now();
        if pos.0 != d.deck.current || d.deck.motion(now).is_some() {
            return;
        }
        // Ignore grazing the clipped neighbor card peeking at the canvas edge.
        if let Some(row) = d.rows.get(pos.0) {
            let start = row.start.min(row.entries.len().saturating_sub(columns));
            if pos.1 < start || pos.1 >= start + columns {
                return;
            }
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

    pub(super) fn roll_shelf_to(
        &mut self,
        index: usize,
        target: usize,
        preview_target: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (columns, _) = self.discovery.card_layout();
        let reduced =
            HikUiState::snapshot(cx).reduced_motion || self.preferences.snapshot().instant_shelves;
        let (changed, next, near_end) = {
            let Some(row) = self.discovery.rows.get_mut(index) else {
                return false;
            };
            let max_start = row.entries.len().saturating_sub(columns);
            let current = row.start.min(max_start);
            let next = target.min(max_start);
            if next == current {
                return false;
            }
            self.discovery
                .deck
                .start_roll(index, current, next, Instant::now(), reduced);
            row.start = next;
            let near_end = row.more && next + columns >= row.entries.len();
            (true, next, near_end)
        };
        if changed {
            if preview_target {
                self.preview_discovery((index, next), cx);
            } else {
                self.discovery_art(cx);
                cx.notify();
            }
            if near_end {
                self.more_results(w, cx);
            }
        }
        changed
    }

    pub(super) fn roll_shelf(
        &mut self,
        index: usize,
        direction: i32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if direction == 0 {
            return false;
        }
        let (columns, _) = self.discovery.card_layout();
        let Some(row) = self.discovery.rows.get(index) else {
            return false;
        };
        let count = row.entries.len();
        if count <= columns {
            return false;
        }
        let max_start = count - columns;
        let start = row.start.min(max_start);
        let next = if direction < 0 {
            start.saturating_sub(columns)
        } else {
            (start + columns).min(max_start)
        };
        self.roll_shelf_to(index, next, true, w, cx)
    }

    pub(super) fn change_shelf(&mut self, step: i32, cx: &mut Context<Self>) {
        if self.discovery.grid()
            || self.discovery.editing
            || self.page != PageId::Discovery
            || self.discovery.rows.len() <= 1
        {
            return;
        }
        let row_count = self.discovery.rows.len();
        if self.discovery.deck.step(
            step,
            row_count,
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
        // AppKit can start a second gesture before momentum from the first
        // has gone quiet. A new finger contact always re-arms the shelf.
        if matches!(
            event.touch_phase,
            gpui::TouchPhase::Started | gpui::TouchPhase::Cancelled
        ) {
            self.discovery.deck.begin_gesture();
        }
        if event.touch_phase == gpui::TouchPhase::Cancelled {
            return;
        }
        // One discrete wheel notch should also advance a shelf or page.
        let delta = event.delta.pixel_delta(px(THRESHOLD));
        let trackpad = matches!(event.delta, ScrollDelta::Pixels(_));
        let now = Instant::now();
        let horizontal = event.modifiers.shift || delta.x.abs() > delta.y.abs();
        if horizontal {
            let pixels = if event.modifiers.shift && delta.x.abs() < delta.y.abs() {
                -delta.y.as_f32()
            } else {
                -delta.x.as_f32()
            };
            if pixels.abs() < 0.1 {
                return;
            }
            cx.stop_propagation();
            let dir = self.discovery.deck.wheel_x(pixels, now, trackpad);
            if dir != 0 {
                let current = self.discovery.deck.current;
                self.roll_shelf(current, dir, w, cx);
            }
            if !HikUiState::snapshot(cx).reduced_motion
                && !self.preferences.snapshot().instant_shelves
            {
                w.refresh();
            }
            return;
        }
        cx.stop_propagation();
        let step = self.discovery.deck.wheel(-delta.y.as_f32(), now, trackpad);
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
        match e.keystroke.key.as_str() {
            "pageup" => {
                self.change_shelf(-1, cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.change_shelf(1, cx);
                cx.stop_propagation();
            }
            "left" => {
                let current = self.discovery.deck.current;
                if self.roll_shelf(current, -1, w, cx) {
                    cx.stop_propagation();
                }
            }
            "right" => {
                let current = self.discovery.deck.current;
                if self.roll_shelf(current, 1, w, cx) {
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    pub(super) fn discovery_deck(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let now = Instant::now();
        let reduced =
            HikUiState::snapshot(cx).reduced_motion || self.preferences.snapshot().instant_shelves;
        let vertical = if reduced { None } else { d.deck.vertical(now) };
        let v_nudge = if reduced { 0. } else { d.deck.nudge(now) };
        let h_nudge = if reduced { 0. } else { d.deck.horiz_nudge(now) };
        let current = d.deck.current;
        let current_start = d.rows.get(current).map_or(0, |r| r.start);
        let (roll_pos, rolling) = d.deck.roll_pos(current, current_start, now, reduced);

        if vertical.is_some()
            || v_nudge.abs() > 0.0001
            || rolling
            || h_nudge.abs() > 0.0001
            || d.deck.slide.is_some_and(|s| s.queued.is_some())
        {
            let owner = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |v, cx| {
                    if let Some(step) = v.discovery.deck.take_queued(Instant::now())
                        && !v.reel.active()
                        && v.discovery.showdown.is_none()
                        && v.shell.overlays().top(cx).is_none()
                    {
                        v.change_shelf(step, cx);
                    }
                    cx.notify();
                });
            });
        }

        let bg_motion = vertical.map(|m| (m.from, m.outgoing, m.incoming));
        let root = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .text_color(gpui::white())
            .child(self.category_background(t, bg_motion))
            .child(
                self.stationary_deck_stage(current, vertical, v_nudge, roll_pos, h_nudge, t, cx),
            );

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("categories")
                    .absolute()
                    .inset_0()
                    .on_scroll(cx.listener(Self::shelf_wheel))
                    .child(root),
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
                .and_then(|e| d.image(e.banner()))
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

    fn hero_copy(
        &self,
        index: usize,
        short: bool,
        effective_height: f32,
        selector: bool,
    ) -> Option<Div> {
        let d = &self.discovery;
        let p = d.hero_position(index)?;
        let e = d.entry(p)?;
        let credit = &e.item.credit;
        let mut copy = div()
            .when(short, |el| el.flex_1())
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .when(selector, |el| {
                el.debug_selector(move || format!("title-{index}"))
            })
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(gpui::white().opacity(0.86))
                    .child({
                        let (text, len) = meta(self, e);
                        ratings::highlighted(text, len, false)
                    }),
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
        if effective_height > 600. && !credit.overview.is_empty() {
            copy = copy.child(
                div()
                    .max_w(px(590.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .line_clamp(if effective_height > 705. { 3 } else { 2 })
                    .child(credit.overview.clone()),
            );
        }
        Some(copy)
    }

    #[allow(clippy::too_many_arguments)]
    fn hero_section(
        &self,
        index: usize,
        outgoing: Option<(usize, f32)>,
        in_opacity: f32,
        short: bool,
        effective_height: f32,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let d = &self.discovery;
        let row = d.rows.get(index)?;
        let p = d.hero_position(index)?;
        let e = d.entry(p)?;
        let credit = &e.item.credit;
        let current_copy = self.hero_copy(index, short, effective_height, true)?;
        let mut copy_slot = div()
            .relative()
            .when(short, |el| el.flex_1())
            .min_w_0()
            .child(div().opacity(in_opacity).child(current_copy));
        if let Some((from, out_opacity)) = outgoing
            && out_opacity > 0.01
            && let Some(prev_copy) = self.hero_copy(from, short, effective_height, false)
        {
            copy_slot = copy_slot.child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(out_opacity)
                    .child(prev_copy),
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
        Some(
            div()
                .id(("spotlight", index))
                .on_hover(cx.listener(|v, h: &bool, _, _| v.discovery.hovering = *h))
                .flex()
                .gap(px(10.))
                .when(!short, |el| el.flex_col())
                .when(short, |el| el.items_center())
                .child(copy_slot)
                .child(nav),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stationary_deck_stage(
        &self,
        index: usize,
        vertical: Option<VerticalMotion>,
        v_nudge: f32,
        roll_pos: f32,
        h_nudge: f32,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let inset = d.deck_inset();
        let stacked_bar = d.width
            < if self.catalog.connections.len() > 1 {
                830.
            } else {
                710.
            };
        let effective_height = d.height - if stacked_bar { 44. } else { 0. };
        let short = effective_height < 535.;
        let tiny = effective_height < 365.;
        let pad_bottom = if short { 12. } else { 22. };
        let Some(row) = d.rows.get(index) else {
            return div().absolute().size_full();
        };

        let (_, card_w) = d.card_layout();
        let card_h = ui::card_height(card_w);
        let stage_h = STAGE_PAD_TOP + card_h + pad_bottom;

        let (hero_in_opacity, hero_out_opacity, title_opacity) = if let Some(m) = vertical {
            let in_op = Curve::EaseOut.eval(((m.raw - 0.14) / 0.58).clamp(0., 1.));
            let out_op = 1. - Curve::EaseOut.eval((m.raw / 0.42).clamp(0., 1.));
            (in_op, out_op, in_op)
        } else {
            (1., 0., 1.)
        };

        let mut header_and_hero = div()
            .absolute()
            .bottom(px(stage_h + 3.))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .gap(px(if short { 9. } else { 17. }));

        if !tiny
            && let Some(hero) = self.hero_section(
                index,
                vertical.map(|m| (m.from, hero_out_opacity)),
                hero_in_opacity,
                short,
                effective_height,
                cx,
            )
        {
            header_and_hero = header_and_hero.child(div().w_full().px(px(inset)).child(hero));
        }

        // Keep header stationary above the poster layer so fading posters pass
        // underneath the title, buttons, and hero copy without a hard clip line.
        header_and_hero =
            header_and_hero.child(div().w_full().px(px(inset)).child(self.discovery_header(
                index,
                row,
                title_opacity,
                cx,
            )));

        // No vertical overflow clip on the poster layer itself: the outer canvas
        // clips horizontally and at the bottom, while upward-gliding posters
        // travel smoothly behind the hero and fade completely to zero opacity.
        let mut poster_layer = div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(stage_h));

        if let Some(m) = vertical {
            if let Some(prev_row) = d.rows.get(m.from) {
                let prev_start = prev_row.start;
                let out_y = if m.direction > 0. {
                    m.outgoing * stage_h * 0.48
                } else {
                    m.outgoing * stage_h * 0.58
                };
                let fade = Curve::EaseOut.eval((m.raw / 0.72).clamp(0., 1.));
                let out_opacity = (1. - fade).powf(1.35);
                if out_opacity > 0.005 {
                    poster_layer = poster_layer.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(STAGE_PAD_TOP + out_y))
                            .opacity(out_opacity)
                            .child(self.discovery_strip(
                                m.from,
                                prev_row,
                                prev_start as f32,
                                0.,
                                false,
                                t,
                                cx,
                            )),
                    );
                }
            }
            let in_y = if m.direction > 0. {
                m.incoming * stage_h * 0.88
            } else {
                m.incoming * stage_h * 0.48
            };
            let in_opacity = Curve::EaseOut.eval(((m.raw - 0.05) / 0.65).clamp(0., 1.));
            poster_layer = poster_layer.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(STAGE_PAD_TOP + in_y))
                    .opacity(in_opacity)
                    .child(self.discovery_strip(index, row, roll_pos, 0., true, t, cx)),
            );
        } else {
            let nudge_y = v_nudge * stage_h;
            poster_layer = poster_layer.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(STAGE_PAD_TOP + nudge_y))
                    .child(self.discovery_strip(index, row, roll_pos, h_nudge, true, t, cx)),
            );
        }

        div().absolute().size_full().overflow_hidden().child(
            div()
                .id(("shelf", index))
                .debug_selector(move || format!("shelf-{index}"))
                .size_full()
                .relative()
                .child(poster_layer)
                .child(header_and_hero),
        )
    }

    pub(super) fn shelf_arrows(&self, index: usize, cx: &Context<Self>) -> Div {
        let total = self.discovery.rows.len();
        if total <= 1 {
            return div();
        }
        let prev = icon(format!("up-{index}"), "Previous category · Page Up", UP)
            .small(true)
            .disabled(index == 0)
            .on_click(cx.listener(|v, _, _, cx| v.change_shelf(-1, cx)));
        let next = icon(format!("down-{index}"), "Next category · Page Down", DOWN)
            .small(true)
            .disabled(index + 1 >= total)
            .on_click(cx.listener(|v, _, _, cx| v.change_shelf(1, cx)));
        div().flex().gap(px(5.)).child(prev).child(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn fresh_gestures_advance_twice_without_moving_the_pointer(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::discovery::tests::populated(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        draw(cx);
        draw(cx);
        let position = cx.debug_bounds("browse-canvas").unwrap().center();
        cx.simulate_mouse_move(position, None, Default::default());
        let scroll = |cx: &mut gpui::VisualTestContext, phase, distance: f32| {
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-distance))),
                modifiers: Default::default(),
                touch_phase: phase,
                source: gpui::ScrollSource::Pointer,
            });
            draw(cx);
        };
        for current in [1, 2] {
            scroll(cx, gpui::TouchPhase::Started, 0.);
            scroll(cx, gpui::TouchPhase::Moved, 80.);
            scroll(cx, gpui::TouchPhase::Ended, 0.);
            scroll(cx, gpui::TouchPhase::Moved, 70.);
            assert_eq!(view.read_with(cx, |v, _| v.discovery.deck.current), current);
        }
    }

    #[test]
    fn second_swipe_during_slide_advances_once_after_settling() {
        let mut deck = Deck::default();
        let now = Instant::now();
        assert_eq!(deck.wheel(80., now, true), 1);
        assert!(deck.step(1, ROWS.len(), now, false));
        let mid = now + Duration::from_millis(100);
        assert_eq!(deck.wheel(100., mid, true), 0);
        assert!(deck.slide.unwrap().queued.is_none());
        deck.begin_gesture();
        assert_eq!(deck.wheel(90., mid, true), 0);
        assert_eq!(deck.wheel(90., mid, true), 0);
        assert_eq!(deck.take_queued(mid), None);
        let settled = now + Duration::from_millis(400);
        assert_eq!(deck.take_queued(settled), Some(1));
        assert_eq!(deck.take_queued(settled), None);
    }

    #[test]
    fn resistance_slide_reversal_and_reduced_motion() {
        let mut deck = Deck::default();
        let now = Instant::now();
        assert_eq!(deck.wheel(24., now, true), 0);
        assert!(deck.nudge(now) < 0.);
        assert_eq!(deck.wheel(50., now, true), 1);
        assert!(deck.step(1, ROWS.len(), now, false));
        let middle = now + Duration::from_millis(155);
        let (_, outgoing, incoming) = deck.motion(middle).unwrap();
        assert!(outgoing < 0. && incoming > 0.);
        assert_eq!(deck.wheel(100., middle, true), 0);
        let settled = now + Duration::from_millis(600);
        assert!(deck.motion(settled).is_none());
        assert_eq!(deck.wheel(-90., settled, true), -1);
        assert!(deck.step(-1, ROWS.len(), settled, true));
        assert!(deck.motion(settled).is_none());
        assert!(!deck.step(-1, ROWS.len(), settled, true));
    }

    #[test]
    fn horizontal_roll_interpolates_and_retargets_continuously() {
        let mut deck = Deck::default();
        let now = Instant::now();
        deck.start_roll(0, 0, 6, now, false);
        let mid = now + Duration::from_millis(120);
        let (pos, active) = deck.roll_pos(0, 6, mid, false);
        assert!(active && pos > 0. && pos < 6.);
        // Retargeting mid-roll starts smoothly from `pos` rather than snapping.
        deck.start_roll(0, 6, 12, mid, false);
        let (retargeted, active2) = deck.roll_pos(0, 12, mid, false);
        assert!(active2 && (retargeted - pos).abs() < 0.01);
        let settled = mid + Duration::from_millis(400);
        let (final_pos, active3) = deck.roll_pos(0, 12, settled, false);
        assert!(!active3 && (final_pos - 12.).abs() < 0.001);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn horizontal_wheel_and_peeking_cards_roll_shelf(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::discovery::tests::populated(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        draw(cx);
        draw(cx);
        let (cols, _) = view.read_with(cx, |v, _| v.discovery.card_layout());
        let canvas = cx.debug_bounds("browse-canvas").unwrap();
        let right_key: &'static str = Box::leak(format!("poster-0-{cols}").into_boxed_str());
        let left_key: &'static str = Box::leak(format!("poster-0-{}", cols - 1).into_boxed_str());
        // Right peeking neighbor card is mounted and extends into the right margin.
        let peek_right = cx
            .debug_bounds(right_key)
            .expect("right peeking card should be mounted");
        assert!(peek_right.left() < canvas.right() && peek_right.right() > canvas.right());
        // Horizontal scroll rolls the shelf right.
        cx.simulate_event(ScrollEvent {
            position: canvas.center(),
            delta: ScrollDelta::Lines(gpui::point(-3., 0.)),
            ..Default::default()
        });
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.discovery.rows[0].start), cols);
        // After scrolling right, the left neighbor card peeks in on the left margin.
        let peek_left = cx
            .debug_bounds(left_key)
            .expect("left peeking card should be mounted");
        assert!(peek_left.left() < canvas.left() && peek_left.right() > canvas.left());
    }
}
