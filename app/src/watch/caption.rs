//! Native GPUI/HIK text subtitle overlay for normal, fullscreen, and Compact playback.
//!
//! Positions cues inside the actual video container on every frame with zero lag on
//! resize, remembers normalized session coordinates across cues, stays clear of player
//! controls, passes clicks through outside the caption, and exposes hover, keyboard,
//! and AccessKit reset controls.

use gpui::{
    AlignItems, AnyElement, App, Bounds, Context, Display, Edges, Element, ElementId, Empty,
    FocusHandle, FontWeight, GlobalElementId, Hsla, InspectorElementId, IntoElement,
    JustifyContent, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Position, RenderOnce, Role, SharedString, Style, Subscription, WeakEntity, Window,
    canvas, div, point, prelude::*, px, relative, rgba, white,
};
use hik_gpui::{
    HikUiState,
    tokens::{HikTheme, with_alpha},
    widgets::{
        ButtonVariant, HikButton, HikTooltip, interaction::capture_left_drag, paint_focus_ring,
    },
};
use std::{cell::Cell, rc::Rc};

const RESET_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-counter-clockwise.svg");

const MIN_SCALE: u16 = 60;
const MAX_SCALE: u16 = 200;
const DEFAULT_POS: NormalizedPos = NormalizedPos { x: 0.5, y: 1.0 };
const DRAG_THRESHOLD_PX: f32 = 2.0;
const NUDGE_STEP: f32 = 0.05;
const NUDGE_FINE_STEP: f32 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq)]
struct NormalizedPos {
    x: f32,
    y: f32,
}

impl NormalizedPos {
    fn new(x: f32, y: f32) -> Self {
        Self {
            x: if x.is_finite() {
                x.clamp(0.0, 1.0)
            } else {
                DEFAULT_POS.x
            },
            y: if y.is_finite() {
                y.clamp(0.0, 1.0)
            } else {
                DEFAULT_POS.y
            },
        }
    }
}

/// Session-scoped subtitle placement state stored on `Playback`.
#[derive(Debug, Default)]
pub(super) struct Caption {
    position: Option<NormalizedPos>,
    generation: u64,
}

impl Caption {
    pub(super) fn restore(&mut self, saved: Option<[f32; 2]>) {
        self.reset();
        self.position = saved.map(|[x, y]| NormalizedPos::new(x, y));
    }
    /// Restore the default centered bottom subtitle position.
    pub(super) fn reset(&mut self) {
        self.position = None;
        self.generation = self.generation.wrapping_add(1);
    }

    fn normalized(&self) -> NormalizedPos {
        self.position.unwrap_or(DEFAULT_POS)
    }

    fn is_moved(&self) -> bool {
        self.position.is_some()
    }

    fn set_normalized(&mut self, pos: NormalizedPos) -> bool {
        let clamped = NormalizedPos::new(pos.x, pos.y);
        if self.position == Some(clamped) {
            false
        } else {
            self.position = Some(clamped);
            true
        }
    }

    #[cfg(test)]
    fn nudge(&mut self, base: NormalizedPos, dx: f32, dy: f32) -> bool {
        self.set_normalized(NormalizedPos::new(base.x + dx, base.y + dy))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            w: bounds.size.width.as_f32().max(0.0),
            h: bounds.size.height.as_f32().max(0.0),
        }
    }

    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Insets {
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CaptionKey {
    Reset,
    Nudge(f32, f32),
    CancelDrag,
}

fn interpret_key(key: &str, shift: bool, dragging: bool) -> Option<CaptionKey> {
    if key == "escape" {
        return dragging.then_some(CaptionKey::CancelDrag);
    }
    if matches!(key, "r" | "0" | "home" | "backspace" | "delete") {
        return Some(CaptionKey::Reset);
    }
    let step = if shift { NUDGE_FINE_STEP } else { NUDGE_STEP };
    match key {
        "left" => Some(CaptionKey::Nudge(-step, 0.0)),
        "right" => Some(CaptionKey::Nudge(step, 0.0)),
        "up" => Some(CaptionKey::Nudge(0.0, -step)),
        "down" => Some(CaptionKey::Nudge(0.0, step)),
        _ => None,
    }
}

fn clamp_scale(scale: u16) -> u16 {
    scale.clamp(MIN_SCALE, MAX_SCALE)
}

fn base_insets(container_w: f32, container_h: f32, compact: bool) -> Insets {
    let cw = if container_w.is_finite() {
        container_w.max(0.0)
    } else {
        0.0
    };
    let ch = if container_h.is_finite() {
        container_h.max(0.0)
    } else {
        0.0
    };
    let side = if compact {
        (cw * 0.03).clamp(8.0, 16.0)
    } else {
        (cw * 0.035).clamp(16.0, 44.0)
    }
    .min(cw * 0.12);
    let top = if compact {
        (ch * 0.04).clamp(8.0, 16.0)
    } else {
        (ch * 0.035).clamp(16.0, 32.0)
    }
    .min(ch * 0.12);
    let bottom = if compact {
        (ch * 0.055).clamp(10.0, 20.0)
    } else {
        (ch * 0.05).clamp(20.0, 48.0)
    }
    .min(ch * 0.16);
    Insets {
        top,
        right: side,
        bottom,
        left: side,
    }
}

fn safe_insets(container_w: f32, container_h: f32, compact: bool, controls: bool) -> Insets {
    let mut insets = base_insets(container_w, container_h, compact);
    if controls {
        let (controls_top, controls_bottom) = if compact { (46.0, 48.0) } else { (64.0, 82.0) };
        insets.top = insets.top.max(controls_top);
        insets.bottom = insets.bottom.max(controls_bottom);
    }
    insets
}

fn clamp_axis(
    value: f32,
    origin: f32,
    container_len: f32,
    lead_inset: f32,
    trail_inset: f32,
    item_len: f32,
) -> f32 {
    let container_len = if container_len.is_finite() {
        container_len.max(0.0)
    } else {
        0.0
    };
    let item_len = if item_len.is_finite() {
        item_len.max(0.0)
    } else {
        0.0
    };
    let origin = if origin.is_finite() { origin } else { 0.0 };
    let hard_lo = origin;
    let hard_hi = (origin + container_len - item_len).max(hard_lo);
    let safe_lo = origin + lead_inset;
    let safe_hi = origin + container_len - trail_inset - item_len;
    let chosen = if safe_lo <= safe_hi {
        let v = if value.is_finite() { value } else { safe_lo };
        v.clamp(safe_lo, safe_hi)
    } else {
        (safe_lo + safe_hi) * 0.5
    };
    chosen.clamp(hard_lo, hard_hi)
}

fn place_caption(
    container: RectF,
    caption_size: (f32, f32),
    position: Option<NormalizedPos>,
    compact: bool,
    controls: bool,
) -> RectF {
    let w = if caption_size.0.is_finite() {
        caption_size.0.max(0.0)
    } else {
        0.0
    };
    let h = if caption_size.1.is_finite() {
        caption_size.1.max(0.0)
    } else {
        0.0
    };
    let pos = position.unwrap_or(DEFAULT_POS);
    let base = base_insets(container.w, container.h, compact);
    let safe = safe_insets(container.w, container.h, compact, controls);

    let base_lo_x = container.x + base.left;
    let base_hi_x = container.right() - base.right - w;
    let raw_x = if base_hi_x > base_lo_x {
        base_lo_x + pos.x * (base_hi_x - base_lo_x)
    } else {
        container.x + (container.w - w) * 0.5
    };

    let base_lo_y = container.y + base.top;
    let base_hi_y = container.bottom() - base.bottom - h;
    let raw_y = if base_hi_y > base_lo_y {
        base_lo_y + pos.y * (base_hi_y - base_lo_y)
    } else {
        container.y + (container.h - h) * 0.5
    };

    let x = clamp_axis(raw_x, container.x, container.w, safe.left, safe.right, w);
    let y = clamp_axis(raw_y, container.y, container.h, safe.top, safe.bottom, h);
    RectF { x, y, w, h }
}

fn normalize_origin(
    container: RectF,
    origin: (f32, f32),
    caption_size: (f32, f32),
    compact: bool,
    fallback: NormalizedPos,
) -> NormalizedPos {
    let w = if caption_size.0.is_finite() {
        caption_size.0.max(0.0)
    } else {
        0.0
    };
    let h = if caption_size.1.is_finite() {
        caption_size.1.max(0.0)
    } else {
        0.0
    };
    let base = base_insets(container.w, container.h, compact);
    let base_lo_x = container.x + base.left;
    let base_hi_x = container.right() - base.right - w;
    let nx = if base_hi_x > base_lo_x && origin.0.is_finite() {
        ((origin.0 - base_lo_x) / (base_hi_x - base_lo_x)).clamp(0.0, 1.0)
    } else {
        fallback.x
    };

    let base_lo_y = container.y + base.top;
    let base_hi_y = container.bottom() - base.bottom - h;
    let ny = if base_hi_y > base_lo_y && origin.1.is_finite() {
        ((origin.1 - base_lo_y) / (base_hi_y - base_lo_y)).clamp(0.0, 1.0)
    } else {
        fallback.y
    };

    NormalizedPos::new(nx, ny)
}

fn position_from_drag(
    container: RectF,
    caption_size: (f32, f32),
    compact: bool,
    controls: bool,
    pointer: (f32, f32),
    grab_offset: (f32, f32),
    fallback: NormalizedPos,
) -> NormalizedPos {
    let w = if caption_size.0.is_finite() {
        caption_size.0.max(0.0)
    } else {
        0.0
    };
    let h = if caption_size.1.is_finite() {
        caption_size.1.max(0.0)
    } else {
        0.0
    };
    let gx = if grab_offset.0.is_finite() {
        grab_offset.0.clamp(0.0, w)
    } else {
        w * 0.5
    };
    let gy = if grab_offset.1.is_finite() {
        grab_offset.1.clamp(0.0, h)
    } else {
        h * 0.5
    };
    let safe = safe_insets(container.w, container.h, compact, controls);
    let clamped_x = clamp_axis(
        pointer.0 - gx,
        container.x,
        container.w,
        safe.left,
        safe.right,
        w,
    );
    let clamped_y = clamp_axis(
        pointer.1 - gy,
        container.y,
        container.h,
        safe.top,
        safe.bottom,
        h,
    );
    normalize_origin(container, (clamped_x, clamped_y), (w, h), compact, fallback)
}

fn place_reset_bar(
    container: RectF,
    caption: RectF,
    reset_size: (f32, f32),
    compact: bool,
    controls: bool,
) -> RectF {
    let rw = if reset_size.0.is_finite() {
        reset_size.0.max(0.0)
    } else {
        0.0
    };
    let rh = if reset_size.1.is_finite() {
        reset_size.1.max(0.0)
    } else {
        0.0
    };
    let safe = safe_insets(container.w, container.h, compact, controls);
    let side_pad = if compact { 6.0_f32 } else { 10.0_f32 }.min(container.w * 0.1);
    let desired_x = caption.x + (caption.w - rw) * 0.5;
    let x = clamp_axis(desired_x, container.x, container.w, side_pad, side_pad, rw);

    // Overlap the caption edge by 1px inside the wrapper's padding so moving the
    // pointer from the subtitle onto the reset button never crosses a dead gap.
    let above_y = caption.y - rh + 1.0;
    let below_y = caption.bottom() - 1.0;
    let safe_top = container.y + safe.top;
    let safe_bottom = container.bottom() - safe.bottom;
    let hard_lo_y = container.y;
    let hard_hi_y = (container.bottom() - rh).max(hard_lo_y);

    let y = if above_y >= safe_top {
        above_y
    } else if below_y + rh <= safe_bottom {
        below_y
    } else if above_y >= hard_lo_y {
        above_y
    } else if below_y + rh <= container.bottom() {
        below_y
    } else {
        above_y.clamp(hard_lo_y, hard_hi_y)
    };
    RectF {
        x,
        y: y.clamp(hard_lo_y, hard_hi_y),
        w: rw,
        h: rh,
    }
}

fn effective_container_height(
    measured: Option<Geometry>,
    viewport_h: f32,
    compact: bool,
    fullscreen: bool,
) -> f32 {
    if compact || fullscreen {
        return if viewport_h.is_finite() && viewport_h > 0.0 {
            viewport_h
        } else if compact {
            270.0
        } else {
            1080.0
        };
    }
    if let Some(geom) = measured
        && geom.compact == compact
        && geom.container.h.is_finite()
        && geom.container.h > 0.0
        && (!viewport_h.is_finite() || geom.container.h <= viewport_h + 1.0)
    {
        return geom.container.h;
    }
    if viewport_h.is_finite() && viewport_h > 0.0 {
        (viewport_h - 120.0).max(360.0)
    } else {
        600.0
    }
}

fn font_size_px(container_h: f32, scale: u16, compact: bool) -> f32 {
    let h = if container_h.is_finite() && container_h > 0.0 {
        container_h
    } else if compact {
        270.0
    } else {
        600.0
    };
    let factor = clamp_scale(scale) as f32 / 100.0;
    let base = if compact {
        (h * 0.052).clamp(13.5, 16.0)
    } else {
        (h * 0.030).clamp(18.0, 34.0)
    };
    let min_px = if compact { 8.0 } else { 10.5 };
    let max_px = if compact { 32.0 } else { 68.0 };
    (base * factor).clamp(min_px, max_px)
}

fn normalize_caption_text(raw: &str) -> String {
    let unified = raw.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = unified.split('\n').map(str::trim).collect();
    let Some(start) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .unwrap_or(start);
    lines[start..=end].join("\n")
}

fn aria_caption_label(clean: &str) -> String {
    let flat = clean
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    format!("Subtitle: {flat}")
}

fn boxed_surface(theme: &HikTheme) -> (Hsla, Hsla, Hsla) {
    let alpha = if theme.id.is_light() { 0.92 } else { 0.88 };
    (
        with_alpha(theme.bg_panel, alpha),
        theme.border_strong,
        theme.text_primary,
    )
}

pub(crate) fn parse_hex_color(input: &str) -> Option<Hsla> {
    let hex = input.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    Some(gpui::rgb(val).into())
}

fn outlined_text(text: SharedString, font_px: f32, fg: Hsla) -> impl IntoElement {
    let stroke = (font_px * 0.048).clamp(1.0, 1.75);
    let diag = stroke * 0.71;
    let drop = (stroke * 1.65).clamp(1.5, 2.8);
    let cardinal = rgba(0x000000d8);
    let diagonal = rgba(0x000000a6);
    let shadow = rgba(0x0000008c);
    let layers = [
        (0.0, drop, shadow),
        (-diag, -diag, diagonal),
        (diag, -diag, diagonal),
        (-diag, diag, diagonal),
        (diag, diag, diagonal),
        (-stroke, 0.0, cardinal),
        (stroke, 0.0, cardinal),
        (0.0, -stroke, cardinal),
        (0.0, stroke, cardinal),
    ];

    let mut stack = div().relative().text_center().whitespace_normal();
    for (dx, dy, color) in layers {
        stack = stack.child(
            div()
                .absolute()
                .top(px(dy))
                .left(px(dx))
                .w_full()
                .text_center()
                .whitespace_normal()
                .text_color(color)
                .child(text.clone()),
        );
    }
    stack.child(div().text_color(fg).child(text))
}

#[derive(Clone, Copy, Debug)]
struct Geometry {
    container: RectF,
    caption: RectF,
    compact: bool,
    controls: bool,
}

struct ActiveDrag {
    window: gpui::AnyWindowHandle,
    session: WeakEntity<crate::Session>,
    start_pointer: Point<Pixels>,
    grab_offset: Point<Pixels>,
    start_position: Option<NormalizedPos>,
    generation: u64,
    moved: bool,
}

struct DragState {
    caption_focus: FocusHandle,
    reset_focus: FocusHandle,
    caption_hovered: bool,
    reset_hovered: bool,
    geometry: Rc<Cell<Option<Geometry>>>,
    drag: Option<ActiveDrag>,
    capture: Option<[Subscription; 2]>,
}

impl DragState {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            caption_focus: cx.focus_handle().tab_stop(true),
            reset_focus: cx.focus_handle().tab_stop(true),
            caption_hovered: false,
            reset_hovered: false,
            geometry: Rc::new(Cell::new(None)),
            drag: None,
            capture: None,
        }
    }

    fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn clear_transient(&mut self) {
        self.caption_hovered = false;
        self.reset_hovered = false;
        self.drag = None;
        self.capture = None;
    }

    fn begin_drag(
        &mut self,
        session: WeakEntity<crate::Session>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(geom) = self.geometry.get() else {
            return;
        };
        let Some(owner) = session.upgrade() else {
            return;
        };
        let (start_position, generation) = {
            let cap = &owner.read(cx).watch.caption;
            (cap.position, cap.generation)
        };
        let gx = (event.position.x.as_f32() - geom.caption.x).clamp(0.0, geom.caption.w);
        let gy = (event.position.y.as_f32() - geom.caption.y).clamp(0.0, geom.caption.h);
        window.focus(&self.caption_focus, cx);
        let focus = self.caption_focus.clone();
        self.capture = Some([
            cx.on_blur(&focus, window, |state, _, cx| state.cancel_drag(cx)),
            cx.observe_window_activation(window, |state, window, cx| {
                if !window.is_window_active() {
                    state.cancel_drag(cx);
                }
            }),
        ]);
        self.drag = Some(ActiveDrag {
            window: window.window_handle(),
            session,
            start_pointer: event.position,
            grab_offset: point(px(gx), px(gy)),
            start_position,
            generation,
            moved: false,
        });
        cx.notify();
    }

    fn drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(geom) = self.geometry.get() else {
            return;
        };
        let Some((owner, expected_gen)) = self
            .drag
            .as_ref()
            .and_then(|d| d.session.upgrade().map(|owner| (owner, d.generation)))
        else {
            self.finish_drag(cx);
            return;
        };
        let (current_pos, current_gen) = {
            let cap = &owner.read(cx).watch.caption;
            (cap.normalized(), cap.generation)
        };
        if current_gen != expected_gen {
            self.finish_drag(cx);
            return;
        }
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        if !drag.moved {
            let dx = (event.position.x - drag.start_pointer.x).as_f32();
            let dy = (event.position.y - drag.start_pointer.y).as_f32();
            if dx.hypot(dy) < DRAG_THRESHOLD_PX {
                return;
            }
            drag.moved = true;
        }
        let grab_offset = drag.grab_offset;
        let next = position_from_drag(
            geom.container,
            (geom.caption.w, geom.caption.h),
            geom.compact,
            geom.controls,
            (event.position.x.as_f32(), event.position.y.as_f32()),
            (grab_offset.x.as_f32(), grab_offset.y.as_f32()),
            current_pos,
        );
        let changed = owner.update(cx, |v, cx| {
            if v.watch.caption.set_normalized(next) {
                cx.notify();
                true
            } else {
                false
            }
        });
        if changed {
            cx.notify();
        }
    }

    fn release_pointer_focus(&self, drag: &ActiveDrag, cx: &mut Context<Self>) {
        let window = drag.window;
        let focus = self.caption_focus.clone();
        let owner = drag.session.clone();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, w, cx| {
                if focus.is_focused(w)
                    && let Some(owner) = owner.upgrade()
                {
                    let area = owner.read(cx).watch.area.clone();
                    w.focus(&area, cx);
                }
            });
        });
    }

    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        self.capture = None;
        if let Some(drag) = self.drag.take() {
            self.release_pointer_focus(&drag, cx);
            if drag.moved
                && let Some(owner) = drag.session.upgrade()
            {
                owner.update(cx, |v, cx| {
                    if drag.generation == v.watch.caption.generation
                        && let Some(pos) = v.watch.caption.position
                    {
                        v.edit_preferences(|p| p.subtitle_position = Some([pos.x, pos.y]), cx);
                    }
                });
            }
            cx.notify();
        }
    }

    fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        self.capture = None;
        let Some(drag) = self.drag.take() else {
            return;
        };
        self.release_pointer_focus(&drag, cx);
        if drag.moved
            && let Some(owner) = drag.session.upgrade()
        {
            owner.update(cx, |v, cx| {
                if v.watch.caption.generation == drag.generation
                    && v.watch.caption.position != drag.start_position
                {
                    v.watch.caption.position = drag.start_position;
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    fn reset_position(
        &mut self,
        session: &WeakEntity<crate::Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture = None;
        self.drag = None;
        self.caption_hovered = false;
        self.reset_hovered = false;
        if self.reset_focus.is_focused(window) {
            window.focus(&self.caption_focus, cx);
        }
        if let Some(owner) = session.upgrade() {
            owner.update(cx, |v, cx| {
                v.watch.caption.reset();
                v.edit_preferences(|p| p.subtitle_position = None, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn nudge_position(
        &mut self,
        session: &WeakEntity<crate::Session>,
        dx: f32,
        dy: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = session.upgrade() else {
            return;
        };
        let geom = self.geometry.get();
        let changed = owner.update(cx, |v, cx| {
            let current = v.watch.caption.normalized();
            let next = match geom {
                Some(g) => {
                    let base = normalize_origin(
                        g.container,
                        (g.caption.x, g.caption.y),
                        (g.caption.w, g.caption.h),
                        g.compact,
                        current,
                    );
                    let candidate = NormalizedPos::new(base.x + dx, base.y + dy);
                    let placed = place_caption(
                        g.container,
                        (g.caption.w, g.caption.h),
                        Some(candidate),
                        g.compact,
                        g.controls,
                    );
                    if !v.watch.caption.is_moved()
                        && (placed.x - g.caption.x).abs() < 0.5
                        && (placed.y - g.caption.y).abs() < 0.5
                    {
                        return false;
                    }
                    normalize_origin(
                        g.container,
                        (placed.x, placed.y),
                        (placed.w, placed.h),
                        g.compact,
                        candidate,
                    )
                }
                None => NormalizedPos::new(current.x + dx, current.y + dy),
            };
            if v.watch.caption.set_normalized(next) {
                v.edit_preferences(|p| p.subtitle_position = Some([next.x, next.y]), cx);
                cx.notify();
                true
            } else {
                false
            }
        });
        if changed {
            cx.notify();
        }
    }
}

/// Click-through positioning container that fills the actual video bounds and
/// shifts the caption (and optional reset bar) during `prepaint` with zero frame lag.
struct Stage {
    caption: AnyElement,
    reset: Option<AnyElement>,
    position: Option<NormalizedPos>,
    compact: bool,
    controls: bool,
    geometry: Rc<Cell<Option<Geometry>>>,
}

struct StageLayout {
    caption_id: LayoutId,
    reset_id: Option<LayoutId>,
}

impl Element for Stage {
    type RequestLayoutState = StageLayout;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let caption_id = self.caption.request_layout(window, cx);
        let reset_id = self.reset.as_mut().map(|el| el.request_layout(window, cx));
        let mut children = smallvec::SmallVec::<[LayoutId; 2]>::new();
        children.push(caption_id);
        if let Some(id) = reset_id {
            children.push(id);
        }
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.).into()),
            display: Display::Flex,
            align_items: Some(AlignItems::FlexStart),
            justify_content: Some(JustifyContent::FlexStart),
            ..Style::default()
        };
        let layout_id = window.request_layout(style, children, cx);
        (
            layout_id,
            StageLayout {
                caption_id,
                reset_id,
            },
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let caption_layout = window.layout_bounds(layout.caption_id);
        let container = RectF::from_bounds(bounds);
        let caption_size = (
            caption_layout.size.width.as_f32(),
            caption_layout.size.height.as_f32(),
        );
        let desired_caption = place_caption(
            container,
            caption_size,
            self.position,
            self.compact,
            self.controls,
        );
        let caption_offset = point(
            (px(desired_caption.x) - caption_layout.origin.x).round(),
            (px(desired_caption.y) - caption_layout.origin.y).round(),
        );
        let actual_caption = RectF {
            x: (caption_layout.origin.x + caption_offset.x).as_f32(),
            y: (caption_layout.origin.y + caption_offset.y).as_f32(),
            w: caption_size.0,
            h: caption_size.1,
        };
        self.geometry.set(Some(Geometry {
            container,
            caption: actual_caption,
            compact: self.compact,
            controls: self.controls,
        }));
        window.with_element_offset(caption_offset, |window| {
            self.caption.prepaint(window, cx);
        });

        if let (Some(reset), Some(reset_id)) = (&mut self.reset, layout.reset_id) {
            let reset_layout = window.layout_bounds(reset_id);
            let reset_size = (
                reset_layout.size.width.as_f32(),
                reset_layout.size.height.as_f32(),
            );
            let desired_reset = place_reset_bar(
                container,
                actual_caption,
                reset_size,
                self.compact,
                self.controls,
            );
            let reset_offset = point(
                (px(desired_reset.x) - reset_layout.origin.x).round(),
                (px(desired_reset.y) - reset_layout.origin.y).round(),
            );
            window.with_element_offset(reset_offset, |window| {
                reset.prepaint(window, cx);
            });
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.caption.paint(window, cx);
        if let Some(reset) = &mut self.reset {
            reset.paint(window, cx);
        }
    }
}

#[derive(IntoElement)]
struct Overlay {
    session: WeakEntity<crate::Session>,
    text: SharedString,
    boxed: bool,
    scale: u16,
    color: Option<Hsla>,
    compact: bool,
    controls: bool,
}

/// Build the native text subtitle overlay for the active video container.
pub(super) fn overlay(
    text: &str,
    boxed: bool,
    scale: u16,
    color: &str,
    compact: bool,
    controls: bool,
    cx: &Context<crate::Session>,
) -> impl IntoElement + use<> {
    let custom_color = if color.eq_ignore_ascii_case("#FFFFFF") {
        None
    } else {
        parse_hex_color(color)
    };
    Overlay {
        session: cx.weak_entity(),
        text: SharedString::from(normalize_caption_text(text)),
        boxed,
        scale: clamp_scale(scale),
        color: custom_color,
        compact,
        controls,
    }
}

impl RenderOnce for Overlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("watch-caption-state", cx, |_, cx| DragState::new(cx));
        if self.text.is_empty() {
            state.update(cx, |s, cx| {
                if s.is_dragging() {
                    s.finish_drag(cx);
                }
                s.clear_transient();
            });
            return Empty.into_any_element();
        }

        let Some(owner) = self.session.upgrade() else {
            return Empty.into_any_element();
        };
        let (position, moved) = {
            let cap = &owner.read(cx).watch.caption;
            (cap.position, cap.is_moved())
        };

        let ui = HikUiState::snapshot(cx);
        let t = ui.theme;

        let (caption_focus, reset_focus, dragging, hovered, geometry) = {
            let s = state.read(cx);
            (
                s.caption_focus.clone(),
                s.reset_focus.clone(),
                s.is_dragging(),
                s.caption_hovered || s.reset_hovered,
                s.geometry.clone(),
            )
        };

        let caption_focused = caption_focus.is_focused(window);
        let reset_focused = reset_focus.is_focused(window);
        let any_focused = caption_focused || reset_focused;
        let show_focus_ring = ui.shows_focus_ring(&caption_focus, window);
        let show_reset = !dragging && (hovered || any_focused);
        if !show_reset && state.read(cx).reset_hovered {
            state.update(cx, |s, _| s.reset_hovered = false);
        }

        let container_h = effective_container_height(
            geometry.get(),
            window.viewport_size().height.as_f32(),
            self.compact,
            crate::platform::fullscreen(window),
        );
        let font_px = font_size_px(container_h, self.scale, self.compact);
        let font_size = px(font_px);
        let line_height = px((font_px * 1.28).round());
        let radius = px(if self.boxed {
            if t.id.is_glass() {
                12.
            } else if self.compact {
                8.
            } else {
                10.
            }
        } else {
            8.
        });
        let (pad_x, pad_y) = if self.boxed {
            if self.compact {
                (8., 4.)
            } else {
                (
                    (font_px * 0.55).clamp(10., 22.),
                    (font_px * 0.28).clamp(5., 12.),
                )
            }
        } else if self.compact {
            (6., 3.)
        } else {
            (10., 5.)
        };

        let active_chrome = hovered || any_focused || dragging;
        let text_ink = self.color.unwrap_or_else(white);
        let content = if self.boxed {
            div()
                .text_center()
                .whitespace_normal()
                .child(self.text.clone())
                .into_any_element()
        } else {
            outlined_text(self.text.clone(), font_px, text_ink).into_any_element()
        };

        let (bg, border, fg) = if self.boxed {
            let (surface_bg, surface_border, surface_fg) = boxed_surface(&t);
            let border = if show_focus_ring || dragging {
                t.slider_accent
            } else {
                surface_border
            };
            (surface_bg, border, self.color.unwrap_or(surface_fg))
        } else {
            let bg: Hsla = if active_chrome {
                rgba(0x00000048).into()
            } else {
                rgba(0x00000000).into()
            };
            let border: Hsla = if show_focus_ring || dragging {
                t.slider_accent
            } else if active_chrome {
                rgba(0xffffff38).into()
            } else {
                rgba(0x00000000).into()
            };
            (bg, border, text_ink)
        };

        let hover_state = state.clone();
        let down_state = state.clone();
        let down_session = self.session.clone();
        let key_state = state.clone();
        let key_session = self.session.clone();
        let drag_weak = state.downgrade();

        let mut caption = div()
            .id("subtitle-caption")
            .debug_selector(|| "subtitle-caption".into())
            .accessibility_id("subtitle-caption")
            .role(Role::Group)
            .aria_label(aria_caption_label(&self.text))
            .aria_description(
                "Drag to reposition. Use arrow keys to move or press R to reset position.",
            )
            .track_focus(&caption_focus)
            .relative()
            .min_w_0()
            .max_w(relative(if self.compact { 0.92 } else { 0.86 }))
            .px(px(pad_x))
            .py(px(pad_y))
            .rounded(radius)
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .font_family(t.ui_font())
            .font_weight(if self.boxed {
                FontWeight::MEDIUM
            } else {
                FontWeight::SEMIBOLD
            })
            .text_size(font_size)
            .line_height(line_height)
            .text_center()
            .whitespace_normal()
            .when(self.boxed, |el| el.shadow(t.card_shadows()))
            .when(dragging, |el| el.cursor_grabbing())
            .when(!dragging, |el| el.cursor_grab())
            .block_mouse_except_scroll()
            .on_hover(move |over, _, cx| {
                hover_state.update(cx, |s, cx| {
                    if s.caption_hovered != *over {
                        s.caption_hovered = *over;
                        cx.notify();
                    }
                });
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                cx.stop_propagation();
                down_state.update(cx, |s, cx| {
                    s.begin_drag(down_session.clone(), event, window, cx);
                });
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let mods = event.keystroke.modifiers;
                if mods.alt || mods.control || mods.platform {
                    return;
                }
                let dragging_now = key_state.read(cx).is_dragging();
                let Some(action) =
                    interpret_key(event.keystroke.key.as_str(), mods.shift, dragging_now)
                else {
                    return;
                };
                match action {
                    CaptionKey::CancelDrag => {
                        key_state.update(cx, |s, cx| s.cancel_drag(cx));
                    }
                    CaptionKey::Reset => {
                        key_state.update(cx, |s, cx| {
                            s.reset_position(&key_session, window, cx);
                        });
                    }
                    CaptionKey::Nudge(dx, dy) => {
                        key_state.update(cx, |s, cx| {
                            s.nudge_position(&key_session, dx, dy, cx);
                        });
                    }
                }
                cx.stop_propagation();
            })
            .child(content);

        if show_focus_ring || dragging {
            let accent = t.slider_accent;
            caption = caption.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if dragging {
                            capture_left_drag(
                                window,
                                drag_weak,
                                DragState::is_dragging,
                                DragState::drag_move,
                                DragState::finish_drag,
                            );
                        }
                        if show_focus_ring {
                            paint_focus_ring(window, bounds, radius, accent);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        }

        let reset = show_reset.then(|| {
            let reset_hover = state.clone();
            let reset_click_state = state.clone();
            let reset_click_session = self.session.clone();
            let button = if self.compact {
                HikButton::new("caption-reset-position", "Reset subtitle position")
                    .small(true)
                    .icon(RESET_ICON)
            } else {
                HikButton::new("caption-reset-position", "Reset position")
                    .aria_label("Reset subtitle position")
                    .small(true)
            }
            .variant(ButtonVariant::Default)
            .disabled(!moved)
            .track_focus(&reset_focus)
            .tooltip(HikTooltip::new("Reset subtitle position").shortcut("R"))
            .on_click(move |_, window, cx| {
                reset_click_state.update(cx, |s, cx| {
                    s.reset_position(&reset_click_session, window, cx);
                });
            });

            div()
                .id("caption-reset-bar")
                .absolute()
                .top_0()
                .left_0()
                .py(px(5.))
                .block_mouse_except_scroll()
                .on_hover(move |over, _, cx| {
                    reset_hover.update(cx, |s, cx| {
                        if s.reset_hovered != *over {
                            s.reset_hovered = *over;
                            cx.notify();
                        }
                    });
                })
                .child(button)
                .into_any_element()
        });

        Stage {
            caption: caption.into_any_element(),
            reset,
            position,
            compact: self.compact,
            controls: self.controls,
            geometry,
        }
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn drag_persists_on_release_and_hover_reset_clears_position(cx: &mut gpui::TestAppContext) {
        use crate::{PageId, WindowSpec, player};
        use std::sync::Arc;
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(16, 9))
                ])));
                v.watch.state.paused = true;
                v.watch.state.tracks = Arc::new(player::Tracks {
                    boxed: true,
                    text: "Move this caption".into(),
                    ..Default::default()
                });
                cx.notify();
            })
        });
        draw(cx);
        let start = cx.debug_bounds("subtitle-caption").unwrap().center();
        let end = gpui::point(start.x - px(65.), start.y - px(95.));
        cx.simulate_mouse_move(start, None, Default::default());
        draw(cx);
        cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
        draw(cx);
        cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
        draw(cx);
        assert!(view.read_with(cx, |v, _| {
            v.preferences.snapshot().subtitle_position.is_none()
        }));
        cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
        draw(cx);
        let saved = view
            .read_with(cx, |v, _| v.preferences.snapshot().subtitle_position)
            .unwrap();
        assert!(saved[0] < 0.5 && saved[1] < 1.);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.caption.restore(Some(saved));
                cx.notify();
            })
        });
        draw(cx);
        let moved = cx.debug_bounds("subtitle-caption").unwrap().center();
        assert!(moved.x < start.x && moved.y < start.y);
        cx.simulate_mouse_move(moved, None, Default::default());
        draw(cx);
        let reset = cx.debug_bounds("caption-reset-position").unwrap().center();
        cx.simulate_mouse_move(reset, None, Default::default());
        draw(cx);
        cx.simulate_click(reset, Default::default());
        draw(cx);
        assert!(view.read_with(
            cx,
            |v, _| v.preferences.snapshot().subtitle_position.is_none()
                && !v.watch.caption.is_moved()
        ));
    }
    use hik_gpui::tokens::{ThemeId, contrast_ratio, mix_srgb, theme_tokens};

    fn assert_inside(inner: RectF, outer: RectF) {
        assert!(
            inner.x >= outer.x - 0.01 && inner.right() <= outer.right() + 0.01,
            "horizontal overflow: inner={inner:?}, outer={outer:?}"
        );
        assert!(
            inner.y >= outer.y - 0.01 && inner.bottom() <= outer.bottom() + 0.01,
            "vertical overflow: inner={inner:?}, outer={outer:?}"
        );
    }

    #[test]
    fn default_and_reset_restore_bottom_center_while_preserving_custom_position() {
        let mut caption = Caption::default();
        assert!(!caption.is_moved());
        assert_eq!(caption.normalized(), DEFAULT_POS);

        assert!(caption.set_normalized(NormalizedPos::new(0.25, 0.35)));
        assert!(caption.is_moved());
        assert_eq!(caption.normalized(), NormalizedPos { x: 0.25, y: 0.35 });

        // Out-of-range and non-finite coordinates clamp safely.
        assert!(caption.set_normalized(NormalizedPos::new(1.5, -0.4)));
        assert_eq!(caption.normalized(), NormalizedPos { x: 1.0, y: 0.0 });
        assert!(caption.set_normalized(NormalizedPos::new(f32::NAN, f32::INFINITY)));
        assert_eq!(caption.normalized(), DEFAULT_POS);

        let before = caption.generation;
        caption.reset();
        assert!(!caption.is_moved());
        assert_eq!(caption.normalized(), DEFAULT_POS);
        assert_ne!(caption.generation, before);
    }

    #[test]
    fn placement_avoids_controls_and_stays_bounded_across_resizes_and_modes() {
        let normal = RectF {
            x: 24.0,
            y: 84.0,
            w: 1280.0,
            h: 720.0,
        };
        let fullscreen = RectF {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let compact = RectF {
            x: 0.0,
            y: 0.0,
            w: 480.0,
            h: 270.0,
        };
        let compact_min = RectF {
            x: 0.0,
            y: 0.0,
            w: 320.0,
            h: 180.0,
        };

        // Default position centers horizontally and lifts cleanly above footer controls.
        let hidden = place_caption(normal, (360.0, 48.0), None, false, false);
        let shown = place_caption(normal, (360.0, 48.0), None, false, true);
        assert_inside(hidden, normal);
        assert_inside(shown, normal);
        assert!(((hidden.x + hidden.w * 0.5) - (normal.x + normal.w * 0.5)).abs() < 0.01);
        assert!(((shown.x + shown.w * 0.5) - (normal.x + normal.w * 0.5)).abs() < 0.01);
        assert!(shown.bottom() <= normal.bottom() - 82.0 + 0.01);
        assert!(shown.y < hidden.y);

        // Top-positioned cue stays clear of header controls when controls appear.
        let top_cue = Some(NormalizedPos { x: 0.5, y: 0.0 });
        let top_controls = place_caption(normal, (300.0, 40.0), top_cue, false, true);
        assert!(top_controls.y >= normal.y + 64.0 - 0.01);

        // Compact controls reserve top and bottom strips without pushing outside container.
        let compact_bottom = place_caption(compact_min, (220.0, 32.0), None, true, true);
        assert_inside(compact_bottom, compact_min);
        assert!(compact_bottom.bottom() <= compact_min.bottom() - 48.0 + 0.01);
        let compact_top = place_caption(compact_min, (220.0, 32.0), top_cue, true, true);
        assert_inside(compact_top, compact_min);
        assert!(compact_top.y >= compact_min.y + 46.0 - 0.01);

        // Custom corner position survives Fullscreen -> Compact -> Normal and longer cues.
        let corner = Some(NormalizedPos { x: 1.0, y: 0.0 });
        for (rect, is_compact, controls, cue_size) in [
            (fullscreen, false, false, (420.0, 64.0)),
            (compact, true, true, (260.0, 44.0)),
            (compact_min, true, true, (280.0, 72.0)),
            (normal, false, true, (900.0, 96.0)),
            (
                RectF {
                    x: 10.0,
                    y: 20.0,
                    w: 140.0,
                    h: 90.0,
                },
                true,
                true,
                (120.0, 60.0),
            ),
        ] {
            let placed = place_caption(rect, cue_size, corner, is_compact, controls);
            assert_inside(placed, rect);
        }
    }

    #[test]
    fn drag_preserves_grab_point_round_trips_both_axes_and_clamps_to_controls() {
        let container = RectF {
            x: 20.0,
            y: 60.0,
            w: 1000.0,
            h: 600.0,
        };
        let caption_size = (240.0, 44.0);
        let grab = (60.0, 18.0);

        // Dragging inside the safe zone round-trips to the exact grab-adjusted origin.
        let target_pointer = (380.0, 260.0);
        let dragged = position_from_drag(
            container,
            caption_size,
            false,
            true,
            target_pointer,
            grab,
            DEFAULT_POS,
        );
        let placed = place_caption(container, caption_size, Some(dragged), false, true);
        assert!((placed.x - (target_pointer.0 - grab.0)).abs() < 0.05);
        assert!((placed.y - (target_pointer.1 - grab.1)).abs() < 0.05);

        // Dragging far past every edge clamps cleanly inside container and outside controls.
        let past_top_left = position_from_drag(
            container,
            caption_size,
            false,
            true,
            (-500.0, -500.0),
            grab,
            DEFAULT_POS,
        );
        let tl = place_caption(container, caption_size, Some(past_top_left), false, true);
        assert_inside(tl, container);
        assert!(tl.y >= container.y + 64.0 - 0.01);

        let past_bottom_right = position_from_drag(
            container,
            caption_size,
            false,
            true,
            (5000.0, 5000.0),
            grab,
            DEFAULT_POS,
        );
        let br = place_caption(
            container,
            caption_size,
            Some(past_bottom_right),
            false,
            true,
        );
        assert_inside(br, container);
        assert!(br.bottom() <= container.bottom() - 82.0 + 0.01);
    }

    #[test]
    fn reset_bar_centers_above_caption_flips_below_near_top_and_stays_in_bounds() {
        let container = RectF {
            x: 16.0,
            y: 48.0,
            w: 960.0,
            h: 540.0,
        };
        let reset_size = (112.0, 38.0);

        // Near bottom: sits directly above the caption with 1px bridge overlap.
        let bottom_cap = place_caption(container, (300.0, 44.0), None, false, true);
        let above = place_reset_bar(container, bottom_cap, reset_size, false, true);
        assert_inside(above, container);
        assert!((above.bottom() - (bottom_cap.y + 1.0)).abs() < 0.01);
        assert!(above.y >= container.y + 64.0 - 0.01);

        // Near top with controls: flips cleanly below the caption.
        let top_cap = place_caption(
            container,
            (300.0, 44.0),
            Some(NormalizedPos { x: 0.5, y: 0.0 }),
            false,
            true,
        );
        let below = place_reset_bar(container, top_cap, reset_size, false, true);
        assert_inside(below, container);
        assert!((below.y - (top_cap.bottom() - 1.0)).abs() < 0.01);

        // Far right edge in Compact: reset button never clips off-screen.
        let compact = RectF {
            x: 0.0,
            y: 0.0,
            w: 320.0,
            h: 180.0,
        };
        let right_cap = place_caption(
            compact,
            (72.0, 28.0),
            Some(NormalizedPos { x: 1.0, y: 0.5 }),
            true,
            true,
        );
        let compact_reset = place_reset_bar(compact, right_cap, (112.0, 34.0), true, true);
        assert_inside(compact_reset, compact);
    }

    #[test]
    fn scale_clamps_to_60_200_and_grows_monotonically_across_modes() {
        assert_eq!(clamp_scale(0), 60);
        assert_eq!(clamp_scale(59), 60);
        assert_eq!(clamp_scale(100), 100);
        assert_eq!(clamp_scale(200), 200);
        assert_eq!(clamp_scale(400), 200);

        let steps = [60, 75, 90, 100, 110, 125, 150, 175, 200];
        for (height, compact) in [
            (180.0, true),
            (270.0, true),
            (540.0, false),
            (1080.0, false),
        ] {
            let mut prev = 0.0_f32;
            for scale in steps {
                let sz = font_size_px(height, scale, compact);
                assert!(
                    sz.is_finite() && sz > prev,
                    "height={height} scale={scale} sz={sz} prev={prev}"
                );
                prev = sz;
            }
        }
        assert!(font_size_px(f32::NAN, 100, false) > 0.0);
        assert!(font_size_px(0.0, 100, true) > 0.0);
    }

    #[test]
    fn text_normalization_and_accessibility_labels_handle_multiline_and_empty_cues() {
        assert_eq!(normalize_caption_text(""), "");
        assert_eq!(normalize_caption_text("   \r\n\t  \n "), "");
        assert_eq!(
            normalize_caption_text("\r\n  - First line  \r\n  - Second line \r\n\r\n"),
            "- First line\n- Second line"
        );
        assert_eq!(
            aria_caption_label("- First line\n- Second line"),
            "Subtitle: - First line - Second line"
        );
    }

    #[test]
    fn keyboard_dispatch_supports_reset_two_axis_nudge_and_drag_cancel() {
        for key in ["r", "0", "home", "backspace", "delete"] {
            assert_eq!(interpret_key(key, false, false), Some(CaptionKey::Reset));
        }
        assert_eq!(
            interpret_key("left", false, false),
            Some(CaptionKey::Nudge(-NUDGE_STEP, 0.0))
        );
        assert_eq!(
            interpret_key("up", true, false),
            Some(CaptionKey::Nudge(0.0, -NUDGE_FINE_STEP))
        );
        assert_eq!(
            interpret_key("escape", false, true),
            Some(CaptionKey::CancelDrag)
        );
        assert_eq!(interpret_key("escape", false, false), None);
        for player_key in ["space", "m", "f", "c", "p", "i"] {
            assert_eq!(interpret_key(player_key, false, false), None);
        }

        let mut caption = Caption::default();
        assert!(caption.nudge(caption.normalized(), -0.1, -0.2));
        assert_eq!(caption.normalized(), NormalizedPos { x: 0.4, y: 0.8 });
    }

    #[test]
    fn boxed_caption_keeps_wcag_aa_contrast_across_all_hik_themes_over_dark_and_bright_video() {
        let black_bg = gpui::black();
        let white_bg = gpui::white();
        for id in ThemeId::ALL {
            let theme = theme_tokens(id);
            let (bg, _, fg) = boxed_surface(&theme);
            let solid = with_alpha(bg, 1.0);
            for (scene, backdrop) in [("black", black_bg), ("white", white_bg)] {
                let effective_bg = mix_srgb(solid, backdrop, bg.a);
                let ratio = contrast_ratio(fg, effective_bg);
                assert!(
                    ratio >= 4.5,
                    "Theme {id:?} boxed caption failed WCAG AA over {scene} frame: {ratio:.2}:1"
                );
            }
        }
    }

    #[test]
    fn subtitle_hex_color_parser_accepts_valid_and_rejects_malformed() {
        assert!(parse_hex_color("#FFFFFF").is_some());
        assert!(parse_hex_color("#ffd43b").is_some());
        assert!(parse_hex_color("FFD43B").is_none());
        assert!(parse_hex_color("#FFF").is_none());
        assert!(parse_hex_color("#GGGGGG").is_none());
        assert!(crate::watch::is_valid_subtitle_color("#4DABF7"));
        assert!(!crate::watch::is_valid_subtitle_color("yellow"));
    }
}
