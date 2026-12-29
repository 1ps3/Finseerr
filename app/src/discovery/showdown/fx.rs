//! Native GPUI geometry, motion curves, and vector canvas painters for Movie Showdown:
//! - Cinema Trophy dealer-fan intro geometry & warm stage spotlight
//! - Arcade Fight matchup split-glow backdrop, diagonal energy slash, and fiery VS medallion
//! - Editorial Gallery winner spotlight, randomly perched/hanging gold crown, and gold-foil confetti
use gpui::{
    App, Background, Bounds, FontStyle, FontWeight, Hsla, LineCap, LineJoin, PathBuilder,
    PathStyle, Pixels, Point, StrokeOptions, TextAlign, TextRun, Window, linear_color_stop,
    linear_gradient, point, px, rgb, size,
};
use hik_gpui::motion::Curve;
use std::f32::consts::{PI, TAU};

pub(super) const INTRO_PHASE1_END: f32 = 1.05;
pub(super) const INTRO_DURATION: f32 = 1.65;
pub(super) const CROWN_DROP_SECS: f32 = 0.42;
pub(super) const CONFETTI_MAX_SECS: f32 = 2.85;

const KAPPA: f32 = 0.552_284_8;

#[derive(Clone, Copy, Debug)]
pub(super) struct IntroCardPose {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) opacity: f32,
    pub(super) z_rank: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CrownPose {
    pub(super) t: f32,
    pub(super) angle_deg: f32,
    pub(super) drop_y: f32,
    pub(super) zone: &'static str,
}

fn ease_out_back(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    let c1 = 1.15;
    let c3 = c1 + 1.0;
    1.0 - c3 * u * u * u + c1 * u * u
}

/// Computes the Cinema Trophy dealer-fan card pose for contender `index` of `count`
/// at `elapsed` seconds inside a track of `(stage_w, track_h)`.
pub(super) fn intro_card_pose(
    index: usize,
    count: usize,
    elapsed: f32,
    stage_w: f32,
    track_h: f32,
    card_w: f32,
    card_h: f32,
) -> IntroCardPose {
    let count = count.max(1);
    let offset = index as f32 - (count - 1) as f32 * 0.5;
    let max_stride = if count > 1 {
        ((stage_w - card_w - 28.).max(0.)) / (count - 1) as f32
    } else {
        0.
    };
    let stride = (card_w * 0.90).min(max_stride);
    let slot_x = offset * stride;
    let slot_y = offset * offset * 1.65 - 7.0;
    let slot_scale = (1.0 - offset.abs() * 0.025).clamp(0.84, 1.0);

    let (dx, dy, scale, opacity, z_rank) = if elapsed <= INTRO_PHASE1_END {
        let delay = 0.04 + index as f32 * 0.055;
        let raw = ((elapsed - delay) / 0.42).clamp(0.0, 1.0);
        let ease = ease_out_back(raw);
        let dx = slot_x * ease;
        let dy = 72.0 + (slot_y - 72.0) * ease;
        let scale = (0.56 + (slot_scale - 0.56) * ease).max(0.40);
        let opacity = Curve::EaseOut.eval((raw * 1.45).clamp(0.0, 1.0));
        let z_rank = 100 - (offset.abs() * 10.0).round() as i32;
        (dx, dy, scale, opacity, z_rank)
    } else {
        let p2 = Curve::HikOut.eval(
            ((elapsed - INTRO_PHASE1_END) / (INTRO_DURATION - INTRO_PHASE1_END)).clamp(0.0, 1.0),
        );
        let match_dx = (card_w * 0.92 + 26.).min((stage_w * 0.25).max(card_w * 0.62));
        if index == 0 {
            let dx = slot_x + (-match_dx - slot_x) * p2;
            let dy = slot_y + (-6.0 - slot_y) * p2;
            let scale = slot_scale + (1.12 - slot_scale) * p2;
            (dx, dy, scale, 1.0, 200)
        } else if index == 1 {
            let dx = slot_x + (match_dx - slot_x) * p2;
            let dy = slot_y + (-6.0 - slot_y) * p2;
            let scale = slot_scale + (1.12 - slot_scale) * p2;
            (dx, dy, scale, 1.0, 201)
        } else {
            let dy = slot_y + 18.0 * p2;
            let scale = slot_scale * (1.0 - 0.16 * p2);
            let opacity = (1.0 - 0.88 * p2).clamp(0.0, 1.0);
            let z_rank = 100 - (offset.abs() * 10.0).round() as i32;
            (slot_x, dy, scale, opacity, z_rank)
        }
    };

    let width = (card_w * scale).max(24.);
    let height = (card_h * scale).max(36.);
    let left = stage_w * 0.5 + dx - width * 0.5;
    let top = track_h * 0.5 + dy - height * 0.5;
    IntroCardPose {
        left,
        top,
        width,
        height,
        opacity,
        z_rank,
    }
}

pub(super) fn roll_crown_t() -> f32 {
    let b = uuid::Uuid::new_v4().into_bytes();
    let bits = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    let unit = (bits >> 11) as f32 / ((1_u64 << 53) as f32);
    0.04 + unit * 0.92
}

pub(super) fn roll_confetti_seed() -> u64 {
    let b = uuid::Uuid::new_v4().into_bytes();
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Computes how the crown perches or hangs along the top edge `t` in `[0.04, 0.96]`.
/// Near the left/right edges (`t < 0.28` or `t > 0.72`), the crown tips and drapes down
/// over the poster corner.
pub(super) fn crown_pose(t: f32) -> CrownPose {
    let t = t.clamp(0.04, 0.96);
    if t < 0.28 {
        let edge = ((0.28 - t) / 0.24).clamp(0.0, 1.0);
        CrownPose {
            t,
            angle_deg: -(12.0 + edge * 24.0),
            drop_y: 4.0 + edge * 14.0,
            zone: "Hanging left",
        }
    } else if t > 0.72 {
        let edge = ((t - 0.72) / 0.24).clamp(0.0, 1.0);
        CrownPose {
            t,
            angle_deg: 12.0 + edge * 24.0,
            drop_y: 4.0 + edge * 14.0,
            zone: "Hanging right",
        }
    } else {
        CrownPose {
            t,
            angle_deg: (t - 0.5) * 18.0,
            drop_y: 0.0,
            zone: "Perched center",
        }
    }
}

fn fill_ellipse(
    w: &mut Window,
    center: Point<Pixels>,
    rx: f32,
    ry: f32,
    fill: impl Into<Background>,
) {
    if rx <= 0.5 || ry <= 0.5 {
        return;
    }
    let cx = f32::from(center.x);
    let cy = f32::from(center.y);
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    let mut path = PathBuilder::fill();
    path.move_to(point(px(cx), px(cy - ry)));
    path.cubic_bezier_to(
        point(px(cx + rx), px(cy)),
        point(px(cx + kx), px(cy - ry)),
        point(px(cx + rx), px(cy - ky)),
    );
    path.cubic_bezier_to(
        point(px(cx), px(cy + ry)),
        point(px(cx + rx), px(cy + ky)),
        point(px(cx + kx), px(cy + ry)),
    );
    path.cubic_bezier_to(
        point(px(cx - rx), px(cy)),
        point(px(cx - kx), px(cy + ry)),
        point(px(cx - rx), px(cy + ky)),
    );
    path.cubic_bezier_to(
        point(px(cx), px(cy - ry)),
        point(px(cx - rx), px(cy - ky)),
        point(px(cx - kx), px(cy - ry)),
    );
    path.close();
    if let Ok(built) = path.build() {
        w.paint_path(built, fill);
    }
}

fn paint_radial_glow(
    w: &mut Window,
    center: Point<Pixels>,
    rx: f32,
    ry: f32,
    color: Hsla,
    peak_alpha: f32,
    rings: usize,
) {
    let rings = rings.max(1);
    let step_alpha = peak_alpha / rings as f32;
    for i in 0..rings {
        let frac = 1.0 - (i as f32 / rings as f32) * 0.72;
        let weight = 0.6 + 0.8 * (1.0 - frac);
        fill_ellipse(
            w,
            center,
            rx * frac,
            ry * frac,
            color.opacity((step_alpha * weight).clamp(0.0, 0.95)),
        );
    }
}

/// Cinema Trophy warm gold spotlight + subtle cyan/rose side accents for the Intro stage.
pub(super) fn paint_cinema_backdrop(bounds: Bounds<Pixels>, light: bool, w: &mut Window) {
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1. || bh <= 1. {
        return;
    }
    let scale = if light { 0.72 } else { 1.0 };
    paint_radial_glow(
        w,
        bounds.origin + point(px(bw * 0.50), px(bh * 0.54)),
        bw * 0.36,
        bh * 0.46,
        Hsla::from(rgb(0xf6c453)),
        0.14 * scale,
        8,
    );
    paint_radial_glow(
        w,
        bounds.origin + point(px(bw * 0.18), px(bh * 0.58)),
        bw * 0.24,
        bh * 0.36,
        Hsla::from(rgb(0x38bdf8)),
        0.07 * scale,
        6,
    );
    paint_radial_glow(
        w,
        bounds.origin + point(px(bw * 0.82), px(bh * 0.58)),
        bw * 0.24,
        bh * 0.36,
        Hsla::from(rgb(0xf472b6)),
        0.06 * scale,
        6,
    );
}

/// Arcade Fight split-glow arena backdrop: cyan fighter glow on the left, crimson on the right.
pub(super) fn paint_arcade_backdrop(
    bounds: Bounds<Pixels>,
    hovered_side: Option<usize>,
    light: bool,
    w: &mut Window,
) {
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1. || bh <= 1. {
        return;
    }
    let cyan = Hsla::from(rgb(0x38bdf8));
    let rose = Hsla::from(rgb(0xf43f5e));
    let base = if light { 0.10 } else { 0.14 };
    let (left_a, right_a) = match hovered_side {
        Some(0) => (base * 1.45, base * 0.55),
        Some(1) => (base * 0.55, base * 1.45),
        _ => (base, base),
    };
    let left_bounds = Bounds::new(bounds.origin, size(px(bw * 0.54), bounds.size.height));
    w.paint_quad(gpui::fill(
        left_bounds,
        linear_gradient(
            106.,
            linear_color_stop(cyan.opacity(left_a), 0.0),
            linear_color_stop(cyan.opacity(0.0), 1.0),
        ),
    ));
    let right_bounds = Bounds::new(
        bounds.origin + point(px(bw * 0.46), px(0.)),
        size(px(bw * 0.54), bounds.size.height),
    );
    w.paint_quad(gpui::fill(
        right_bounds,
        linear_gradient(
            286.,
            linear_color_stop(rose.opacity(right_a), 0.0),
            linear_color_stop(rose.opacity(0.0), 1.0),
        ),
    ));
    paint_radial_glow(
        w,
        bounds.origin + point(px(bw * 0.24), px(bh * 0.56)),
        bw * 0.28,
        bh * 0.42,
        cyan,
        left_a * 0.65,
        6,
    );
    paint_radial_glow(
        w,
        bounds.origin + point(px(bw * 0.76), px(bh * 0.56)),
        bw * 0.28,
        bh * 0.42,
        rose,
        right_a * 0.65,
        6,
    );
}

/// Arcade Fight diagonal energy slash + fiery gold/orange/crimson italic `VS` medallion.
pub(super) fn paint_arcade_vs(
    bounds: Bounds<Pixels>,
    hovered_side: Option<usize>,
    light: bool,
    w: &mut Window,
    cx: &mut App,
) {
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1. || bh <= 1. {
        return;
    }
    let center = bounds.center();
    let cx_f = f32::from(center.x);
    let cy_f = f32::from(center.y);

    // 14-degree diagonal slash spanning the contender poster height.
    let half_h = (bh * 0.47).max(32.);
    let tilt_dx = half_h * (14.0_f32.to_radians()).tan();
    let top_pt = point(px(cx_f + tilt_dx), px(cy_f - half_h));
    let bot_pt = point(px(cx_f - tilt_dx), px(cy_f + half_h));

    let cyan = Hsla::from(rgb(0x38bdf8));
    let gold = Hsla::from(rgb(0xf6c453));
    let rose = Hsla::from(rgb(0xf43f5e));
    let (top_boost, bot_boost) = match hovered_side {
        Some(0) => (1.0, 0.68),
        Some(1) => (0.68, 1.0),
        _ => (0.86, 0.86),
    };

    let draw_slash_half =
        |w: &mut Window, a: Point<Pixels>, b: Point<Pixels>, width: f32, grad: Background| {
            let mut pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
                line_width: width,
                line_cap: LineCap::Round,
                ..Default::default()
            }));
            pb.move_to(a);
            pb.line_to(b);
            if let Ok(built) = pb.build() {
                w.paint_path(built, grad);
            }
        };

    // Soft outer glow behind the diagonal slash.
    draw_slash_half(
        w,
        top_pt,
        center,
        9.0,
        linear_gradient(
            180.,
            linear_color_stop(cyan.opacity(0.0), 0.0),
            linear_color_stop(cyan.opacity(0.28 * top_boost), 1.0),
        ),
    );
    draw_slash_half(
        w,
        center,
        bot_pt,
        9.0,
        linear_gradient(
            180.,
            linear_color_stop(rose.opacity(0.28 * bot_boost), 0.0),
            linear_color_stop(rose.opacity(0.0), 1.0),
        ),
    );

    // Crisp luminous core slash.
    draw_slash_half(
        w,
        top_pt,
        center,
        2.6,
        linear_gradient(
            180.,
            linear_color_stop(cyan.opacity(0.0), 0.0),
            linear_color_stop(gold.opacity(0.95), 1.0),
        ),
    );
    draw_slash_half(
        w,
        center,
        bot_pt,
        2.6,
        linear_gradient(
            180.,
            linear_color_stop(gold.opacity(0.95), 0.0),
            linear_color_stop(rose.opacity(0.0), 1.0),
        ),
    );

    // Fiery medallion aura + gradient disc.
    let radius = (bw * 0.37).clamp(21., 29.);
    let aura_alpha = if light { 0.24 } else { 0.38 };
    paint_radial_glow(
        w,
        center,
        radius * 1.65,
        radius * 1.65,
        Hsla::from(rgb(0xf97316)),
        aura_alpha,
        6,
    );
    // Subtle dark grounding shadow behind medallion.
    fill_ellipse(
        w,
        center + point(px(0.), px(3.)),
        radius + 1.5,
        radius + 1.5,
        gpui::black().opacity(if light { 0.20 } else { 0.45 }),
    );
    // Fiery gradient fill (#fde047 -> #f43f5e with warm orange midpoint tint).
    fill_ellipse(
        w,
        center,
        radius,
        radius,
        linear_gradient(
            132.,
            linear_color_stop(Hsla::from(rgb(0xfde047)), 0.0),
            linear_color_stop(Hsla::from(rgb(0xf43f5e)), 1.0),
        ),
    );
    fill_ellipse(
        w,
        center + point(px(-radius * 0.16), px(-radius * 0.18)),
        radius * 0.72,
        radius * 0.58,
        Hsla::from(rgb(0xf97316)).opacity(0.32),
    );
    // Top glossy highlight crescent.
    fill_ellipse(
        w,
        center + point(px(-radius * 0.12), px(-radius * 0.42)),
        radius * 0.58,
        radius * 0.28,
        gpui::white().opacity(0.28),
    );

    // Crisp rim stroke.
    let mut ring = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: 2.0,
        ..Default::default()
    }));
    let r = radius - 0.5;
    let k = r * KAPPA;
    ring.move_to(point(px(cx_f), px(cy_f - r)));
    ring.cubic_bezier_to(
        point(px(cx_f + r), px(cy_f)),
        point(px(cx_f + k), px(cy_f - r)),
        point(px(cx_f + r), px(cy_f - k)),
    );
    ring.cubic_bezier_to(
        point(px(cx_f), px(cy_f + r)),
        point(px(cx_f + r), px(cy_f + k)),
        point(px(cx_f + k), px(cy_f + r)),
    );
    ring.cubic_bezier_to(
        point(px(cx_f - r), px(cy_f)),
        point(px(cx_f - k), px(cy_f + r)),
        point(px(cx_f - r), px(cy_f + k)),
    );
    ring.cubic_bezier_to(
        point(px(cx_f), px(cy_f - r)),
        point(px(cx_f - r), px(cy_f - k)),
        point(px(cx_f - k), px(cy_f - r)),
    );
    ring.close();
    if let Ok(built) = ring.build() {
        w.paint_path(
            built,
            gpui::white().opacity(if light { 0.80 } else { 0.56 }),
        );
    }

    // Bold italic "VS" label centered in the medallion.
    let font_size = px((radius * 0.72).clamp(15., 21.));
    let mut font = w.text_style().font();
    font.weight = FontWeight::EXTRA_BOLD;
    font.style = FontStyle::Italic;
    let label = "VS";
    let highlight_run = TextRun {
        len: label.len(),
        font: font.clone(),
        color: gpui::white().opacity(0.32),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let ink_run = TextRun {
        len: label.len(),
        font,
        color: Hsla::from(rgb(0x0f1016)),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped_hi = w
        .text_system()
        .shape_line(label.into(), font_size, &[highlight_run], None);
    let shaped = w
        .text_system()
        .shape_line(label.into(), font_size, &[ink_run], None);
    let line_h = font_size * 1.2;
    let origin = point(center.x - shaped.width * 0.52, center.y - line_h * 0.52);
    let _ = shaped_hi.paint(
        origin + point(px(0.8), px(0.9)),
        line_h,
        TextAlign::Left,
        None,
        w,
        cx,
    );
    let _ = shaped.paint(origin, line_h, TextAlign::Left, None, w, cx);
}

/// Editorial Gallery calm radial spotlight behind the full-color champion poster.
pub(super) fn paint_editorial_backdrop(bounds: Bounds<Pixels>, light: bool, w: &mut Window) {
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1. || bh <= 1. {
        return;
    }
    let center = bounds.origin + point(px(bw * 0.5), px(bh * 0.52));
    if light {
        paint_radial_glow(
            w,
            center,
            bw * 0.34,
            bh * 0.44,
            Hsla::from(rgb(0xf6c453)),
            0.09,
            8,
        );
    } else {
        paint_radial_glow(w, center, bw * 0.34, bh * 0.44, gpui::white(), 0.055, 8);
        paint_radial_glow(
            w,
            center,
            bw * 0.22,
            bh * 0.30,
            Hsla::from(rgb(0xf6c453)),
            0.06,
            6,
        );
    }
}

fn rotate_pt(pivot: Point<Pixels>, lx: f32, ly: f32, cos_a: f32, sin_a: f32) -> Point<Pixels> {
    point(
        pivot.x + px(lx * cos_a - ly * sin_a),
        pivot.y + px(lx * sin_a + ly * cos_a),
    )
}

fn paint_polygon(
    w: &mut Window,
    pivot: Point<Pixels>,
    pts: &[(f32, f32)],
    scale: f32,
    cos_a: f32,
    sin_a: f32,
    fill: impl Into<Background>,
) {
    if pts.len() < 3 {
        return;
    }
    let mut pb = PathBuilder::fill();
    pb.move_to(rotate_pt(
        pivot,
        pts[0].0 * scale,
        pts[0].1 * scale,
        cos_a,
        sin_a,
    ));
    for &(x, y) in &pts[1..] {
        pb.line_to(rotate_pt(pivot, x * scale, y * scale, cos_a, sin_a));
    }
    pb.close();
    if let Ok(built) = pb.build() {
        w.paint_path(built, fill);
    }
}

/// Editorial Gallery minimal geometric gold crown perched or hanging along the champion's top edge.
pub(super) fn paint_editorial_crown(
    pivot: Point<Pixels>,
    scale: f32,
    pose: CrownPose,
    elapsed: f32,
    reduced_motion: bool,
    w: &mut Window,
) {
    let settle = if reduced_motion {
        1.0
    } else {
        ease_out_back((elapsed / CROWN_DROP_SECS).clamp(0.0, 1.0))
    };
    let alpha = if reduced_motion {
        1.0
    } else {
        Curve::EaseOut.eval((elapsed / 0.16).clamp(0.0, 1.0))
    };
    if alpha <= 0.01 {
        return;
    }
    let drop_offset = (1.0 - settle) * -18.0;
    let final_pivot = pivot + point(px(0.), px(pose.drop_y + drop_offset));
    let angle_rad = pose.angle_deg.to_radians() * (0.45 + 0.55 * settle.clamp(0.0, 1.15));
    let (sin_a, cos_a) = angle_rad.sin_cos();

    // Crown body vertices centered on base pivot (0, 0), rising upward to y = -26.
    const BODY: [(f32, f32); 7] = [
        (-21.0, -4.0),
        (-17.0, -21.5),
        (-7.0, -12.5),
        (0.0, -26.5),
        (7.0, -12.5),
        (17.0, -21.5),
        (21.0, -4.0),
    ];
    const BAND: [(f32, f32); 4] = [(-20.5, -4.0), (20.5, -4.0), (19.5, 0.5), (-19.5, 0.5)];
    const CENTER_FACET: [(f32, f32); 3] = [(-5.5, -4.0), (0.0, -25.0), (5.5, -4.0)];

    // Soft drop shadow floating slightly underneath the crown.
    let shadow_pivot = final_pivot + point(px(0.), px(4.0 * scale));
    paint_polygon(
        w,
        shadow_pivot,
        &BODY,
        scale,
        cos_a,
        sin_a,
        gpui::black().opacity(0.36 * alpha),
    );
    paint_polygon(
        w,
        shadow_pivot,
        &BAND,
        scale,
        cos_a,
        sin_a,
        gpui::black().opacity(0.36 * alpha),
    );

    // Warm gold gradient body (#fde68a -> #d9941c).
    let grad_angle = 180.0 + pose.angle_deg;
    paint_polygon(
        w,
        final_pivot,
        &BODY,
        scale,
        cos_a,
        sin_a,
        linear_gradient(
            grad_angle,
            linear_color_stop(Hsla::from(rgb(0xfde68a)).opacity(alpha), 0.0),
            linear_color_stop(Hsla::from(rgb(0xd9941c)).opacity(alpha), 1.0),
        ),
    );

    // Subtle metallic sheen along the center spire.
    paint_polygon(
        w,
        final_pivot,
        &CENTER_FACET,
        scale,
        cos_a,
        sin_a,
        Hsla::from(rgb(0xfffbeb)).opacity(0.24 * alpha),
    );

    // Crisp champagne outline around the crown silhouette.
    let mut outline = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: (1.4 * scale).max(1.0),
        line_join: LineJoin::Round,
        line_cap: LineCap::Round,
        ..Default::default()
    }));
    outline.move_to(rotate_pt(
        final_pivot,
        BODY[0].0 * scale,
        BODY[0].1 * scale,
        cos_a,
        sin_a,
    ));
    for &(x, y) in &BODY[1..] {
        outline.line_to(rotate_pt(final_pivot, x * scale, y * scale, cos_a, sin_a));
    }
    outline.close();
    if let Ok(built) = outline.build() {
        w.paint_path(built, Hsla::from(rgb(0xfff3c4)).opacity(0.92 * alpha));
    }

    // Antique gold base band.
    paint_polygon(
        w,
        final_pivot,
        &BAND,
        scale,
        cos_a,
        sin_a,
        linear_gradient(
            grad_angle,
            linear_color_stop(Hsla::from(rgb(0xf3bd47)).opacity(alpha), 0.0),
            linear_color_stop(Hsla::from(rgb(0xc88416)).opacity(alpha), 1.0),
        ),
    );

    // Delicate tip pearls.
    for (lx, ly, r) in [
        (0.0, -28.2, 2.35),
        (-17.3, -22.8, 1.65),
        (17.3, -22.8, 1.65),
    ] {
        let pt = rotate_pt(final_pivot, lx * scale, ly * scale, cos_a, sin_a);
        fill_ellipse(
            w,
            pt,
            r * scale,
            r * scale,
            Hsla::from(rgb(0xfff7d6)).opacity(alpha),
        );
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FoilPiece {
    origin_x_rel: f32,
    origin_y_rel: f32,
    vx0: f32,
    vy0: f32,
    width: f32,
    height: f32,
    rot0: f32,
    rot_vel: f32,
    tumble_freq: f32,
    flutter_freq: f32,
    flutter_amp: f32,
    phase: f32,
    color_idx: usize,
    max_life: f32,
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn rand01(seed: &mut u64) -> f32 {
    *seed = splitmix64(*seed);
    ((*seed >> 40) as f32) / ((1_u32 << 24) as f32)
}

pub(super) fn build_confetti_pieces(seed: u64) -> Vec<FoilPiece> {
    let mut rng = seed ^ 0x517c_c1b7_2722_0a95;
    let mut pieces = Vec::with_capacity(84);

    let mut spawn_fan = |ox_rel: f32,
                         oy_rel: f32,
                         count: usize,
                         ang_lo: f32,
                         ang_hi: f32,
                         spd_min: f32,
                         spd_max: f32| {
        for i in 0..count {
            let t = (i as f32 + rand01(&mut rng) * 0.65) / count as f32;
            let angle = ang_lo + t * (ang_hi - ang_lo);
            let speed = spd_min + rand01(&mut rng) * (spd_max - spd_min);
            pieces.push(FoilPiece {
                origin_x_rel: ox_rel + (rand01(&mut rng) - 0.5) * 0.08,
                origin_y_rel: oy_rel + (rand01(&mut rng) - 0.5) * 0.06,
                vx0: angle.cos() * speed,
                vy0: angle.sin() * speed,
                width: 6.0 + rand01(&mut rng) * 5.0,
                height: 3.0 + rand01(&mut rng) * 3.2,
                rot0: rand01(&mut rng) * TAU,
                rot_vel: (rand01(&mut rng) - 0.5) * 9.5,
                tumble_freq: 5.0 + rand01(&mut rng) * 7.5,
                flutter_freq: 2.8 + rand01(&mut rng) * 3.4,
                flutter_amp: 8.0 + rand01(&mut rng) * 14.0,
                phase: rand01(&mut rng) * TAU,
                color_idx: i % 6,
                max_life: 1.65 + rand01(&mut rng) * 1.15,
            });
        }
    };

    // Left cannon, right cannon, and crown burst fanning outward from behind the champion poster.
    spawn_fan(-0.46, 0.34, 30, -PI * 0.94, -PI * 0.52, 235., 530.);
    spawn_fan(0.46, 0.34, 30, -PI * 0.48, -PI * 0.06, 235., 530.);
    spawn_fan(0.0, 0.04, 24, -PI * 0.86, -PI * 0.14, 185., 430.);
    pieces
}

pub(super) fn confetti_active(elapsed: f32) -> bool {
    (0.0..CONFETTI_MAX_SECS).contains(&elapsed)
}

/// Paints the Editorial Gallery gold/champagne/silver foil confetti burst using
/// closed-form drag + gravity + ribbon-flutter physics. Returns `true` while any
/// piece is still alive so the caller knows whether to schedule another frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_editorial_confetti(
    bounds: Bounds<Pixels>,
    card_top: f32,
    champ_w: f32,
    champ_h: f32,
    pieces: &[FoilPiece],
    elapsed: f32,
    light: bool,
    w: &mut Window,
) -> bool {
    if !confetti_active(elapsed) {
        return false;
    }
    const DARK_PALETTE: [u32; 6] = [0xf6c453, 0xfde68a, 0xe5e7eb, 0xd4a13e, 0xfffbeb, 0x94a3b8];
    const LIGHT_PALETTE: [u32; 6] = [0xd9941c, 0xb87614, 0xf6c453, 0x64748b, 0x475569, 0xc9963b];
    let palette = if light { &LIGHT_PALETTE } else { &DARK_PALETTE };

    const DRAG: f32 = 1.65;
    const GRAVITY: f32 = 560.0;
    const VY_TERM: f32 = GRAVITY / DRAG;
    let decay = (1.0 - (-DRAG * elapsed).exp()) / DRAG;
    let flutter_env = 1.0 - (-2.2 * elapsed).exp();

    let center_x = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
    let origin_y_base = f32::from(bounds.origin.y) + card_top;
    let mut any_alive = false;

    for &piece in pieces {
        if elapsed >= piece.max_life {
            continue;
        }
        any_alive = true;
        let fade_start = piece.max_life * 0.62;
        let alpha = if elapsed > fade_start {
            (1.0 - (elapsed - fade_start) / (piece.max_life - fade_start)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if alpha <= 0.01 {
            continue;
        }
        let x = center_x
            + piece.origin_x_rel * champ_w
            + piece.vx0 * decay
            + (elapsed * piece.flutter_freq + piece.phase).sin() * piece.flutter_amp * flutter_env;
        let y = origin_y_base
            + piece.origin_y_rel * champ_h
            + VY_TERM * elapsed
            + (piece.vy0 - VY_TERM) * decay;

        let rot = piece.rot0 + piece.rot_vel * elapsed;
        let (sin_r, cos_r) = rot.sin_cos();
        let hw = piece.width * 0.5;
        let hh = piece.height
            * 0.5
            * (0.28 + 0.72 * (elapsed * piece.tumble_freq + piece.phase).cos().abs());
        let p = point(px(x), px(y));
        let mut quad = PathBuilder::fill();
        quad.move_to(rotate_pt(p, -hw, -hh, cos_r, sin_r));
        quad.line_to(rotate_pt(p, hw, -hh, cos_r, sin_r));
        quad.line_to(rotate_pt(p, hw, hh, cos_r, sin_r));
        quad.line_to(rotate_pt(p, -hw, hh, cos_r, sin_r));
        quad.close();
        if let Ok(built) = quad.build() {
            w.paint_path(
                built,
                Hsla::from(rgb(palette[piece.color_idx])).opacity(alpha),
            );
        }
    }
    any_alive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crown_hangs_on_left_and_right_edges_and_perches_in_center() {
        let left = crown_pose(0.06);
        assert_eq!(left.zone, "Hanging left");
        assert!(left.angle_deg < -25.0);
        assert!(left.drop_y > 12.0);

        let center = crown_pose(0.50);
        assert_eq!(center.zone, "Perched center");
        assert_eq!(center.angle_deg, 0.0);
        assert_eq!(center.drop_y, 0.0);

        let right = crown_pose(0.94);
        assert_eq!(right.zone, "Hanging right");
        assert!(right.angle_deg > 25.0);
        assert!(right.drop_y > 12.0);

        // Symmetry between mirror positions across the top edge.
        assert!((left.angle_deg + right.angle_deg).abs() < 1e-4);
        assert!((left.drop_y - right.drop_y).abs() < 1e-4);
    }

    #[test]
    fn roll_crown_t_stays_within_top_edge_bounds() {
        for _ in 0..64 {
            let t = roll_crown_t();
            assert!((0.04..=0.96).contains(&t), "out-of-range crown t={t}");
        }
    }

    #[test]
    fn intro_fan_fits_within_stage_and_pulls_match_one_to_front() {
        let stage_w = 720.;
        let track_h = 200.;
        let card_w = 96.;
        let card_h = 144.;

        // At end of Phase 1, all 8 cards are visible and stay within stage width.
        for i in 0..8 {
            let pose = intro_card_pose(i, 8, INTRO_PHASE1_END, stage_w, track_h, card_w, card_h);
            assert!(pose.opacity > 0.99);
            assert!(pose.left >= 0.0 && pose.left + pose.width <= stage_w + 1.0);
        }

        // At end of Phase 2, #1 and #2 pull forward on top while #3..#8 recede and fade.
        let p0 = intro_card_pose(0, 8, INTRO_DURATION, stage_w, track_h, card_w, card_h);
        let p1 = intro_card_pose(1, 8, INTRO_DURATION, stage_w, track_h, card_w, card_h);
        let p4 = intro_card_pose(4, 8, INTRO_DURATION, stage_w, track_h, card_w, card_h);
        assert!(p0.z_rank > p4.z_rank && p1.z_rank > p4.z_rank);
        assert!(p0.width > card_w && p1.width > card_w);
        assert!(p0.left < p1.left);
        assert!(p4.opacity < 0.20);
    }

    #[test]
    fn confetti_burst_spawns_particles_and_settles_to_idle() {
        let pieces = build_confetti_pieces(0xdead_beef);
        assert_eq!(pieces.len(), 84);
        assert!(confetti_active(0.0));
        assert!(confetti_active(1.2));
        assert!(!confetti_active(CONFETTI_MAX_SECS));
        assert!(!confetti_active(CONFETTI_MAX_SECS + 1.0));
    }
}
