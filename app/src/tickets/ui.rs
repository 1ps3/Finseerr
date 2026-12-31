use super::*;
use gpui::{Bounds, Hsla, PathBuilder, Pixels, TextAlign, TextRun, canvas, font, point, rgb};
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
};
use std::collections::HashMap;

const WHITE: u32 = 0xfff0cc;
const SILVER: u32 = 0xd6dae4;
const GOLD: u32 = 0xe7c78c;
const GOLDEN_GLOW: u32 = 0xffcf5c;
const STAMP_RED: u32 = 0xd94848;

/// Subtle warm bulb-lit Box Office marquee framing for welcome & empty states.
pub(crate) fn box_office_marquee(
    eyebrow: impl Into<gpui::SharedString>,
    title: impl Into<gpui::SharedString>,
    subtitle: Option<gpui::SharedString>,
    t: &HikTheme,
) -> gpui::Div {
    let is_light = t.id.is_light();
    let frame_bg = if is_light {
        t.bg_well
    } else {
        Hsla::from(rgb(0x16120c)).opacity(0.86)
    };
    let border_col = Hsla::from(rgb(GOLD)).opacity(if is_light { 0.45 } else { 0.34 });
    let bulb_row = |offset: usize| {
        let mut row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(6.));
        for i in 0..15usize {
            let bright = (i + offset).is_multiple_of(2);
            let bulb = Hsla::from(rgb(if bright { 0xffe49e } else { 0xe7b95c }))
                .opacity(if bright { 0.85 } else { 0.45 });
            row = row.child(div().size(px(3.5)).rounded_full().bg(bulb));
        }
        row
    };
    div()
        .w_full()
        .rounded(px(12.))
        .bg(frame_bg)
        .border_1()
        .border_color(border_col)
        .px(px(14.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(bulb_row(0))
        .child(
            div()
                .w_full()
                .px(px(6.))
                .py(px(4.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_role(TextRole::Eyebrow, t)
                        .text_color(rgb(if is_light { 0x8a611b } else { GOLD }))
                        .child(eyebrow.into()),
                )
                .child(
                    div()
                        .text_role(TextRole::Title, t)
                        .text_center()
                        .child(title.into()),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .max_w(px(380.))
                            .text_role(TextRole::Secondary, t)
                            .text_center()
                            .child(sub),
                    )
                }),
        )
        .child(bulb_row(1))
}

// Decode off the UI thread and retain plates in Book's persistent cache so
// opening/closing modals or toggling filters never flickers or drops images.
struct TicketPlate {
    path: Option<PathBuf>,
    serial: usize,
    cinema: bool,
    view: PlateView,
    stamps: Vec<StampKind>,
    stamp_seed: u64,
    cache: Rc<std::cell::RefCell<PlateCache>>,
}

fn stamps_bitmask(stamps: &[StampKind]) -> u8 {
    let mut mask = 0u8;
    for &s in stamps {
        mask |= 1u8 << (s as u8);
    }
    mask
}

impl TicketPlate {
    fn image(
        self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<gpui::RenderImage>> {
        if !window.content_mask().bounds.intersects(&bounds) {
            return None;
        }
        let key = PlateKey {
            serial: self.serial,
            view: self.view,
            stamps_mask: stamps_bitmask(&self.stamps),
            has_file: self.path.is_some(),
        };
        let torn = self.view != PlateView::Sidebar;
        let source_width = if torn { plate::TORN_W } else { plate::TICKET_W } * plate::SCALE;
        let width = (bounds.size.width.as_f32() * window.scale_factor())
            .round()
            .clamp(1., source_width) as u32;
        let cached = self.cache.borrow().images.get(&key).cloned();
        // Keep displaying the previous fit during resize. Only one job and
        // one cached texture per placement, even during a continuous drag.
        if cached
            .as_ref()
            .is_some_and(|image| image.size(0).width.0 == width as i32)
            || !self.cache.borrow_mut().in_flight.insert(key.clone())
        {
            return cached;
        }
        let cache = self.cache;
        let work = cx.background_executor().spawn(async move {
            plate::load(
                self.path.as_deref(),
                self.serial,
                self.cinema,
                torn.then_some((self.stamps.as_slice(), self.stamp_seed)),
                width,
            )
        });
        window
            .spawn(cx, async move |cx| {
                let image = work.await;
                let _ = cx.update(|window, cx| {
                    let mut c = cache.borrow_mut();
                    c.in_flight.remove(&key);
                    if let Some(old) = c.images.insert(key, image) {
                        cx.drop_image(old, Some(window));
                    }
                    window.refresh();
                });
            })
            .detach();
        cached
    }
}

fn ticket_run(text: &str, serif: bool, color: Hsla) -> TextRun {
    TextRun {
        len: text.len(),
        font: font(if serif { "Georgia" } else { "Arial" }).bold(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

// Trace both pieces in the same coordinates as the paper and lettering.
// Mirror the outside corners and punch, but keep the shared torn edge.
fn paint_ticket_highlight(
    serial: usize,
    pose: plate::TearPose,
    offset: gpui::Point<Pixels>,
    scale: f32,
    color: Hsla,
    w: &mut Window,
) {
    use plate::{
        CORNER_RADIUS, Piece, SIDE_NOTCH, TEAR_NOTCH, TEAR_PITCH, TEAR_X, TICKET_H, TICKET_W,
    };

    let arc = |path: &mut PathBuilder, radius: f32, sweep, to| {
        let r = px(radius * scale);
        path.arc_to(point(r, r), px(0.), false, sweep, to);
    };
    let mid = TICKET_H * 0.5;
    // Light catches the top of the raised paper and fades across the poster.
    // The fine edge stays the same width when the grid changes columns.
    for (mut path, top, bottom) in [
        (PathBuilder::fill(), 0.13, 0.),
        (PathBuilder::stroke(px(4.)), 0.17, 0.035),
        (PathBuilder::stroke(px(1.15)), 0.80, 0.25),
    ] {
        for piece in [Piece::Main, Piece::Stub] {
            let main = piece == Piece::Main;
            let at = |x, y| {
                let (x, y) = pose.map_point(piece, x, y);
                offset + point(px(x * scale), px(y * scale))
            };
            let outer = |inset, y| at(if main { inset } else { TICKET_W - inset }, y);
            let notch_x = if main {
                TEAR_X - TEAR_NOTCH
            } else {
                TEAR_X + TEAR_NOTCH
            };
            path.move_to(outer(CORNER_RADIUS, 0.));
            path.line_to(at(notch_x, 0.));
            arc(&mut path, TEAR_NOTCH, !main, at(TEAR_X, TEAR_NOTCH));
            for y in (0..TICKET_H as usize).step_by(TEAR_PITCH) {
                let y = y as f32;
                if y > TEAR_NOTCH && y < TICKET_H - TEAR_NOTCH {
                    path.line_to(at(plate::tear_x(serial, y), y));
                }
            }
            path.line_to(at(TEAR_X, TICKET_H - TEAR_NOTCH));
            arc(&mut path, TEAR_NOTCH, !main, at(notch_x, TICKET_H));
            path.line_to(outer(CORNER_RADIUS, TICKET_H));
            arc(
                &mut path,
                CORNER_RADIUS,
                main,
                outer(0., TICKET_H - CORNER_RADIUS),
            );
            path.line_to(outer(0., mid + SIDE_NOTCH));
            arc(&mut path, SIDE_NOTCH, !main, outer(0., mid - SIDE_NOTCH));
            path.line_to(outer(0., CORNER_RADIUS));
            arc(&mut path, CORNER_RADIUS, main, outer(CORNER_RADIUS, 0.));
            path.close();
        }
        if let Ok(path) = path.build() {
            w.paint_path(
                path,
                gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(color.opacity(top), 0.),
                    gpui::linear_color_stop(color.opacity(bottom), 1.),
                ),
            );
        }
    }
}

impl Ticket {
    pub(super) fn caption(&self) -> String {
        format!(
            "{}, {} cinema {:02}, seat {}, screening {}, {} at {}, {}",
            self.title,
            if self.golden {
                "Golden Cinema Edition"
            } else if self.cinema {
                "Cinema Edition"
            } else {
                "standard"
            },
            self.display_cinema_number(),
            self.display_seat(),
            self.screening,
            self.date,
            self.time,
            self.quality,
        )
    }

    // Keep short titles on a single line. Give longer ones two rows before
    // reducing the type, and keep the complete title in the accessible caption.
    pub(super) fn title_layout(&self, scale: f32, w: &Window) -> Option<gpui::WrappedLine> {
        let mut title = self.title.replace(['\n', '\r'], " ");
        if self.cinema {
            title = title.to_uppercase();
        }
        let text: gpui::SharedString = title.into();
        let color = rgb(if self.cinema { WHITE } else { 0xffffff }).into();
        let runs = [ticket_run(&text, true, color)];
        let system = w.text_system();
        let width = px(if self.cinema { 440. } else { 416. } * scale);
        let large = (46. * scale).max(13.);
        let min = (26. * scale).max(12.).min(38. * scale);
        let measured = system
            .shape_line(text.clone(), px(large), &runs, None)
            .width;
        let fit = large * (width / measured.max(px(1.)));
        let single_line = fit >= large * 0.8;
        let mut size = if single_line {
            fit.min(large)
        } else {
            (fit * 2.).min(38. * scale)
        }
        .max(min);
        loop {
            let line = system
                .shape_text(text.clone(), px(size), &runs, Some(width), Some(2))
                .ok()?
                .pop()?;
            // Fractional advances can push the final word onto a new row
            // after resizing. Retry one step down before accepting the wrap.
            if line.content_width() <= width
                && (!single_line || line.row_count() == 1 || size <= min)
            {
                return Some(line);
            }
            if size <= min {
                let (short, styles) = system
                    .line_wrapper(runs[0].font.clone(), px(min))
                    .truncate_wrapped_line(text, width, 2, "…", &runs, gpui::TruncateFrom::End);
                return system
                    .shape_text(short, px(min), &styles, Some(width), Some(2))
                    .ok()?
                    .pop();
            }
            size = (size - 1.).max(min);
        }
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        shimmer: f32,
        torn: bool,
        highlight: Option<Hsla>,
        w: &mut Window,
        cx: &mut App,
    ) {
        let (canvas_w, canvas_h) = if torn {
            (plate::TORN_W, plate::TORN_H)
        } else {
            (plate::TICKET_W, plate::TICKET_H)
        };
        let scale =
            (bounds.size.width.as_f32() / canvas_w).min(bounds.size.height.as_f32() / canvas_h);
        if scale <= 0. {
            return;
        }
        let pose = torn.then(|| plate::TearPose::for_ticket(self.serial));
        let offset = point(
            bounds.origin.x + px((bounds.size.width.as_f32() - canvas_w * scale) * 0.5),
            bounds.origin.y + px((bounds.size.height.as_f32() - canvas_h * scale) * 0.5),
        );
        if let (Some(pose), Some(color)) = (pose, highlight) {
            paint_ticket_highlight(self.serial, pose, offset, scale, color, w);
        }
        self.paint_piece(None, offset, scale, pose, shimmer, w, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_piece(
        &self,
        only: Option<plate::Piece>,
        offset: gpui::Point<Pixels>,
        scale: f32,
        pose: Option<plate::TearPose>,
        shimmer: f32,
        w: &mut Window,
        cx: &mut App,
    ) {
        if scale <= 0. {
            return;
        }
        if self.golden {
            self.paint_sparkles(only, offset, scale, pose, shimmer, w);
        }
        let shadow = gpui::black().opacity(0.85);
        let shadow_offset = point(px(0.), px(1.));
        if only != Some(plate::Piece::Stub)
            && let Some(title) = self.title_layout(scale, w)
        {
            let (x, y, align) = if self.cinema {
                (270., 118., TextAlign::Center)
            } else {
                (31. + 208., 78., TextAlign::Left)
            };
            let (x, y) = pose.map_or((x, y), |p| p.map_point(plate::Piece::Main, x, y));
            let line_height = title.font_size() * 1.08;
            let origin = offset
                + point(
                    px(x * scale) - title.wrap_width.unwrap_or_default() * 0.5,
                    px(y * scale) - title.size(line_height).height * 0.5,
                );
            // Reuse GPUI's shaped layout for a dark ink shadow over bright posters.
            if let Ok(lines) = w.text_system().shape_text(
                title.text.clone(),
                title.font_size(),
                &[ticket_run(&title.text, true, shadow)],
                title.wrap_width,
                Some(2),
            ) && let Some(ink) = lines.first()
            {
                let _ = ink.paint(origin + shadow_offset, line_height, align, None, w, cx);
            }
            let _ = title.paint(origin, line_height, align, None, w, cx);
        }

        if !self.cinema && only != Some(plate::Piece::Main) {
            self.paint_barcode(offset, scale, pose, w);
        }
        let mut label = |text: &str,
                         x: f32,
                         y: f32,
                         size: f32,
                         max: f32,
                         serif: bool,
                         color: u32,
                         left: bool| {
            let piece = if x < plate::TEAR_X {
                plate::Piece::Main
            } else {
                plate::Piece::Stub
            };
            if let Some(filter) = only
                && filter != piece
            {
                return;
            }
            let text: gpui::SharedString = text.replace(['\n', '\r'], " ").into();
            let runs = [ticket_run(&text, serif, rgb(color).into())];
            let mut height = size;
            let mut line = w
                .text_system()
                .shape_line(text.clone(), px(height), &runs, None);
            let limit = max * scale;
            if line.width.as_f32() > limit {
                height *= limit / line.width.as_f32();
                line = w.text_system().shape_line(text, px(height), &runs, None);
            }
            let width = line.width.as_f32();
            let origin = if let Some(pose) = pose {
                let width_logical = width / scale;
                let anchor_x = if left { x + width_logical * 0.5 } else { x };
                let (ax, ay) = pose.map_point(piece, anchor_x, y);
                offset + point(px(ax * scale - width * 0.5), px(ay * scale - height * 0.65))
            } else {
                offset
                    + point(
                        px(if left {
                            x * scale
                        } else {
                            x * scale - width * 0.5
                        }),
                        px(y * scale - height * 0.65),
                    )
            };
            let ink = w.text_system().shape_line(
                line.text.clone(),
                px(height),
                &[ticket_run(&line.text, serif, shadow)],
                None,
            );
            let _ = ink.paint(
                origin + shadow_offset,
                px(height * 1.30),
                TextAlign::Left,
                None,
                w,
                cx,
            );
            let _ = line.paint(origin, px(height * 1.30), TextAlign::Left, None, w, cx);
        };
        // The engraving scales with the paper, but the small print needs
        // optical sizes of its own. Use shorter legends on the narrow rail.
        let compact = scale < 0.55;
        let small = (16. * scale).max(10.).min(32. * scale);
        let body = (19. * scale).max(12.).min(35. * scale);
        let number = (25. * scale).max(13.).min(36. * scale);
        let cinema_num = format!("{:02}", self.display_cinema_number());
        let seat = self.display_seat();
        if self.cinema {
            label(
                if self.golden {
                    "GOLDEN EDITION"
                } else {
                    "CINEMA EDITION"
                },
                270.,
                45.,
                (18. * scale).max(small),
                if scale < 0.40 { 310. } else { 204. },
                false,
                if self.golden { 0xffdf78 } else { WHITE },
                false,
            );
            label(
                &format!("{}   ✦   {}", self.date, self.time),
                270.,
                193.,
                body,
                398.,
                false,
                WHITE,
                false,
            );
            label("CINEMA", 628., 45., small, 117., false, GOLD, false);
            label(
                &cinema_num,
                628.,
                83.,
                52. * scale,
                103.,
                true,
                WHITE,
                false,
            );
            label("✦", 628., 121., 20. * scale, 28., false, GOLD, false);
            if compact {
                label(
                    &format!("SEAT {seat}"),
                    628.,
                    156.,
                    body,
                    118.,
                    false,
                    WHITE,
                    false,
                );
            } else {
                label("SEAT", 628., 142., small, 116., false, GOLD, false);
                label(&seat, 628., 168., number, 116., false, WHITE, false);
            }
            label(&self.quality, 628., 197., small, 116., false, GOLD, false);
        } else {
            label(&self.quality, 33., 136., body, 229., false, 0xdce4ef, true);
            label(
                &format!("{}   {}", self.date, self.time),
                33.,
                195.,
                body,
                405.,
                false,
                0xffffff,
                true,
            );
            label("CINEMA", 630., 39., small, 135., false, 0xe4dcd2, false);
            label(
                &cinema_num,
                630.,
                91.,
                74. * scale,
                130.,
                false,
                0xffffff,
                false,
            );
            label(
                &format!("SEAT {seat}"),
                630.,
                204.,
                body,
                146.,
                false,
                0xffffff,
                false,
            );
        }
    }

    pub(super) fn barcode_bars(
        serial: usize,
        offset: gpui::Point<Pixels>,
        scale: f32,
        pose: Option<plate::TearPose>,
        dpr: f32,
    ) -> Vec<Bounds<Pixels>> {
        if scale <= 0. {
            return Vec::new();
        }
        let dpr = dpr.max(1.);
        let snap = |v: f32| (v * dpr).round() / dpr;
        let (cx, cy) = pose.map_or((630., 162.), |p| {
            p.map_point(plate::Piece::Stub, 630., 162.)
        });
        let top = snap(offset.y.as_f32() + (cy - 18.) * scale);
        let bottom = snap(offset.y.as_f32() + (cy + 18.) * scale);
        let bar_h = (bottom - top).max(1. / dpr);
        let pitch_dev = 4. * scale * dpr;
        let stride = if pitch_dev < 3. {
            (3. / pitch_dev.max(0.25)).ceil() as usize
        } else {
            1
        };
        let count = 29usize.div_ceil(stride);
        let span = ((count.saturating_sub(1)) * stride) as f32 * 4.;
        let eff_pitch_dev = pitch_dev * stride as f32;
        let max_wide_dev = (eff_pitch_dev.floor() - 1.).max(1.);
        let wide_dev = (eff_pitch_dev * 0.56).round().clamp(1., max_wide_dev);
        let thin_dev = (eff_pitch_dev * 0.24)
            .round()
            .clamp(1., if wide_dev >= 2. { wide_dev - 1. } else { 1. });
        let mut bars = Vec::with_capacity(count);
        for idx in 0..count {
            let i = (idx * stride) as u32;
            let wide = (serial.rotate_left(i) % 7) < 3;
            let bar_w = (if wide { wide_dev } else { thin_dev }) / dpr;
            let center_x = offset.x.as_f32() + (cx - span * 0.5 + i as f32 * 4.) * scale;
            let left = snap(center_x - bar_w * 0.5);
            bars.push(Bounds::new(
                point(px(left), px(top)),
                gpui::size(px(bar_w), px(bar_h)),
            ));
        }
        bars
    }

    fn paint_barcode(
        &self,
        offset: gpui::Point<Pixels>,
        scale: f32,
        pose: Option<plate::TearPose>,
        w: &mut Window,
    ) {
        let ink: Hsla = rgb(0xf6f3ea).into();
        for bar in Self::barcode_bars(self.serial, offset, scale, pose, w.scale_factor()) {
            w.paint_quad(gpui::fill(bar, ink));
        }
    }

    fn paint_sparkles(
        &self,
        only: Option<plate::Piece>,
        offset: gpui::Point<Pixels>,
        scale: f32,
        pose: Option<plate::TearPose>,
        shimmer: f32,
        w: &mut Window,
    ) {
        if scale <= 0. {
            return;
        }
        let shimmer = if shimmer.is_finite() {
            shimmer.max(0.)
        } else {
            0.
        };
        // Scatter woven 4-point gold sparkles across the ticket body and stub,
        // matching the golden curtains while keeping clear of the ticket notches and tear.
        let star_scale = ((plate::TICKET_W * scale) / 420.).clamp(0.42, 1.25);
        let seed = (self.serial as u32).wrapping_mul(0x9e37_79b9);
        for idx in 0..18usize {
            let h1 = ((idx as u32).wrapping_mul(2_654_435_761) ^ seed) as f32 / u32::MAX as f32;
            let h2 = ((idx as u32).wrapping_mul(2_246_822_519) ^ seed.rotate_left(13)) as f32
                / u32::MAX as f32;
            let mut u = 0.055 + 0.89 * ((idx as f32 * 0.618_034 + h1 * 0.27).fract());
            let v = 0.12 + 0.76 * ((idx as f32 * 0.381_966 + h2 * 0.31).fract());
            // Keep clear of the perforation tear line around x = 540/720 (0.75).
            if (u - 0.75).abs() < 0.036 {
                u = if u < 0.75 { 0.705 } else { 0.795 };
            }
            // Keep clear of the left/right side semicircular notches around y = 0.5.
            if !(0.065..=0.935).contains(&u) && (v - 0.5).abs() < 0.16 {
                u = if u < 0.5 { 0.085 } else { 0.915 };
            }
            let sx = plate::TICKET_W * u;
            let sy = plate::TICKET_H * v;
            let piece = if sx < plate::TEAR_X {
                plate::Piece::Main
            } else {
                plate::Piece::Stub
            };
            if let Some(filter) = only
                && filter != piece
            {
                continue;
            }
            let speed = 1.6 + 1.8 * h1;
            let phase = self.serial as f32 * 1.37 + idx as f32 * 2.13;
            let twinkle = if shimmer <= 0. {
                0.55 + 0.35 * (idx as f32 * 1.9 + self.serial as f32).sin().abs()
            } else {
                let wave = (shimmer * speed + phase).sin() * 0.5 + 0.5;
                wave * wave * wave
            };
            // Keep the shine on the artwork without whitening the small print.
            let near_label = match piece {
                plate::Piece::Main => {
                    (sy > 165. && (sx - 270.).abs() < 203.)
                        || (sy < 68. && (sx - 270.).abs() < 117.)
                }
                plate::Piece::Stub => (sx - 628.).abs() < 62.,
            };
            let alpha = twinkle * if near_label { 0.16 } else { 0.92 };
            if alpha < 0.04 {
                continue;
            }
            let (tx, ty, rot) = if let Some(pose) = pose {
                let (mx, my) = pose.map_point(piece, sx, sy);
                (mx, my, pose.angle(piece))
            } else {
                (sx, sy, 0.)
            };
            let center = offset + point(px(tx * scale), px(ty * scale));
            let arm = (3.4 + 4.8 * twinkle) * star_scale;
            let waist = arm * 0.22;
            let (cr, sr) = (rot.cos(), rot.sin());
            let pt = |dx: f32, dy: f32| {
                point(
                    center.x + px(dx * cr - dy * sr),
                    center.y + px(dx * sr + dy * cr),
                )
            };
            let mut star = PathBuilder::fill();
            star.move_to(pt(0., -arm));
            star.line_to(pt(waist, -waist));
            star.line_to(pt(arm, 0.));
            star.line_to(pt(waist, waist));
            star.line_to(pt(0., arm));
            star.line_to(pt(-waist, waist));
            star.line_to(pt(-arm, 0.));
            star.line_to(pt(-waist, -waist));
            star.close();
            if let Ok(path) = star.build() {
                let tint = if idx % 3 == 0 { 0xfffbe0 } else { 0xffdf78 };
                w.paint_path(path, Hsla::from(rgb(tint)).opacity(alpha));
            }
            let core = px((1.0 + 1.1 * twinkle) * star_scale);
            w.paint_quad(gpui::fill(
                Bounds::new(
                    point(center.x - core, center.y - core),
                    gpui::size(core * 2., core * 2.),
                ),
                Hsla::from(rgb(0xffffff)).opacity(alpha * 0.9),
            ));
        }
    }

    fn note_bubble(
        &self,
        card_w: f32,
        card_h: f32,
        t: &HikTheme,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let note = self.note.trim();
        if note.is_empty() {
            return None;
        }

        let paper = match (self.cinema || self.golden, t.id.is_light()) {
            (true, true) => rgb(0xffedc9),
            (true, false) => rgb(0x392e20),
            (false, true) => rgb(0xe5eaf2),
            (false, false) => rgb(0x272d38),
        };
        let tail_h = 6.;
        // Tuck the tip into the torn paper's gutter. Even a full-width note
        // must clear the rating, which ends 2 px above the bottom of the slot.
        let overlap = (card_h * 0.06).round().min(tail_h + 2.);
        let tail = canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let tip = bounds.origin + point(px(20.).min(bounds.size.width * 0.5), px(0.));
                let at = |x, y| tip + point(px(x), px(y));
                let mut path = PathBuilder::fill();
                path.move_to(at(-6., tail_h));
                path.cubic_bezier_to(at(0., 0.), at(-3., tail_h), at(-2., 0.));
                path.cubic_bezier_to(at(6., tail_h), at(2., 0.), at(3., tail_h));
                // Overpaint the join to avoid a seam at fractional display scales.
                path.line_to(at(6., tail_h + 1.));
                path.line_to(at(-6., tail_h + 1.));
                path.close();
                if let Ok(path) = path.build() {
                    w.paint_path(path, paper);
                }
            },
        )
        .absolute()
        .left_0()
        .top(px(-tail_h))
        .w_full()
        .h(px(tail_h + 1.));

        let note_text = gpui::SharedString::from(note.to_owned());
        Some(
            HikTooltip::new(note_text.clone()).attach(
                div()
                    .id(format!("ticket-note-bubble-{}", self.serial))
                    .debug_selector(|| "ticket-note-bubble".into())
                    .relative()
                    .flex()
                    .max_w(px(card_w - 24.))
                    .ml(px(12.))
                    .mt(px(tail_h - overlap))
                    .px(px(11.))
                    .py(px(6.))
                    .rounded(px(12.))
                    .bg(paper)
                    .shadow(vec![gpui::BoxShadow {
                        color: t.shadow_drop_card,
                        offset: point(px(0.), px(2.)),
                        blur_radius: px(6.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(tail)
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px(card_w - 24.))
                            .text_role(TextRole::Secondary, t)
                            .text_color(t.text_primary)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(note_text),
                    ),
            ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_ticket(
        &self,
        dir: Option<&Path>,
        sparkle_epoch: Instant,
        shimmer_mode: GoldenShimmer,
        view: PlateView,
        highlight: Option<Hsla>,
        stamps: Vec<StampKind>,
        cache: Rc<std::cell::RefCell<PlateCache>>,
    ) -> impl IntoElement + use<> {
        let torn = view != PlateView::Sidebar;
        let ticket = self.clone();
        let path = dir.map(|d| plate::path(d, self.serial));
        let stamp_seed = self.effective_stamp_seed();
        let surface = div()
            .id(("ticket", self.serial))
            .role(gpui::Role::Group)
            .aria_label(self.caption())
            .relative()
            .w_full()
            .max_w(px(if torn { plate::TORN_W } else { plate::TICKET_W }))
            .aspect_ratio(if torn {
                plate::TORN_W / plate::TORN_H
            } else {
                3.
            })
            .flex_none()
            .when(!torn, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset(px(8.))
                        .bg(rgb(if self.cinema { 0x091e20 } else { 0x0b1726 }))
                        .rounded(px(6.)),
                )
            });
        let plate = TicketPlate {
            path,
            serial: ticket.serial,
            cinema: ticket.cinema,
            view,
            stamps,
            stamp_seed,
            cache,
        };
        surface.child(
            canvas(
                move |bounds, w, cx| plate.image(bounds, w, cx),
                move |bounds, image, w, cx| {
                    if !w.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    if let Some(image) = image {
                        let _ = w.paint_image(bounds, bounds, Default::default(), image, 0, false);
                    }
                    let reduced = HikUiState::window_snapshot(w, cx).reduced_motion;
                    let animate =
                        ticket.golden && !reduced && shimmer_mode.is_active(Instant::now());
                    let shimmer = if animate {
                        sparkle_epoch.elapsed().as_secs_f32()
                    } else {
                        0.
                    };
                    ticket.paint(bounds, shimmer, torn, highlight, w, cx);
                    if animate && w.is_visible() && !hik_gpui::backend::system::resident(cx) {
                        w.request_animation_frame();
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

#[derive(gpui::IntoElement)]
struct RipTicketElement {
    preview: RipPreview,
    pose: TicketRipPose,
    reduced_motion: bool,
}

fn paint_rip_flecks(
    serial: usize,
    seam_origin: gpui::Point<Pixels>,
    scale: f32,
    pose: &TicketRipPose,
    w: &mut Window,
) {
    let dur = pose.tear_end - pose.tear_start;
    if dur <= 0.01 || pose.fleck_boost <= 0. || pose.card_opacity <= 0.01 {
        return;
    }
    let base_seed = plate::splitmix32((serial as u32).wrapping_mul(0x9e37_79b9) ^ 0x1234_5678);
    for i in 0..16u32 {
        let s = plate::splitmix32(base_seed ^ (i + 1).wrapping_mul(0x9e37_79b9));
        let spawn_at = 0.04 + (i as f32 / 16.) * 0.90;
        let birth = pose.tear_start + spawn_at * dur;
        let age = pose.elapsed - birth;
        let life = 0.42 + plate::hash01(s, 6) * 0.36;
        if age < 0. || age > life {
            continue;
        }
        let u = age / life;
        let alpha = (1. - u * u) * 0.88 * pose.card_opacity;
        if alpha <= 0.02 {
            continue;
        }
        let y0 = plate::TEAR_NOTCH
            + ((i as f32 + 0.35) / 16.) * (plate::TICKET_H - plate::TEAR_NOTCH * 2.);
        let vx = (22. + plate::hash01(s, 1) * 64.) * pose.fleck_boost;
        let vy = (-24. - plate::hash01(s, 2) * 36.) * pose.fleck_boost;
        let spin = (plate::hash01(s, 3) - 0.5) * 11.;
        let fw = (2.3 + plate::hash01(s, 4) * 2.8) * scale * 0.5;
        let fh = (1.4 + plate::hash01(s, 5) * 1.9) * scale * 0.5;
        let x = plate::tear_x(serial, y0) + vx * age;
        let y = y0 + vy * age + 135. * age * age;
        let center = seam_origin + point(px(x * scale), px(y * scale));
        let ang = spin * age;
        let (c, sn) = (ang.cos(), ang.sin());
        let pt = |dx: f32, dy: f32| {
            point(
                center.x + px(dx * c - dy * sn),
                center.y + px(dx * sn + dy * c),
            )
        };
        let mut quad = PathBuilder::fill();
        quad.move_to(pt(-fw, -fh));
        quad.line_to(pt(fw, -fh));
        quad.line_to(pt(fw, fh));
        quad.line_to(pt(-fw, fh));
        quad.close();
        if let Ok(path) = quad.build() {
            let color = if i.is_multiple_of(3) { GOLD } else { 0xefe3c8 };
            w.paint_path(path, Hsla::from(rgb(color)).opacity(alpha));
        }
    }
}

fn paint_tear_seam_cue(
    serial: usize,
    seam_origin: gpui::Point<Pixels>,
    scale: f32,
    pose: &TicketRipPose,
    w: &mut Window,
) {
    let rip = pose.rip_progress;
    if rip <= 0.02 || rip >= 0.98 || pose.card_opacity <= 0.01 {
        return;
    }
    let pulse = (rip * std::f32::consts::PI).sin();
    let y_rip = plate::TEAR_NOTCH + rip * (plate::TICKET_H - plate::TEAR_NOTCH * 2.);
    let x_rip = plate::tear_x(serial, y_rip);
    let center = seam_origin + point(px(x_rip * scale), px(y_rip * scale));
    if pose.show_spark {
        let arm = px(6.5 * pulse);
        let waist = arm * 0.28;
        let mut spark = PathBuilder::fill();
        spark.move_to(point(center.x, center.y - arm));
        spark.line_to(point(center.x + waist, center.y - waist));
        spark.line_to(point(center.x + arm, center.y));
        spark.line_to(point(center.x + waist, center.y + waist));
        spark.line_to(point(center.x, center.y + arm));
        spark.line_to(point(center.x - waist, center.y + waist));
        spark.line_to(point(center.x - arm, center.y));
        spark.line_to(point(center.x - waist, center.y - waist));
        spark.close();
        if let Ok(path) = spark.build() {
            w.paint_path(
                path,
                Hsla::from(rgb(0xffe082)).opacity(0.92 * pulse * pose.card_opacity),
            );
        }
        return;
    }
    // Soft two-ring warm paper-fiber tension cue at the tearing perforation tooth.
    for (radius_mul, color, alpha) in [(11.5, GOLD, 0.20), (5.0, WHITE, 0.58)] {
        let r = px(radius_mul * scale * (0.65 + 0.35 * pulse));
        let mut circle = PathBuilder::fill();
        let steps = 16usize;
        for s in 0..steps {
            let a = (s as f32 / steps as f32) * std::f32::consts::TAU;
            let p = point(center.x + r * a.cos(), center.y + r * a.sin());
            if s == 0 {
                circle.move_to(p);
            } else {
                circle.line_to(p);
            }
        }
        circle.close();
        if let Ok(path) = circle.build() {
            w.paint_path(
                path,
                Hsla::from(rgb(color)).opacity(alpha * pulse * pose.card_opacity),
            );
        }
    }
}

impl RenderOnce for RipTicketElement {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let serial = self.preview.ticket.serial;
        let cinema = self.preview.ticket.cinema;
        let cinema_number = self.preview.ticket.display_cinema_number();
        let seat = self.preview.ticket.display_seat();
        let quality = self.preview.ticket.quality.clone();
        let style = self.pose.style;
        let art = self.preview.art.clone();
        let art_rev = self.preview.art_revision;
        let rip_stamps: Vec<StampKind> = self
            .preview
            .ticket
            .stamps(1)
            .into_iter()
            .map(|s| s.kind)
            .collect();
        let rip_seed = self.preview.ticket.effective_stamp_seed();
        let scale = 378. / plate::TICKET_W;
        let display_scale = scale * window.scale_factor();
        let key = gpui::SharedString::from(format!(
            "ticket-rip-halves-{serial}-{art_rev}-{}-{cinema_number}-{seat}-{quality}-{display_scale}",
            style as u8
        ));
        let halves = window.use_keyed_state(
            key,
            cx,
            |window, cx: &mut Context<Option<plate::RipHalves>>| {
                let seat_bg = seat.clone();
                let quality_bg = quality.clone();
                let work = cx.background_executor().spawn(async move {
                    plate::render_rip_halves(
                        serial,
                        cinema,
                        cinema_number,
                        &seat_bg,
                        &quality_bg,
                        style,
                        art.as_ref(),
                        &rip_stamps,
                        rip_seed,
                        display_scale,
                    )
                });
                cx.spawn_in(window, async move |this, cx| {
                    let rendered = work.await;
                    let _ = cx.update(|window, cx| {
                        let _ = this.update(cx, |slot, cx| {
                            *slot = Some(rendered);
                            cx.notify();
                        });
                        window.refresh();
                    });
                })
                .detach();
                cx.on_release(|slot, cx| {
                    if let Some(h) = slot.take() {
                        cx.drop_image(h.main, None);
                        cx.drop_image(h.stub, None);
                    }
                })
                .detach();
                None
            },
        );
        let total_w = plate::RIP_TOTAL_W * scale;
        let total_h = plate::RIP_TOTAL_H * scale;
        let pose = self.pose;
        let (main_art, main_frame, main_frame_deg, stub_art, stub_frame) =
            if let Some(h) = halves.read(cx).as_ref() {
                let mf = plate::rip_main_frame_index(pose.main_rot_deg, h.main_frames);
                let mdeg = plate::rip_main_frame_deg(mf, h.main_frames);
                let sf = plate::rip_stub_frame_index(&pose, h.stub_frames);
                (Some(h.main.clone()), mf, mdeg, Some(h.stub.clone()), sf)
            } else {
                (None, 0, 0., None, 0)
            };
        let main_ticket = self.preview.ticket.clone();
        let stub_ticket = self.preview.ticket.clone();
        let epoch = self.preview.sparkle_epoch;
        let reduced = self.reduced_motion;
        let stub_pivot = plate::rip_stub_pivot(pose.style);
        let main_tear_pose = plate::TearPose::for_rip(main_frame_deg, stub_pivot, 0.);
        let stub_tear_pose = plate::TearPose::for_rip(0., stub_pivot, pose.stub_rot_deg);

        let main_left = (plate::RIP_PAD + plate::RIP_MAIN_LEFT + pose.main_dx) * scale;
        let main_top = (plate::RIP_PAD + plate::RIP_MAIN_TOP + pose.main_dy) * scale;
        let main_layer = div()
            .absolute()
            .left(px(main_left))
            .top(px(main_top))
            .w(px(plate::RIP_MAIN_W * scale))
            .h(px(plate::RIP_MAIN_H * scale))
            .opacity(pose.card_opacity)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        if let Some(art) = &main_art {
                            let _ = w.paint_image(
                                bounds,
                                bounds,
                                Default::default(),
                                art.clone(),
                                main_frame,
                                false,
                            );
                        }
                        let shimmer = if main_ticket.golden && !reduced {
                            epoch.elapsed().as_secs_f32()
                        } else {
                            0.
                        };
                        let ticket_origin = bounds.origin
                            - point(
                                px(plate::RIP_MAIN_LEFT * scale),
                                px(plate::RIP_MAIN_TOP * scale),
                            );
                        main_ticket.paint_piece(
                            Some(plate::Piece::Main),
                            ticket_origin,
                            scale,
                            Some(main_tear_pose),
                            shimmer,
                            w,
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );

        let stub_left = (plate::RIP_PAD + plate::RIP_STUB_LEFT + pose.stub_dx) * scale;
        let stub_top = (plate::RIP_PAD + plate::RIP_STUB_TOP + pose.stub_dy) * scale;
        let stub_layer = div()
            .absolute()
            .left(px(stub_left))
            .top(px(stub_top))
            .w(px(plate::RIP_STUB_W * scale))
            .h(px(plate::RIP_STUB_H * scale))
            .opacity(pose.stub_opacity)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        if let Some(art) = &stub_art {
                            let _ = w.paint_image(
                                bounds,
                                bounds,
                                Default::default(),
                                art.clone(),
                                stub_frame,
                                false,
                            );
                        }
                        if stub_ticket.golden {
                            let shimmer = if !reduced {
                                epoch.elapsed().as_secs_f32()
                            } else {
                                0.
                            };
                            let ticket_origin = bounds.origin
                                - point(
                                    px(plate::RIP_STUB_LEFT * scale),
                                    px(plate::RIP_STUB_TOP * scale),
                                );
                            stub_ticket.paint_sparkles(
                                Some(plate::Piece::Stub),
                                ticket_origin,
                                scale,
                                Some(stub_tear_pose),
                                shimmer,
                                w,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );

        let fx_layer = canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                if reduced {
                    return;
                }
                let seam_origin = bounds.origin
                    + point(
                        px((plate::RIP_PAD + pose.main_dx) * scale),
                        px((plate::RIP_PAD + pose.main_dy) * scale),
                    );
                paint_tear_seam_cue(serial, seam_origin, scale, &pose, w);
                paint_rip_flecks(serial, seam_origin, scale, &pose, w);
            },
        )
        .absolute()
        .inset_0();

        div()
            .debug_selector(|| "cinema-ticket-rip".into())
            .absolute()
            .bottom(px(48.))
            .left_0()
            .right_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(total_w))
                    .h(px(total_h))
                    .child(main_layer)
                    .child(stub_layer)
                    .child(fx_layer),
            )
    }
}

/// Render the actual earned Cinema Edition ticket tearing cleanly along its
/// real jagged perforation at the start of a Cinema Mode screening.
pub(crate) fn rip_overlay(
    preview: RipPreview,
    pose: TicketRipPose,
    reduced_motion: bool,
) -> gpui::Div {
    div().absolute().inset_0().child(RipTicketElement {
        preview,
        pose,
        reduced_motion,
    })
}

impl Session {
    pub(crate) fn sidebar_ticket_section(
        &self,
        width: f32,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        if !self.preferences.snapshot().sidebar_ticket {
            return None;
        }
        let book = &self.tickets;
        let accounts = self.library.servers();
        let ticket = book
            .ledger
            .issued
            .iter()
            .rev()
            .find(|ticket| accounts.iter().any(|s| s.id == ticket.account))?;
        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        let dir = book
            .dir
            .as_deref()
            .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
        let height = (width / 3.0).round().max(54.);
        let glow: gpui::Hsla = if ticket.golden {
            rgb(GOLDEN_GLOW).into()
        } else if ticket.cinema {
            rgb(GOLD).into()
        } else {
            t.slider_accent
        };
        let shimmer_mode = if book.sidebar_hovered {
            GoldenShimmer::Hovered
        } else if let Some(until) = book.glint_until {
            GoldenShimmer::GlintUntil(until)
        } else {
            GoldenShimmer::Idle
        };
        let card = HikInteractiveCard::new(format!("rail-ticket-{}", ticket.serial), px(width))
            .height(px(height))
            .radius(px(8.))
            .border(false)
            .tint(CardTint::Off)
            .glow_accent(glow)
            .aria_label(format!("Latest ticket: {}", ticket.caption()))
            .media(
                CardMedia::element(ticket.render_ticket(
                    dir,
                    book.sparkle_epoch,
                    shimmer_mode,
                    PlateView::Sidebar,
                    None,
                    Vec::new(),
                    book.plates.clone(),
                ))
                .height(px(height))
                .inset(px(0.))
                .radius(px(8.))
                .fade(0.),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("tickets", cx));
                v.go(PageId::Tickets, cx);
                cx.notify();
            }));
        let card_slot = div()
            .id(format!("rail-ticket-hover-{}", ticket.serial))
            .on_hover(cx.listener(|v, hovered: &bool, _, cx| {
                if v.tickets.sidebar_hovered != *hovered {
                    v.tickets.sidebar_hovered = *hovered;
                    cx.notify();
                }
            }))
            .child(card);
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .debug_selector(|| "rail-ticket".into())
                .child(hik_divider(t))
                .child(
                    HikDisclosure::section("rail-ticket-section", "Latest ticket")
                        .open(self.rail_ticket_open.open)
                        .on_toggle(cx.listener(|v, _, _, cx| {
                            v.rail_ticket_open.toggle();
                            cx.notify();
                        }))
                        .content(div().pt(px(6.)).child(card_slot)),
                ),
        )
    }

    pub(crate) fn ticket_screen(
        &mut self,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        let ui = HikUiState::window_snapshot(w, cx);
        let now = Instant::now();
        let hovered = self.tickets.hovered_serial;
        if let Some(serial) = hovered {
            self.tickets
                .hover_motion
                .entry(serial)
                .or_insert_with(|| CardTiltMotion::new(ui.motion.card_motion));
        }
        let mut samples = HashMap::new();
        self.tickets.hover_motion.retain(|&serial, motion| {
            motion.set_hovered(hovered == Some(serial));
            let sample = motion.sample(
                CardHoverStyle::Lift,
                ui.motion.card_motion,
                ui.reduced_motion,
                now,
            );
            if motion.hovered || sample.running {
                samples.insert(serial, sample);
                true
            } else {
                false
            }
        });
        let animating = samples.values().any(|s| s.running);
        let writing = self
            .tickets
            .writer
            .as_ref()
            .is_some_and(|j| !j.is_finished());
        if (writing || animating) && w.is_visible() && !hik_gpui::backend::system::resident(cx) {
            let owner = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |_, cx| cx.notify());
            });
        }
        ShellContent::new(self.ticket_body(t, &samples, cx))
    }

    fn open_ticket_modal(
        &mut self,
        serial: usize,
        same_day_count: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(existing_note) = self
            .tickets
            .ledger
            .issued
            .iter()
            .find(|t| t.serial == serial)
            .map(|t| t.note.clone())
        else {
            return;
        };
        let restore = w.focused(cx);
        let note_input = cx.new(|cx| {
            HikTextInput::new(
                "ticket-note-input",
                "Screening note",
                existing_note,
                "Add a short memory or note from this screening…",
                cx,
            )
        });
        cx.subscribe(&note_input, move |v, input, _: &TextInputChanged, cx| {
            let text = input.read(cx).text().to_owned();
            v.tickets.set_annotation(serial, None, Some(text));
            cx.notify();
        })
        .detach();
        let flip_focus = cx.focus_handle().tab_stop(true);
        let close_focus = cx.focus_handle().tab_stop(true);
        let star_focus = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        self.tickets.detail_hovered = false;
        self.tickets.inspect = Some(InspectState {
            serial,
            flipped: true,
            same_day_count,
            note_input,
            flip_focus: flip_focus.clone(),
            close_focus: close_focus.clone(),
            star_focus,
        });
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, close_focus, restore),
            w,
            cx,
            |v, _, w, cx| v.ticket_modal_panel(w, cx),
        );
        cx.notify();
    }

    fn ticket_modal_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Panel {
        let t = HikUiState::window_snapshot(w, cx).theme;
        let Some(state) = &self.tickets.inspect else {
            return Panel::new(div().id("ticket-modal-empty"), FocusTrap::new([]));
        };
        let serial = state.serial;
        let flipped = state.flipped;
        let same_day_count = state.same_day_count;
        let flip_focus = state.flip_focus.clone();
        let close_focus = state.close_focus.clone();
        let note_input = state.note_input.clone();
        let star_focus = state.star_focus.clone();

        let Some(ticket) = self
            .tickets
            .ledger
            .issued
            .iter()
            .find(|t| t.serial == serial)
            .cloned()
        else {
            return Panel::new(div().id("ticket-modal-missing"), FocusTrap::new([]));
        };
        let stamps = ticket.stamps(same_day_count);
        let stamp_kinds: Vec<StampKind> = stamps.iter().map(|s| s.kind).collect();
        let writing = self
            .tickets
            .writer
            .as_ref()
            .is_some_and(|j| !j.is_finished());
        let dir = self
            .tickets
            .dir
            .as_deref()
            .filter(|d| !writing || plate::path(d, ticket.serial).is_file());

        let modal_w = (w.viewport_size().width.as_f32() - 48.).clamp(320., 620.);
        let ticket_w = modal_w - 36.;
        let ticket_h = (ticket_w * (plate::TORN_H / plate::TORN_W)).round();
        let is_light = t.id.is_light();

        let mut ring = vec![flip_focus.clone()];
        let stage = if flipped {
            for sf in &star_focus {
                ring.push(sf.clone());
            }
            ring.push(note_input.focus_handle(cx));
            let card_bg = if is_light {
                rgb(0xf4ecdc)
            } else {
                rgb(0x1b1712)
            };
            let card_ink = if is_light {
                rgb(0x2c241b)
            } else {
                rgb(0xf2e6d0)
            };
            let card_muted = if is_light {
                rgb(0x6c5c49)
            } else {
                rgb(0xb8a88e)
            };
            let mut stars_row = div().flex().items_center().gap(px(6.));
            for star in 1u8..=5 {
                let active = ticket.rating >= star;
                let s_focus = star_focus[(star - 1) as usize].clone();
                let next_rating = if ticket.rating == star { 0 } else { star };
                stars_row = stars_row.child(
                    HikButton::new(
                        format!("ticket-star-{star}"),
                        if active { "★" } else { "☆" },
                    )
                    .small(true)
                    .track_focus(&s_focus)
                    .variant(if active {
                        ButtonVariant::DangerSoft
                    } else {
                        ButtonVariant::Default
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.tickets.set_annotation(serial, Some(next_rating), None);
                        cx.notify();
                    })),
                );
            }
            let stamp_display_h = 64.0_f32;
            let stamp_phys_h = (stamp_display_h * w.scale_factor()).round().max(32.) as u32;
            let mut stamp_chips = div().flex().flex_wrap().items_center().gap(px(14.));
            for stamp in &stamps {
                let art = plate::stamp_render_image(stamp.kind, stamp_phys_h);
                stamp_chips = stamp_chips.child(
                    div().h(px(stamp_display_h)).flex().items_center().child(
                        img(art)
                            .h(px(stamp_display_h))
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
                );
            }
            div()
                .id("ticket-back-face")
                .debug_selector(|| "ticket-back-face".into())
                .w_full()
                .min_h(px(ticket_h.max(210.)))
                .rounded(px(10.))
                .bg(card_bg)
                .border_1()
                .border_dashed()
                .border_color(Hsla::from(rgb(GOLD)).opacity(0.45))
                .p(px(18.))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_role(TextRole::Eyebrow, &t)
                                        .text_color(card_muted)
                                        .child(format!(
                                            "CINEMA {:02}  ·  SEAT {}  ·  SCREENING #{}",
                                            ticket.display_cinema_number(),
                                            ticket.display_seat(),
                                            ticket.screening
                                        )),
                                )
                                .child(
                                    div()
                                        .text_role(TextRole::Subheading, &t)
                                        .text_color(card_ink)
                                        .child(ticket.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, &t)
                                        .text_color(card_muted)
                                        .child(format!(
                                            "{}  ·  {}  ·  {}",
                                            ticket.date, ticket.time, ticket.quality
                                        )),
                                ),
                        )
                        .when(ticket.rating > 0, |el| {
                            el.child(
                                div()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(Hsla::from(rgb(STAMP_RED)).opacity(0.75))
                                    .text_role(TextRole::Caption, &t)
                                    .text_color(rgb(STAMP_RED))
                                    .child(format!("{} / 5 ★", ticket.rating)),
                            )
                        }),
                )
                .when(!stamps.is_empty(), |el| el.child(stamp_chips))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, &t)
                                        .text_color(card_muted)
                                        .child("Stamp rating"),
                                )
                                .child(stars_row),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, &t)
                                        .text_color(card_muted)
                                        .child("Stub note"),
                                )
                                .child(note_input),
                        ),
                )
        } else {
            let detail_shimmer = if self.tickets.detail_hovered {
                GoldenShimmer::Hovered
            } else if let Some(until) = self.tickets.glint_until {
                GoldenShimmer::GlintUntil(until)
            } else {
                GoldenShimmer::Idle
            };
            div()
                .id("ticket-front-face")
                .debug_selector(|| "ticket-front-face".into())
                .w_full()
                .h(px(ticket_h))
                .flex()
                .items_center()
                .justify_center()
                .on_hover(cx.listener(|v, hovered: &bool, _, cx| {
                    if v.tickets.detail_hovered != *hovered {
                        v.tickets.detail_hovered = *hovered;
                        cx.notify();
                    }
                }))
                .child(ticket.render_ticket(
                    dir,
                    self.tickets.sparkle_epoch,
                    detail_shimmer,
                    PlateView::Detail,
                    None,
                    stamp_kinds,
                    self.tickets.plates.clone(),
                ))
        };
        ring.push(close_focus.clone());

        let is_golden = ticket.golden;
        let flip_btn = HikButton::new(
            "ticket-flip-btn",
            if flipped { "Show front" } else { "Show back" },
        )
        .track_focus(&flip_focus)
        .on_click(cx.listener(move |v, _, _, cx| {
            v.tickets.detail_hovered = false;
            if let Some(st) = v.tickets.inspect.as_mut() {
                st.flipped = !st.flipped;
                if !st.flipped && is_golden {
                    v.tickets.glint_until = Some(Instant::now() + GOLDEN_GLINT_DURATION);
                }
            }
            cx.notify();
        }));
        let close_btn = HikButton::new("ticket-modal-close", "Close")
            .variant(ButtonVariant::PrimaryCta)
            .track_focus(&close_focus)
            .on_click(cx.listener(|v, _, w, cx| {
                v.tickets.detail_hovered = false;
                v.tickets.inspect = None;
                v.shell.overlays().dismiss(w, cx);
                cx.notify();
            }));

        let card = div()
            .id("ticket-inspect-modal")
            .debug_selector(|| "ticket-inspect-modal".into())
            .role(gpui::Role::Dialog)
            .aria_label(ticket.caption())
            .w(px(modal_w))
            .max_w_full()
            .rounded(px(14.))
            .bg(t.bg_panel)
            .border_1()
            .border_color(t.border_strong)
            .shadow(t.float_shadows())
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(stage)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_role(TextRole::Secondary, &t)
                            .child(if !flipped && !ticket.note.is_empty() {
                                format!("“{}”", ticket.note)
                            } else if !flipped && ticket.rating > 0 {
                                format!("Rated {} / 5 ★", ticket.rating)
                            } else {
                                "Flip the stub to stamp a rating or save a note.".into()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(flip_btn)
                            .child(close_btn),
                    ),
            );

        Panel::new(card, FocusTrap::new(ring))
    }

    fn ticket_body(
        &self,
        t: &HikTheme,
        samples: &HashMap<usize, CardMotionSample>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let book = &self.tickets;
        let accounts = self.library.servers();
        let mut same_day_counts: HashMap<&str, usize> = HashMap::new();
        let mut total_count = 0usize;
        let mut cinema_count = 0usize;
        let mut golden_count = 0usize;
        let mut all_groups: Vec<Vec<&Ticket>> = vec![];
        let mut index = HashMap::new();
        for ticket in book.ledger.issued.iter().rev() {
            if !accounts.iter().any(|s| s.id == ticket.account) {
                continue;
            }
            total_count += 1;
            if ticket.cinema {
                cinema_count += 1;
            }
            if ticket.golden {
                golden_count += 1;
            }
            *same_day_counts.entry(ticket.date.as_str()).or_insert(0) += 1;
            let group = *index
                .entry((&ticket.account, &ticket.key))
                .or_insert_with(|| {
                    all_groups.push(Vec::new());
                    all_groups.len() - 1
                });
            all_groups[group].push(ticket);
        }

        let groups: Vec<Vec<&Ticket>> = all_groups
            .into_iter()
            .filter_map(|group| {
                let filtered: Vec<&Ticket> = group
                    .into_iter()
                    .filter(|ticket| {
                        let edition_ok = match book.filter {
                            TicketFilter::All => true,
                            TicketFilter::Cinema => ticket.cinema,
                            TicketFilter::Golden => ticket.golden,
                            TicketFilter::Standard => !ticket.cinema,
                        };
                        let query_ok = book.query.is_empty()
                            || ticket.title.to_lowercase().contains(&book.query)
                            || ticket.date.to_lowercase().contains(&book.query)
                            || ticket.quality.to_lowercase().contains(&book.query)
                            || ticket.note.to_lowercase().contains(&book.query)
                            || ticket.display_seat().to_lowercase().contains(&book.query);
                        edition_ok && query_ok
                    })
                    .collect();
                (!filtered.is_empty()).then_some(filtered)
            })
            .collect();

        let owner = cx.weak_entity();
        let current_width = book.canvas_width;
        let measure = gpui::canvas(
            move |bounds, w, cx| {
                let width = bounds.size.width.as_f32();
                if width > 180. && (width - current_width).abs() > 2. {
                    let owner = owner.clone();
                    w.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if (v.tickets.canvas_width - width).abs() > 2. {
                                v.tickets.canvas_width = width;
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(0.));

        let mut root = div()
            .id("ticket-book")
            .debug_selector(|| "ticket-book".into())
            .role(gpui::Role::Group)
            .aria_label("Ticket Book")
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .text_color(t.text_primary)
            .child(measure);

        if book.edition_control.is_some() || book.search_control.is_some() {
            let mut controls = Page::row().min_h(px(36.)).justify_between();
            if let Some(edition) = &book.edition_control {
                controls = controls.child(edition.clone());
            }
            if let Some(search) = &book.search_control {
                controls = controls.child(div().w(px(210.)).max_w_full().child(search.clone()));
            }
            root = root.child(controls);
        }

        if book.failed.load(Ordering::Acquire) {
            root = root.child(
                HikBanner::new(
                    "ticket-warning",
                    "The Ticket Book could not read or save all local data. Check your profile folder and available disk space.",
                )
                .tone(BannerTone::Warn),
            );
        }

        if groups.is_empty() {
            if book.query.is_empty() && book.filter == TicketFilter::All {
                return root.child(
                    div().w_full().flex().justify_center().child(
                        div()
                            .id("ticket-empty")
                            .debug_selector(|| "ticket-empty".into())
                            .w_full()
                            .max_w(px(540.))
                            .child(box_office_marquee(
                                "BOX OFFICE  ·  TICKET BOOK",
                                "Your First Ticket Awaits",
                                Some(
                                    "Watch 90% of a movie in FinSeerr to collect a torn stub. Resume later and your watched portions still count."
                                        .into(),
                                ),
                                t,
                            )),
                    ),
                );
            }
            return root.child(
                HikEmptyState::new("ticket-empty-filtered", "No matching tickets")
                    .description("Try switching the edition filter or clearing the search box."),
            );
        }

        // Paper scrapbook container with a subtle stitched spine on the left.
        let inner_width = (current_width - 44.).max(240.);
        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        let gap = 16.;
        // Leave room for two lines of title and the screening date at 1×.
        let (cols, raw_card_w) = crate::browse::dynamic_grid(inner_width, 344., 240., 524., gap);
        let card_w = if cols == 1 && inner_width.is_finite() && inner_width > 0. {
            inner_width.floor().max(240.)
        } else {
            raw_card_w
        };
        let card_h = (card_w * (plate::TORN_H / plate::TORN_W)).round();

        // Group visible cards chronologically by Month Year.
        let mut month_sections: Vec<(String, Vec<gpui::AnyElement>)> = Vec::new();
        for group in groups {
            let latest = group[0];
            let key = (latest.account.clone(), latest.key.clone());
            let open = book.expanded.contains(&key);
            let total_screenings = group.len();
            for (idx, &ticket) in group
                .iter()
                .take(if open { total_screenings } else { 1 })
                .enumerate()
            {
                let same_day = same_day_counts
                    .get(ticket.date.as_str())
                    .copied()
                    .unwrap_or(1);
                let stamp_kinds: Vec<StampKind> = ticket
                    .stamps(same_day)
                    .into_iter()
                    .map(|s| s.kind)
                    .collect();
                let dir = book
                    .dir
                    .as_deref()
                    .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
                let serial = ticket.serial;
                let sample = samples.get(&serial);
                let lift_y = sample.map_or(0., |s| s.translate_y);
                let highlight = sample.filter(|s| s.glow_t > 0.).map(|s| {
                    let color = if ticket.golden {
                        GOLDEN_GLOW
                    } else if ticket.cinema {
                        GOLD
                    } else {
                        SILVER
                    };
                    Hsla::from(rgb(color)).opacity(s.glow_t)
                });
                // Keep the pointer target stationary while the entire printed stub lifts.
                let slot = div()
                    .id(format!("ticket-card-{}", ticket.serial))
                    .debug_selector(move || format!("ticket-card-{serial}"))
                    .relative()
                    .w(px(card_w))
                    .h(px(card_h))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .on_hover(cx.listener(move |v, hovered: &bool, _, cx| {
                        if *hovered {
                            v.tickets.hovered_serial = Some(serial);
                        } else if v.tickets.hovered_serial == Some(serial) {
                            v.tickets.hovered_serial = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.open_ticket_modal(serial, same_day, w, cx);
                    }));
                let book_shimmer = if book.hovered_serial == Some(serial) {
                    GoldenShimmer::Hovered
                } else {
                    GoldenShimmer::Idle
                };
                let mut artwork = div()
                    .absolute()
                    .left_0()
                    .top(px(lift_y))
                    .size_full()
                    .debug_selector(move || format!("ticket-art-{serial}"))
                    .child(ticket.render_ticket(
                        dir,
                        book.sparkle_epoch,
                        book_shimmer,
                        PlateView::Book,
                        highlight,
                        stamp_kinds,
                        book.plates.clone(),
                    ));
                if ticket.rating > 0 {
                    artwork = artwork.child(
                        div()
                            .absolute()
                            .bottom(px(2.))
                            .right(px(12.))
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(gpui::black().opacity(0.68))
                            .border_1()
                            .border_color(Hsla::from(rgb(GOLD)).opacity(0.45))
                            .text_role(TextRole::Caption, t)
                            .text_color(rgb(GOLD))
                            .child(format!("★ {}", ticket.rating)),
                    );
                }
                let mut slot = slot.child(artwork);
                if total_screenings > 1 && idx == 0 {
                    let badge_label = if open {
                        format!("{total_screenings}× · Hide")
                    } else {
                        format!("{total_screenings}×")
                    };
                    let toggle_key = key.clone();
                    slot = slot.child(
                        div()
                            .absolute()
                            .top(px(6.))
                            .left(px(6.))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                HikButton::new(
                                    format!("ticket-stack-{}", ticket.serial),
                                    badge_label,
                                )
                                .small(true)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        if !v.tickets.expanded.remove(&toggle_key) {
                                            v.tickets.expanded.insert(toggle_key.clone());
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }
                let card_item = if let Some(bubble) = ticket.note_bubble(card_w, card_h, t) {
                    div()
                        .w(px(card_w))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(slot)
                        .child(bubble)
                        .into_any_element()
                } else {
                    slot.into_any_element()
                };
                let heading = ticket.month_year();
                if let Some(last) = month_sections.last_mut()
                    && last.0 == heading
                {
                    last.1.push(card_item);
                } else {
                    month_sections.push((heading, vec![card_item]));
                }
            }
        }

        let is_light = t.id.is_light();
        let paper_bg = if is_light {
            rgb(0xf5f0e6)
        } else {
            rgb(0x131110)
        };
        let spine_col = Hsla::from(rgb(GOLD)).opacity(if is_light { 0.28 } else { 0.16 });
        let mut stats = vec![format!(
            "{total_count} {}",
            if total_count == 1 {
                "ticket"
            } else {
                "tickets"
            }
        )];
        if cinema_count > 0 {
            stats.push(format!("{cinema_count} Cinema"));
        }
        if golden_count > 0 {
            stats.push(format!("✦ {golden_count} Golden"));
        }

        let mut pages = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_role(TextRole::Caption, t)
                            .text_color(t.text_secondary)
                            .child(stats.join("  ·  ")),
                    )
                    .child(
                        div()
                            .text_role(TextRole::Caption, t)
                            .text_color(t.text_muted)
                            .child("Click any stub for stamps, rating & notes"),
                    ),
            );

        for (heading, cards) in month_sections {
            let mut rows = div().w_full().min_w_0().flex().flex_col().gap(px(gap));
            let mut iter = cards.into_iter();
            loop {
                let batch: Vec<_> = iter.by_ref().take(cols).collect();
                if batch.is_empty() {
                    break;
                }
                rows = rows.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .gap(px(gap))
                        .children(batch),
                );
            }
            pages = pages.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_role(TextRole::Eyebrow, t)
                                    .text_color(t.text_secondary)
                                    .child(heading),
                            )
                            .child(div().flex_1().h(px(1.)).bg(t.border_subtle)),
                    )
                    .child(rows),
            );
        }

        let scrapbook = div()
            .relative()
            .w_full()
            .min_w_0()
            .rounded(px(14.))
            .bg(paper_bg)
            .border_1()
            .border_color(t.border_subtle)
            .pl(px(26.))
            .pr(px(18.))
            .py(px(18.))
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top(px(14.))
                    .bottom(px(14.))
                    .w(px(2.))
                    .border_l_1()
                    .border_dashed()
                    .border_color(spine_col),
            )
            .child(pages);

        root.child(scrapbook)
    }
}
