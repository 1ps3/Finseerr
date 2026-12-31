//! FinSeerr's eight-second ident. The screening owns the clock, so a still
//! curtain during intermission never schedules a frame or an audio worker.
use gpui::{
    App, Background, Bounds, Div, FontWeight, Hsla, ObjectFit, PathBuilder, Pixels, Point,
    RenderImage, TextAlign, TextRun, Window, canvas, div, linear_color_stop, linear_gradient,
    point, prelude::*, px, relative, rgb,
};
use hik_gpui::motion::Curve;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::sync::Arc;

mod sound;
pub(crate) use sound::Sound;

const MAX_CURTAIN_CACHE_ENTRIES: usize = 2;
const CLOSED_CURTAIN_MAX_DIM: f32 = 1280.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClosedCurtainKey {
    width: u32,
    height: u32,
    light_q: u8,
    golden: bool,
}

#[derive(Default)]
struct ClosedCurtainCache {
    entries: Vec<(ClosedCurtainKey, Arc<RenderImage>)>,
    #[cfg(test)]
    builds: usize,
}

impl gpui::Global for ClosedCurtainCache {}

/// Drop any cached static closed-curtain textures from the GPU atlas.
pub(crate) fn clear_cache(w: &mut Window, cx: &mut App) {
    if !cx.has_global::<ClosedCurtainCache>() {
        return;
    }
    let drained: Vec<_> = cx
        .global_mut::<ClosedCurtainCache>()
        .entries
        .drain(..)
        .map(|(_, img)| img)
        .collect();
    for image in drained {
        cx.drop_image(image, Some(w));
    }
}

fn closed_curtain_size(bounds: Bounds<Pixels>, scale_factor: f32) -> (u32, u32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0. {
        scale_factor
    } else {
        1.
    };
    let raw_w = (bounds.size.width.as_f32() * scale).max(2.);
    let raw_h = (bounds.size.height.as_f32() * scale).max(2.);
    let shrink = (CLOSED_CURTAIN_MAX_DIM / raw_w.max(raw_h)).min(1.);
    // Quantize to 16 px steps (even) so smooth window resizes avoid per-pixel
    // churn and the left/right curtain seam always aligns to an exact column.
    let quant = |v: f32| (((v * shrink / 16.).round().max(1.) as u32) * 16).min(1280);
    (quant(raw_w).max(2), quant(raw_h).max(2))
}

fn cached_closed_curtain(
    key: ClosedCurtainKey,
    palette: Palette,
    light: f32,
    w: &mut Window,
    cx: &mut App,
) -> Arc<RenderImage> {
    {
        let cache = cx.default_global::<ClosedCurtainCache>();
        if let Some(pos) = cache.entries.iter().position(|(k, _)| *k == key) {
            let entry = cache.entries.remove(pos);
            let image = entry.1.clone();
            cache.entries.push(entry);
            return image;
        }
    }
    let image = rasterize_closed_curtain(key.width, key.height, light, palette);
    let evicted = {
        let cache = cx.default_global::<ClosedCurtainCache>();
        #[cfg(test)]
        {
            cache.builds += 1;
        }
        cache.entries.push((key, image.clone()));
        if cache.entries.len() > MAX_CURTAIN_CACHE_ENTRIES {
            Some(cache.entries.remove(0).1)
        } else {
            None
        }
    };
    if let Some(old) = evicted {
        cx.drop_image(old, Some(w));
    }
    image
}

#[inline]
fn rgb_f32(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xff) as f32,
        ((hex >> 8) & 0xff) as f32,
        (hex & 0xff) as f32,
    ]
}

/// Solve the closed curtain's vertical cubic Bézier `y(s) = target` for `s ∈ [0, 1]`.
/// Control points are `0.0, 0.34, 0.66, 1.0`, which is strictly monotonic.
#[inline]
fn solve_closed_y(target: f32) -> f32 {
    let mut s = target.clamp(0., 1.);
    for _ in 0..4 {
        let inv = 1. - s;
        let y = 3. * inv * inv * s * 0.34 + 3. * inv * s * s * 0.66 + s * s * s;
        let dy = 3. * inv * inv * 0.34 + 6. * inv * s * (0.66 - 0.34) + 3. * s * s * (1. - 0.66);
        s = (s - (y - target) / dy.max(1e-5)).clamp(0., 1.);
    }
    s
}

#[inline]
fn bayer_dither(x: u32, y: u32) -> f32 {
    let cx = x & 3;
    let cy = y & 3;
    let z = cx ^ cy;
    let threshold = ((z & 1) << 3) | ((cy & 1) << 2) | (z & 2) | ((cy & 2) >> 1);
    (threshold as f32 + 0.5) * (1. / 8.) - 1.
}

/// Rasterize the 110 static cubic Bézier drapery bands for a closed curtain (`open == 0`)
/// into a single opaque BGRA `RenderImage` matching `Drape::paint` sub-pixel for sub-pixel.
fn rasterize_closed_curtain(
    width: u32,
    height: u32,
    light: f32,
    palette: Palette,
) -> Arc<RenderImage> {
    let w = width as usize;
    let h = height as usize;
    let wf = width as f32;
    let hf = height as f32;
    let half_w = wf * 0.5;
    let night = rgb_f32(palette.night);
    let pile = rgb_f32(palette.pile);
    let highlight = rgb_f32(palette.highlight);
    let glint_left = rgb_f32(palette.glint_left);
    let glint_right = rgb_f32(palette.glint_right);

    // Precompute vertical sway factor per scanline:
    // x_local(u, s) = u + sway(u) * (b1 - b2 + 0.55 * b3).
    let mut sway_f = Vec::with_capacity(h);
    let mut sway_min = f32::INFINITY;
    let mut sway_max = f32::NEG_INFINITY;
    for y in 0..h {
        let s = solve_closed_y((y as f32 + 0.5) / hf);
        let inv = 1. - s;
        let sf = 3. * inv * inv * s - 3. * inv * s * s + 0.55 * s * s * s;
        sway_min = sway_min.min(sf);
        sway_max = sway_max.max(sf);
        sway_f.push(sf);
    }

    let sway_u = |u: f32, side: f32| (u * 26. + side).sin() * 0.035 * u * (1. - u);

    #[derive(Clone, Copy)]
    struct BandSpec {
        a: f32,
        sa: f32,
        b: f32,
        sb: f32,
        bb_left: f32,
        bb_inv_w: f32,
        c0: [f32; 3],
        a0: f32,
        c1: [f32; 3],
        a1: f32,
    }

    let make_band = |right: bool,
                     side: f32,
                     a: f32,
                     b: f32,
                     c0: [f32; 3],
                     a0: f32,
                     c1: [f32; 3],
                     a1: f32|
     -> BandSpec {
        let sa = sway_u(a, side);
        let sb = sway_u(b, side);
        let lo_a = (a + sa * sway_min).min(a + sa * sway_max);
        let hi_a = (a + sa * sway_min).max(a + sa * sway_max);
        let lo_b = (b + sb * sway_min).min(b + sb * sway_max);
        let hi_b = (b + sb * sway_min).max(b + sb * sway_max);
        let u_min = lo_a.min(lo_b);
        let u_max = hi_a.max(hi_b);
        let (bb_left, bb_right) = if right {
            (wf - half_w * u_max, wf - half_w * u_min)
        } else {
            (half_w * u_min, half_w * u_max)
        };
        let span = (bb_right - bb_left).max(1e-5);
        BandSpec {
            a,
            sa,
            b,
            sb,
            bb_left,
            bb_inv_w: 1. / span,
            c0,
            a0,
            c1,
            a1,
        }
    };

    let build_half_bands = |right: bool| -> Vec<BandSpec> {
        let side = if right { -1. } else { 1. };
        let glint = if right { glint_right } else { glint_left };
        let mut bands = Vec::with_capacity(51);
        let folds = 10;
        for i in 0..folds {
            let along = i as f32 / folds as f32;
            let edge = |part: f32| along + part / folds as f32;
            let phase = i as f32 * 2.37 + if right { 0.8 } else { 0. };
            let peak = 0.47 + 0.12 * phase.sin();
            let intensity = (0.72 + 0.18 * phase.cos()) * (0.54 + 0.46 * light);
            bands.push(make_band(
                right,
                side,
                edge(0.),
                edge(peak),
                night,
                1.,
                pile,
                intensity,
            ));
            bands.push(make_band(
                right,
                side,
                edge(peak * 0.42),
                edge(peak),
                highlight,
                0.,
                highlight,
                intensity,
            ));
            bands.push(make_band(
                right,
                side,
                edge(peak),
                edge(1.),
                highlight,
                intensity,
                night,
                1.,
            ));
            if light > 0. {
                let glow = light * (0.06 + 0.33 * along) * intensity;
                bands.push(make_band(
                    right,
                    side,
                    edge(peak - 0.08),
                    edge(peak),
                    glint,
                    0.,
                    glint,
                    glow,
                ));
                bands.push(make_band(
                    right,
                    side,
                    edge(peak),
                    edge(peak + 0.21),
                    glint,
                    glow,
                    glint,
                    0.,
                ));
            }
        }
        // Center seam shadow (`u = 0.993..1.0`).
        bands.push(make_band(right, side, 0.993, 1., night, 0., night, 1.));
        bands
    };

    let left_bands = build_half_bands(false);
    let right_bands = build_half_bands(true);

    let mut row_rgb = vec![[0f32; 3]; w];
    let mut pixels = vec![0u8; w * h * 4];

    for y in 0..h {
        let sf = sway_f[y];
        row_rgb.fill(night);

        // Paint left and right fold bands + center seam.
        for (right, bands) in [(false, &left_bands), (true, &right_bands)] {
            for band in bands {
                let ua = band.a + band.sa * sf;
                let ub = band.b + band.sb * sf;
                let (xa, xb) = if right {
                    (wf - half_w * ub, wf - half_w * ua)
                } else {
                    (half_w * ua, half_w * ub)
                };
                let (x_lo, x_hi) = if xa <= xb { (xa, xb) } else { (xb, xa) };
                let x_start = (x_lo.floor() as isize).clamp(0, w as isize) as usize;
                let x_end = (x_hi.ceil() as isize).clamp(0, w as isize) as usize;
                for (offset, dst) in row_rgb[x_start..x_end].iter_mut().enumerate() {
                    let xf = (x_start + offset) as f32;
                    let cov = ((xf + 1.).min(x_hi) - xf.max(x_lo)).clamp(0., 1.);
                    if cov <= 0. {
                        continue;
                    }
                    let px_center = xf + 0.5;
                    let raw_t = ((px_center - band.bb_left) * band.bb_inv_w).clamp(0., 1.);
                    let t = if right { 1. - raw_t } else { raw_t };
                    let a = (band.a0 + (band.a1 - band.a0) * t) * cov;
                    if a <= 0. {
                        continue;
                    }
                    let inv_a = 1. - a;
                    let sr = band.c0[0] + (band.c1[0] - band.c0[0]) * t;
                    let sg = band.c0[1] + (band.c1[1] - band.c0[1]) * t;
                    let sb = band.c0[2] + (band.c1[2] - band.c0[2]) * t;
                    dst[0] = dst[0] * inv_a + sr * a;
                    dst[1] = dst[1] * inv_a + sg * a;
                    dst[2] = dst[2] * inv_a + sb * a;
                }
            }
        }

        // Combined top falloff (180° to 0.42), bottom falloff (0° to 0.46), and outer side vignette.
        let y_frac = (y as f32 + 0.5) / hf;
        let top_a = 0.88 * (1. - (y_frac / 0.42).clamp(0., 1.));
        let bot_a = 0.95 * (1. - ((1. - y_frac) / 0.46).clamp(0., 1.));
        let vert_keep = (1. - top_a) * (1. - bot_a);
        let row_out = &mut pixels[y * w * 4..(y + 1) * w * 4];
        let y_u32 = y as u32;
        for (x, (rgb_val, px_out)) in row_rgb
            .iter()
            .zip(row_out.as_chunks_mut::<4>().0.iter_mut())
            .enumerate()
        {
            let px_center = x as f32 + 0.5;
            let u_edge = if px_center < half_w {
                px_center / half_w
            } else {
                (wf - px_center) / half_w
            }
            .clamp(0., 1.);
            let side_keep = 1. - 0.7 * (1. - u_edge);
            let keep = vert_keep * side_keep;
            let night_add = 1. - keep;
            let dither = bayer_dither(x as u32, y_u32);
            let r = rgb_val[0] * keep + night[0] * night_add + dither;
            let g = rgb_val[1] * keep + night[1] * night_add + dither;
            let b = rgb_val[2] * keep + night[2] * night_add + dither;
            // GPUI RenderImage uses BGRA byte order.
            px_out[0] = b.round().clamp(0., 255.) as u8;
            px_out[1] = g.round().clamp(0., 255.) as u8;
            px_out[2] = r.round().clamp(0., 255.) as u8;
            px_out[3] = 255;
        }
    }

    let img = RgbaImage::from_raw(width, height, pixels).expect("closed curtain RGBA buffer");
    Arc::new(RenderImage::new(smallvec![Frame::new(img)]))
}

struct Cue {
    light: f32,
    logo: f32,
    caption: f32,
    open: f32,
}

impl Cue {
    fn at(progress: f32, branding: bool) -> Self {
        let seconds = if progress.is_finite() {
            progress.clamp(0., 1.) * 8.
        } else {
            0.
        };
        let fade = |from, to| Curve::MaterialInOut.eval((seconds - from) / (to - from));
        Self {
            light: fade(0., 2.) * (1. - 0.5 * fade(6., 8.)),
            logo: if branding {
                fade(1.65, 2.6) * (1. - fade(3.45, 4.05))
            } else {
                0.
            },
            caption: fade(if branding { 3.82 } else { 2. }, 4.65) * (1. - fade(5.58, 6.18)),
            open: fade(6., 8.),
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    night: u32,
    pile: u32,
    highlight: u32,
    glint_left: u32,
    glint_right: u32,
    caption: u32,
    rule: u32,
    sparkle: bool,
}

impl Palette {
    const VELVET: Self = Self {
        night: 0x080315,
        pile: 0x351563,
        highlight: 0x753bcf,
        glint_left: 0x50d8ff,
        glint_right: 0xae74ff,
        caption: 0xf9f1ff,
        rule: 0xe5ceff,
        sparkle: false,
    };

    const GOLD: Self = Self {
        night: 0x160e03,
        pile: 0x6e4a0c,
        highlight: 0xd9a126,
        glint_left: 0xfff0a6,
        glint_right: 0xffcf5c,
        caption: 0xfff8e1,
        rule: 0xf5d47a,
        sparkle: true,
    };

    fn for_curtains(golden: bool) -> Self {
        if golden { Self::GOLD } else { Self::VELVET }
    }
}

const GOLDEN_CURTAIN_ODDS: u128 = 50;

pub(crate) const fn is_golden_roll(sample: u128) -> bool {
    sample.is_multiple_of(GOLDEN_CURTAIN_ODDS)
}

/// 1-in-50 chance for rare golden curtains on each screening.
pub(crate) fn roll_golden() -> bool {
    is_golden_roll(uuid::Uuid::new_v4().as_u128())
}

/// The last frame is fully transparent. Paint the prepared movie underneath.
pub(crate) fn stage(progress: f32, branding: bool, golden: bool, shimmer: f32) -> Div {
    let shimmer = if shimmer.is_finite() {
        shimmer.max(0.)
    } else {
        0.
    };
    render_stage(
        Cue::at(progress, branding),
        Palette::for_curtains(golden),
        shimmer,
    )
}

/// Part the velvet curtains smoothly without the pre-show logo or caption.
/// `open` runs `0.0` (closed) to `1.0` (fully parted and transparent).
pub(crate) fn reopen(open: f32, light: f32, golden: bool, shimmer: f32) -> Div {
    let open = if open.is_finite() {
        open.clamp(0., 1.)
    } else {
        0.
    };
    let light = if light.is_finite() {
        light.clamp(0., 1.)
    } else {
        0.
    };
    let shimmer = if shimmer.is_finite() {
        shimmer.max(0.)
    } else {
        0.
    };
    render_stage(
        Cue {
            light,
            logo: 0.,
            caption: 0.,
            open,
        },
        Palette::for_curtains(golden),
        shimmer,
    )
}

fn render_stage(cue: Cue, palette: Palette, shimmer: f32) -> Div {
    let stage = div().absolute().inset_0().overflow_hidden();
    if cue.open >= 1. {
        return stage;
    }
    let logo = cue.logo;
    stage
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, cx| {
                    if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                        return;
                    }
                    // Static closed curtains (e.g. Ice Cream Break and the 4s ident hold)
                    // reuse a single cached RenderImage instead of re-tessellating 110
                    // cubic Bézier paths every animation frame.
                    if cue.open <= 0.0001 && (cue.light <= 0.0001 || cue.light >= 0.9999) {
                        let (width, height) = closed_curtain_size(bounds, w.scale_factor());
                        let light = if cue.light >= 0.5 { 1. } else { 0. };
                        let key = ClosedCurtainKey {
                            width,
                            height,
                            light_q: if light >= 0.5 { 255 } else { 0 },
                            golden: palette.sparkle,
                        };
                        let image = cached_closed_curtain(key, palette, light, w, cx);
                        let _ = w.paint_image(bounds, bounds, Default::default(), image, 0, false);
                        if palette.sparkle {
                            for right in [false, true] {
                                Drape {
                                    bounds,
                                    right,
                                    cue: &cue,
                                    palette,
                                    shimmer,
                                }
                                .paint_sparkles(w);
                            }
                        }
                    } else {
                        // One completely opaque backing under the seam while closed.
                        if cue.open == 0. {
                            w.paint_quad(gpui::fill(bounds, rgb(palette.night)));
                        }
                        for right in [false, true] {
                            Drape {
                                bounds,
                                right,
                                cue: &cue,
                                palette,
                                shimmer,
                            }
                            .paint(w);
                        }
                    }
                    if cue.caption > 0. {
                        caption(bounds, cue.caption, palette, w, cx);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .when(logo > 0., |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(logo)
                    .child(
                        crate::logo::mark(288.)
                            .w(relative(0.35))
                            .h(relative(0.34))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
        })
}

fn caption(bounds: Bounds<Pixels>, opacity: f32, palette: Palette, w: &mut Window, cx: &mut App) {
    let label = "F E A T U R E    P R E S E N T A T I O N";
    let size = (bounds.size.width * 0.029)
        .min(bounds.size.height * 0.084)
        .min(px(68.));
    let mut font = w.text_style().font();
    font.weight = FontWeight::MEDIUM;
    let run = TextRun {
        len: label.len(),
        font,
        color: gpui::Hsla::from(rgb(palette.caption)).opacity(opacity),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let text = w.text_system().shape_line(label.into(), size, &[run], None);
    let origin = bounds.center() - point(text.width * 0.5, size);
    let _ = text.paint(origin, size * 2., TextAlign::Left, None, w, cx);
    for side in [-1., 1.] {
        let x = bounds.center().x + (text.width * 0.5 + size * 0.65) * side;
        let length = size * 1.65;
        let bounds = Bounds::new(
            point(if side < 0. { x - length } else { x }, bounds.center().y),
            gpui::size(length, px(1.)),
        );
        let color = Hsla::from(rgb(palette.rule));
        w.paint_quad(gpui::fill(
            bounds,
            gradient(
                if side < 0. { 90. } else { 270. },
                color.opacity(0.),
                color.opacity(opacity),
            ),
        ));
    }
}

fn gradient(angle: f32, lo: Hsla, hi: Hsla) -> Background {
    linear_gradient(angle, linear_color_stop(lo, 0.), linear_color_stop(hi, 1.))
}

// A suspended cloth section runs from the rail (first control point) to the
// floor. The leading edge is pulled at the top. The hem trails as folds gather.
// Each adjoining band shares its neighbour's edge at every aspect ratio.
struct Drape<'a> {
    bounds: Bounds<Pixels>,
    right: bool,
    cue: &'a Cue,
    palette: Palette,
    shimmer: f32,
}

impl Drape<'_> {
    fn edge(&self, u: f32) -> [Point<Pixels>; 4] {
        let width = self.bounds.size.width * 0.5;
        let height = self.bounds.size.height;
        let side = if self.right { -1. } else { 1. };
        let x = if self.right {
            self.bounds.right()
        } else {
            self.bounds.left()
        };
        let t = self.cue.open;
        let slack = t * (1. - t);
        // The rail moves first, while the hem lags gently behind.
        let sway = (u * 26. + side).sin() * 0.035 * u * (1. - u);
        let edge = |fraction: f32, curvature: f32, lag: f32| {
            let local = (u + sway * curvature) * (1. - t + slack * lag);
            point(
                x + width * (local * side),
                self.bounds.top() + height * fraction,
            )
        };
        [
            edge(0., 0., -0.22),
            edge(0.34, 1., -0.1),
            edge(0.66, -1., 0.31),
            edge(1., 0.55, 0.15),
        ]
    }

    fn band(&self, w: &mut Window, a: f32, b: f32, fill: impl Into<Background>) {
        let [p, q, r, s] = self.edge(a);
        let [z, y, x, t] = self.edge(b);
        let mut path = PathBuilder::fill();
        path.move_to(p);
        path.cubic_bezier_to(s, q, r);
        path.line_to(t);
        path.cubic_bezier_to(z, x, y);
        path.close();
        if let Ok(path) = path.build() {
            w.paint_path(path, fill);
        }
    }

    fn paint(&self, w: &mut Window) {
        let direction = if self.right { 270. } else { 90. };
        let night = Hsla::from(rgb(self.palette.night));
        self.band(w, 0., 1., night);
        let folds = 10;
        for i in 0..folds {
            let along = i as f32 / folds as f32;
            let edge = |part: f32| along + part / folds as f32;
            let phase = i as f32 * 2.37 + if self.right { 0.8 } else { 0. };
            let peak = 0.47 + 0.12 * phase.sin();
            let intensity = (0.72 + 0.18 * phase.cos()) * (0.54 + 0.46 * self.cue.light);
            let highlight = Hsla::from(rgb(self.palette.highlight)).opacity(intensity);
            let pile = Hsla::from(rgb(self.palette.pile)).opacity(intensity);
            self.band(w, edge(0.), edge(peak), gradient(direction, night, pile));
            self.band(
                w,
                edge(peak * 0.42),
                edge(peak),
                gradient(direction, highlight.opacity(0.), highlight),
            );
            self.band(
                w,
                edge(peak),
                edge(1.),
                gradient(direction, highlight, night),
            );
            // Accent light catches only the raised fibre on the inside folds.
            let glint = Hsla::from(rgb(if self.right {
                self.palette.glint_right
            } else {
                self.palette.glint_left
            }));
            let glow = glint.opacity(self.cue.light * (0.06 + 0.33 * along) * intensity);
            self.band(
                w,
                edge(peak - 0.08),
                edge(peak),
                gradient(direction, glint.opacity(0.), glow),
            );
            self.band(
                w,
                edge(peak),
                edge(peak + 0.21),
                gradient(direction, glow, glint.opacity(0.)),
            );
        }
        // Top and bottom falloff preserve a pool of light around the mark.
        self.band(
            w,
            0.,
            1.,
            linear_gradient(
                180.,
                linear_color_stop(night.opacity(0.88), 0.),
                linear_color_stop(night.opacity(0.), 0.42),
            ),
        );
        self.band(
            w,
            0.,
            1.,
            linear_gradient(
                0.,
                linear_color_stop(night.opacity(0.95), 0.),
                linear_color_stop(night.opacity(0.), 0.46),
            ),
        );
        self.band(
            w,
            0.,
            1.,
            gradient(direction, night.opacity(0.7), night.opacity(0.)),
        );
        self.band(w, 0.993, 1., gradient(direction, night.opacity(0.), night));
        if self.palette.sparkle {
            self.paint_sparkles(w);
        }
    }

    fn point_on_edge(&self, u: f32, v: f32) -> Point<Pixels> {
        let [p0, p1, p2, p3] = self.edge(u);
        let t = v.clamp(0., 1.);
        let inv = 1. - t;
        let b0 = inv * inv * inv;
        let b1 = 3. * inv * inv * t;
        let b2 = 3. * inv * t * t;
        let b3 = t * t * t;
        point(
            p0.x * b0 + p1.x * b1 + p2.x * b2 + p3.x * b3,
            p0.y * b0 + p1.y * b1 + p2.y * b2 + p3.y * b3,
        )
    }

    fn paint_sparkles(&self, w: &mut Window) {
        let folds = 10;
        let scale = (self.bounds.size.width.as_f32() / 1280.).clamp(0.55, 1.35);
        let light_boost = 0.42 + 0.58 * self.cue.light;
        // Scatter subtle woven gold-thread glints along the raised fold crests.
        for idx in 0..18usize {
            let fold = (idx * 3 + if self.right { 2 } else { 1 }) % folds;
            let phase = fold as f32 * 2.37 + if self.right { 0.8 } else { 0. };
            let peak = 0.47 + 0.12 * phase.sin();
            let u = (fold as f32 + peak) / folds as f32;
            let hash = ((idx as u32).wrapping_mul(2654435761)
                ^ if self.right { 0x9e37_79b9 } else { 0x517c_c1b7 }) as f32
                / u32::MAX as f32;
            let v = 0.14 + 0.72 * ((idx as f32 * 0.618_034 + hash * 0.27).fract());
            let speed = 1.6 + 1.8 * hash;
            let twinkle = if self.shimmer <= 0. {
                0.55 + 0.35 * (idx as f32 * 1.9).sin().abs()
            } else {
                let wave = (self.shimmer * speed + idx as f32 * 2.13 + phase).sin() * 0.5 + 0.5;
                wave * wave * wave
            };
            let alpha =
                (twinkle * light_boost * 0.85 * (1. - self.cue.open * 0.65)).clamp(0., 0.92);
            if alpha < 0.04 {
                continue;
            }
            let center = self.point_on_edge(u, v);
            let arm = px((4.2 + 5.6 * twinkle) * scale);
            let waist = arm * 0.22;
            let mut star = PathBuilder::fill();
            star.move_to(point(center.x, center.y - arm));
            star.line_to(point(center.x + waist, center.y - waist));
            star.line_to(point(center.x + arm, center.y));
            star.line_to(point(center.x + waist, center.y + waist));
            star.line_to(point(center.x, center.y + arm));
            star.line_to(point(center.x - waist, center.y + waist));
            star.line_to(point(center.x - arm, center.y));
            star.line_to(point(center.x - waist, center.y - waist));
            star.close();
            if let Ok(path) = star.build() {
                let tint = if idx % 3 == 0 { 0xfffbe0 } else { 0xffdf78 };
                w.paint_path(path, Hsla::from(rgb(tint)).opacity(alpha));
            }
            let core = px((1.4 + 1.4 * twinkle) * scale);
            w.paint_quad(gpui::fill(
                Bounds::new(
                    point(center.x - core, center.y - core),
                    gpui::size(core * 2., core * 2.),
                ),
                Hsla::from(rgb(0xffffff)).opacity(alpha * 0.9),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn stage_tracks_the_player_across_each_cue(cx: &mut gpui::TestAppContext) {
        struct Theatre(f32, bool);
        impl gpui::Render for Theatre {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .relative()
                    .size_full()
                    .child(stage(self.0, true, self.1, 1.25).debug_selector(|| "curtain".into()))
            }
        }
        let (view, cx) = cx.add_window_view(|_, _| Theatre(0., false));
        for golden in [false, true] {
            for (width, height) in [(480., 270.), (1240., 760.), (1920., 804.)] {
                let screen = gpui::size(px(width), px(height));
                cx.simulate_resize(screen);
                for progress in [0., 0.36, 0.62, 0.85, 1.] {
                    cx.update(|w, app| {
                        view.update(app, |v, cx| {
                            v.0 = progress;
                            v.1 = golden;
                            cx.notify();
                        });
                        w.draw(app).clear(app);
                    });
                    assert_eq!(cx.debug_bounds("curtain").unwrap().size, screen);
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn closed_curtain_cache_reuses_texture_and_evicts_on_resize(cx: &mut gpui::TestAppContext) {
        struct BreakStage {
            golden: bool,
            shimmer: f32,
        }
        impl gpui::Render for BreakStage {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .relative()
                    .size_full()
                    .child(stage(0., false, self.golden, self.shimmer))
            }
        }
        let (view, cx) = cx.add_window_view(|_, _| BreakStage {
            golden: false,
            shimmer: 0.,
        });
        cx.simulate_resize(gpui::size(px(1240.), px(760.)));
        cx.update(|w, app| {
            w.draw(app).clear(app);
        });
        let builds_after_first = cx.update(|_, app| app.global::<ClosedCurtainCache>().builds);
        // Repeated frames at the same size hit the cache without re-rasterizing.
        for step in 0..8 {
            cx.update(|w, app| {
                view.update(app, |v, cx| {
                    v.shimmer = step as f32 * 0.1;
                    cx.notify();
                });
                w.draw(app).clear(app);
            });
        }
        cx.update(|_, app| {
            let cache = app.global::<ClosedCurtainCache>();
            assert_eq!(cache.builds, builds_after_first);
            assert!(cache.entries.len() <= MAX_CURTAIN_CACHE_ENTRIES);
        });
        // Switching sizes and palettes stays bounded by MAX_CURTAIN_CACHE_ENTRIES.
        for (size, golden) in [
            (gpui::size(px(1240.), px(760.)), true),
            (gpui::size(px(640.), px(360.)), false),
            (gpui::size(px(1920.), px(1080.)), true),
        ] {
            cx.simulate_resize(size);
            cx.update(|w, app| {
                view.update(app, |v, cx| {
                    v.golden = golden;
                    cx.notify();
                });
                w.draw(app).clear(app);
            });
        }
        cx.update(|w, app| {
            let cache = app.global::<ClosedCurtainCache>();
            assert_eq!(cache.builds, builds_after_first + 3);
            assert!(cache.entries.len() <= MAX_CURTAIN_CACHE_ENTRIES);
            clear_cache(w, app);
            assert!(app.global::<ClosedCurtainCache>().entries.is_empty());
        });
    }

    #[test]
    fn rasterized_closed_curtain_is_opaque_and_distinguishes_palette_and_lighting() {
        let velvet_dim = rasterize_closed_curtain(160, 96, 0., Palette::VELVET);
        let velvet_lit = rasterize_closed_curtain(160, 96, 1., Palette::VELVET);
        let golden_dim = rasterize_closed_curtain(160, 96, 0., Palette::GOLD);
        assert_eq!(velvet_dim.size(0).width.0, 160);
        assert_eq!(velvet_dim.size(0).height.0, 96);
        let px_v0 = velvet_dim.as_bytes(0).unwrap();
        let px_v1 = velvet_lit.as_bytes(0).unwrap();
        let px_g0 = golden_dim.as_bytes(0).unwrap();
        assert!(px_v0.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert_ne!(px_v0, px_v1);
        assert_ne!(px_v0, px_g0);
    }

    #[test]
    fn golden_curtains_trigger_exactly_one_in_fifty() {
        let hits = (0u128..1000).filter(|&n| is_golden_roll(n)).count();
        assert_eq!(hits, 20);
        assert!(is_golden_roll(0));
        assert!(!is_golden_roll(1));
        assert!(!is_golden_roll(49));
        assert!(is_golden_roll(50));
        assert!(!is_golden_roll(51));
        assert!(!is_golden_roll(99));
        assert!(is_golden_roll(100));
        assert_ne!(
            Palette::for_curtains(true).highlight,
            Palette::for_curtains(false).highlight
        );
    }

    #[test]
    fn curtain_sequence_respects_branding_and_reveals_the_entire_frame() {
        let still = Cue::at(0., false);
        assert_eq!((still.logo, still.caption, still.open), (0., 0., 0.));
        assert_eq!(Cue::at(3. / 8., true).logo, 1.);
        assert_eq!(Cue::at(3. / 8., false).logo, 0.);
        for branding in [true, false] {
            assert_eq!(Cue::at(5. / 8., branding).caption, 1.);
            assert_eq!(Cue::at(6. / 8., branding).open, 0.);
            assert_eq!(Cue::at(1., branding).open, 1.);
        }
    }

    #[test]
    fn fabric_closes_the_seam_and_never_reverses() {
        let bounds = Bounds::new(point(px(4.), px(5.)), gpui::size(px(480.), px(270.)));
        for right in [false, true] {
            let mut old = [bounds.center(); 4];
            for i in 0..=100 {
                let cue = Cue::at(i as f32 / 100., true);
                let next = Drape {
                    bounds,
                    right,
                    cue: &cue,
                    palette: Palette::VELVET,
                    shimmer: 0.,
                }
                .edge(1.);
                for (new, prev) in next.iter().zip(old) {
                    if right {
                        assert!(new.x >= prev.x);
                    } else {
                        assert!(new.x <= prev.x);
                    }
                }
                if i == 100 {
                    assert_eq!(
                        next[0].x,
                        if right { bounds.right() } else { bounds.left() }
                    );
                }
                old = next;
            }
        }
    }
}
