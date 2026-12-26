//! Shared rounded-canvas backdrop and scrimmed-artwork renderer.
//!
//! GPUI's `overflow_hidden()` installs a rectangular content mask, and each
//! `paint_image` / `paint_quad` independently anti-aliases its own corner SDF.
//! Compositing a semi-transparent dark scrim quad on top of a rounded opaque
//! photo leaks bright un-scrimmed pixels along the corner arc (`c * P * (1 - s*c)`),
//! while pulling the photo radius inward creates a dark trench. Baking scrims
//! into the image pixels before painting produces a single rounded surface with
//! one clean anti-aliased edge flush against the container's concentric corners.
use super::cover_bounds;
use gpui::{
    App, Bounds, ContentMask, Corners, DevicePixels, Div, Hsla, Pixels, RenderImage, Rgba, Size,
    Window, canvas, div, fill, point, prelude::*, px, size,
};
use hik_gpui::{layout::ShellLayout, tokens::HikTheme};
use image::{
    Frame, GenericImageView, ImageBuffer, RgbaImage,
    imageops::{FilterType, resize},
};
use smallvec::SmallVec;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
};

const MAX_SCRIM_CACHE_ENTRIES: usize = 8;

#[derive(Default)]
struct ScrimImageCache {
    entries: Vec<(u64, Arc<RenderImage>)>,
}

impl gpui::Global for ScrimImageCache {}

fn cached_scrim_image(
    key: u64,
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce() -> Option<Arc<RenderImage>>,
) -> Option<Arc<RenderImage>> {
    {
        let cache = cx.default_global::<ScrimImageCache>();
        if let Some(pos) = cache.entries.iter().position(|(k, _)| *k == key) {
            let entry = cache.entries.remove(pos);
            let image = entry.1.clone();
            cache.entries.push(entry);
            return Some(image);
        }
    }
    let image = build()?;
    let evicted = {
        let cache = cx.default_global::<ScrimImageCache>();
        cache.entries.push((key, image.clone()));
        if cache.entries.len() > MAX_SCRIM_CACHE_ENTRIES {
            Some(cache.entries.remove(0).1)
        } else {
            None
        }
    };
    if let Some(old) = evicted {
        cx.drop_image(old, Some(window));
    }
    Some(image)
}

/// Inner corner radius of the shell canvas content box (inside its 1 px border).
pub(crate) fn canvas_inner_radius(t: &HikTheme, compact: bool) -> f32 {
    if compact {
        return 0.;
    }
    let layout = ShellLayout::for_theme(t.id);
    if layout.glass {
        0.
    } else {
        (layout.canvas_radius - 1.).max(0.)
    }
}

/// Linear contrast or canvas-blend scrim aligned to the backdrop's full bounds.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Scrim {
    Horizontal { from: Hsla, to: Hsla },
    BottomUp { from: Hsla, to: Hsla },
    TopDown { from: Hsla, to: Hsla },
    PosterFade { offset: f32, from: Hsla, to: Hsla },
}

impl Scrim {
    pub(crate) fn horizontal(from: impl Into<Hsla>, to: impl Into<Hsla>) -> Self {
        Self::Horizontal {
            from: from.into(),
            to: to.into(),
        }
    }

    pub(crate) fn bottom_up(from: impl Into<Hsla>, to: impl Into<Hsla>) -> Self {
        Self::BottomUp {
            from: from.into(),
            to: to.into(),
        }
    }

    pub(crate) fn top_down(from: impl Into<Hsla>, to: impl Into<Hsla>) -> Self {
        Self::TopDown {
            from: from.into(),
            to: to.into(),
        }
    }

    pub(crate) fn poster_fade(offset: f32, from: impl Into<Hsla>, to: impl Into<Hsla>) -> Self {
        Self::PosterFade {
            offset,
            from: from.into(),
            to: to.into(),
        }
    }

    fn hash_into<H: Hasher>(self, h: &mut H) {
        fn hash_hsla<H: Hasher>(c: Hsla, h: &mut H) {
            let r: Rgba = c.into();
            (r.r.to_bits(), r.g.to_bits(), r.b.to_bits(), r.a.to_bits()).hash(h);
        }
        match self {
            Self::Horizontal { from, to } => {
                0u8.hash(h);
                hash_hsla(from, h);
                hash_hsla(to, h);
            }
            Self::BottomUp { from, to } => {
                1u8.hash(h);
                hash_hsla(from, h);
                hash_hsla(to, h);
            }
            Self::TopDown { from, to } => {
                2u8.hash(h);
                hash_hsla(from, h);
                hash_hsla(to, h);
            }
            Self::PosterFade { offset, from, to } => {
                3u8.hash(h);
                offset.round().to_bits().hash(h);
                hash_hsla(from, h);
                hash_hsla(to, h);
            }
        }
    }

    fn is_black(self) -> bool {
        let (from, to) = match self {
            Self::Horizontal { from, to }
            | Self::BottomUp { from, to }
            | Self::TopDown { from, to }
            | Self::PosterFade { from, to, .. } => (from, to),
        };
        let a: Rgba = from.into();
        let b: Rgba = to.into();
        a.r <= 1e-4 && a.g <= 1e-4 && a.b <= 1e-4 && b.r <= 1e-4 && b.g <= 1e-4 && b.b <= 1e-4
    }

    fn is_horizontal(self) -> bool {
        matches!(self, Self::Horizontal { .. })
    }

    fn sample_rgba(self, x_rel: f32, y_rel: f32, bounds_w: f32, bounds_h: f32) -> Rgba {
        let (from, to, t) = match self {
            Self::Horizontal { from, to } => {
                let t = if bounds_w > 0. { x_rel / bounds_w } else { 0. };
                (from, to, t)
            }
            Self::BottomUp { from, to } => {
                let t = if bounds_h > 0. {
                    (bounds_h - y_rel) / bounds_h
                } else {
                    0.
                };
                (from, to, t)
            }
            Self::TopDown { from, to } => {
                let t = if bounds_h > 0. { y_rel / bounds_h } else { 0. };
                (from, to, t)
            }
            Self::PosterFade { offset, from, to } => {
                let span = bounds_h - offset;
                let t = if span > 0. {
                    (bounds_h - y_rel) / span
                } else if y_rel >= offset {
                    0.
                } else {
                    1.
                };
                (from, to, t)
            }
        };
        let a: Rgba = from.into();
        let b: Rgba = to.into();
        let t = t.clamp(0., 1.);
        Rgba {
            r: a.r + (b.r - a.r) * t,
            g: a.g + (b.g - a.g) * t,
            b: a.b + (b.b - a.b) * t,
            a: a.a + (b.a - a.a) * t,
        }
    }
}

/// Ordered 4x4 Bayer dither in `[-0.5, +0.5)` LSB to prevent dark-gradient banding.
#[inline]
fn bayer_dither(x: u32, y: u32) -> f32 {
    let cx = x & 3;
    let cy = y & 3;
    let z = cx ^ cy;
    let threshold = ((z & 1) << 3) | ((cy & 1) << 2) | (z & 2) | ((cy & 2) >> 1);
    ((threshold as f32 + 0.5) * (1.0 / 8.0) - 1.0) * 0.5
}

#[inline]
fn source_over_bgra(dst: [f32; 4], src: Rgba) -> [f32; 4] {
    let sa = src.a.clamp(0., 1.);
    if sa <= 0. {
        return dst;
    }
    let inv = 1. - sa;
    let da = dst[3];
    let out_a = sa + da * inv;
    if out_a <= f32::EPSILON {
        return [0.; 4];
    }
    let sb = src.b * 255. * sa;
    let sg = src.g * 255. * sa;
    let sr = src.r * 255. * sa;
    if da >= 0.999 {
        [sb + dst[0] * inv, sg + dst[1] * inv, sr + dst[2] * inv, 1.]
    } else {
        let dscale = da * inv;
        [
            (sb + dst[0] * dscale) / out_a,
            (sg + dst[1] * dscale) / out_a,
            (sr + dst[2] * dscale) / out_a,
            out_a,
        ]
    }
}

/// Composite `scrims` directly onto straight-alpha BGRA `pixels` in sRGB space.
#[allow(clippy::too_many_arguments)]
fn bake_scrims_onto(
    pixels: &mut RgbaImage,
    rel_left: f32,
    rel_top: f32,
    fitted_w: f32,
    fitted_h: f32,
    bounds_w: f32,
    bounds_h: f32,
    scrims: &[Scrim],
) {
    if scrims.is_empty() {
        return;
    }
    let (w, h) = pixels.dimensions();
    if w == 0 || h == 0 {
        return;
    }

    // Fast separable path: a prefix of pure-black scrims (commutative darkening)
    // followed by vertical-only colored scrims (such as PosterFade).
    let black_prefix = scrims.iter().take_while(|s| s.is_black()).count();
    let tail = &scrims[black_prefix..];
    let vertical_tail = tail.iter().all(|s| !s.is_horizontal());

    let mut col_k = vec![1.0_f32; w as usize];
    let mut row_k = vec![1.0_f32; h as usize];
    for &scrim in &scrims[..black_prefix] {
        if scrim.is_horizontal() {
            for (x, k) in col_k.iter_mut().enumerate() {
                let x_rel = rel_left + ((x as f32 + 0.5) / w as f32) * fitted_w;
                let a = scrim.sample_rgba(x_rel, 0., bounds_w, bounds_h).a;
                *k *= 1. - a.clamp(0., 1.);
            }
        } else {
            for (y, k) in row_k.iter_mut().enumerate() {
                let y_rel = rel_top + ((y as f32 + 0.5) / h as f32) * fitted_h;
                let a = scrim.sample_rgba(0., y_rel, bounds_w, bounds_h).a;
                *k *= 1. - a.clamp(0., 1.);
            }
        }
    }

    if vertical_tail {
        // Precompute combined premultiplied BGRA overlay per row for the colored tail.
        let mut row_over: Option<Vec<[f32; 4]>> = (!tail.is_empty()).then(|| {
            (0..h)
                .map(|y| {
                    let y_rel = rel_top + ((y as f32 + 0.5) / h as f32) * fitted_h;
                    let mut acc = [0.0_f32; 4]; // premultiplied [b*255, g*255, r*255, a]
                    for &scrim in tail {
                        let s = scrim.sample_rgba(0., y_rel, bounds_w, bounds_h);
                        let sa = s.a.clamp(0., 1.);
                        if sa <= 0. {
                            continue;
                        }
                        let inv = 1. - sa;
                        acc[0] = s.b * 255. * sa + acc[0] * inv;
                        acc[1] = s.g * 255. * sa + acc[1] * inv;
                        acc[2] = s.r * 255. * sa + acc[2] * inv;
                        acc[3] = sa + acc[3] * inv;
                    }
                    acc
                })
                .collect()
        });

        let raw = pixels.as_mut();
        let row_bytes = w as usize * 4;
        for (y, row) in raw.chunks_exact_mut(row_bytes).enumerate() {
            let rk = row_k[y];
            let ov = row_over.as_mut().map(|v| v[y]);
            let y_u32 = y as u32;
            for (x, px_bytes) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let k = col_k[x] * rk;
                let pa = px_bytes[3];
                let (mut b, mut g, mut r, mut a) = if pa == 255 {
                    (
                        px_bytes[0] as f32 * k,
                        px_bytes[1] as f32 * k,
                        px_bytes[2] as f32 * k,
                        1.0_f32,
                    )
                } else {
                    let pa_f = pa as f32 / 255.;
                    let out_a = (1. - k) + pa_f * k;
                    let scale = if out_a > f32::EPSILON {
                        (pa_f * k) / out_a
                    } else {
                        0.
                    };
                    (
                        px_bytes[0] as f32 * scale,
                        px_bytes[1] as f32 * scale,
                        px_bytes[2] as f32 * scale,
                        out_a,
                    )
                };
                if let Some([ob, og, or, oa]) = ov
                    && oa > 0.
                {
                    let inv = 1. - oa;
                    if a >= 0.999 {
                        b = ob + b * inv;
                        g = og + g * inv;
                        r = or + r * inv;
                    } else {
                        let out_a = oa + a * inv;
                        if out_a > f32::EPSILON {
                            let d = a * inv;
                            b = (ob + b * d) / out_a;
                            g = (og + g * d) / out_a;
                            r = (or + r * d) / out_a;
                        }
                        a = out_a;
                    }
                }
                let dither = bayer_dither(x as u32, y_u32);
                px_bytes[0] = (b + dither).round().clamp(0., 255.) as u8;
                px_bytes[1] = (g + dither).round().clamp(0., 255.) as u8;
                px_bytes[2] = (r + dither).round().clamp(0., 255.) as u8;
                px_bytes[3] = (a * 255.).round().clamp(0., 255.) as u8;
            }
        }
        return;
    }

    // General fallback for arbitrary non-black horizontal scrim ordering.
    let raw = pixels.as_mut();
    let row_bytes = w as usize * 4;
    for (y, row) in raw.chunks_exact_mut(row_bytes).enumerate() {
        let y_rel = rel_top + ((y as f32 + 0.5) / h as f32) * fitted_h;
        let rk = row_k[y];
        for (x, px_bytes) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x_rel = rel_left + ((x as f32 + 0.5) / w as f32) * fitted_w;
            let k = col_k[x] * rk;
            let pa_f = px_bytes[3] as f32 / 255.;
            let out_a = (1. - k) + pa_f * k;
            let scale = if out_a > f32::EPSILON {
                (pa_f * k) / out_a
            } else {
                0.
            };
            let mut color = [
                px_bytes[0] as f32 * scale,
                px_bytes[1] as f32 * scale,
                px_bytes[2] as f32 * scale,
                out_a,
            ];
            for &scrim in tail {
                color =
                    source_over_bgra(color, scrim.sample_rgba(x_rel, y_rel, bounds_w, bounds_h));
            }
            let dither = bayer_dither(x as u32, y as u32);
            px_bytes[0] = (color[0] + dither).round().clamp(0., 255.) as u8;
            px_bytes[1] = (color[1] + dither).round().clamp(0., 255.) as u8;
            px_bytes[2] = (color[2] + dither).round().clamp(0., 255.) as u8;
            px_bytes[3] = (color[3] * 255.).round().clamp(0., 255.) as u8;
        }
    }
}

/// Crop `source` with `ObjectFit::Cover` at `(anchor_x, anchor_y)`, resize to
/// `(width_px, height_px)`, and bake the sidebar cinema-card vertical scrim
/// (`0.06` top to `0.84` bottom) directly into the texture so `HikInteractiveCard`
/// paints one rounded image with zero corner-bleed overlay.
pub(crate) fn rail_scrimmed_image(
    source: &Arc<RenderImage>,
    width_px: u32,
    height_px: u32,
    anchor_x: f32,
    anchor_y: f32,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let dw = width_px.clamp(1, 2048);
    let dh = height_px.clamp(1, 2048);
    let mut hasher = DefaultHasher::new();
    (
        "rail-scrim",
        source.id,
        dw,
        dh,
        anchor_x.to_bits(),
        anchor_y.to_bits(),
    )
        .hash(&mut hasher);
    let key = hasher.finish();
    cached_scrim_image(key, window, cx, || {
        build_rail_scrimmed_image(source, dw, dh, anchor_x, anchor_y)
    })
}

fn build_rail_scrimmed_image(
    source: &RenderImage,
    dw: u32,
    dh: u32,
    anchor_x: f32,
    anchor_y: f32,
) -> Option<Arc<RenderImage>> {
    let img_size = source.size(0);
    let sw = u32::try_from(img_size.width.0).ok()?;
    let sh = u32::try_from(img_size.height.0).ok()?;
    if sw == 0 || sh == 0 {
        return None;
    }
    let bytes = source.as_bytes(0)?;
    let input = ImageBuffer::<image::Rgba<u8>, _>::from_raw(sw, sh, bytes)?;
    let (swf, shf, dwf, dhf) = (sw as f32, sh as f32, dw as f32, dh as f32);
    let zoom = (dwf / swf).max(dhf / shf);
    let (rw, rh) = (swf * zoom, shf * zoom);
    let vw = (swf * dwf / rw).round().clamp(1., swf);
    let vh = (shf * dhf / rh).round().clamp(1., shf);
    let cx = ((swf - vw) * anchor_x).round().clamp(0., swf - vw) as u32;
    let cy = ((shf - vh) * anchor_y).round().clamp(0., shf - vh) as u32;
    let cw = (vw as u32).min(sw - cx).max(1);
    let ch = (vh as u32).min(sh - cy).max(1);
    let view = input.view(cx, cy, cw, ch);
    let mut pixels = if view.pixels().any(|(_, _, p)| p[3] != 255) {
        let crop = RgbaImage::from_fn(cw, ch, |x, y| {
            let mut p = view.get_pixel(x, y);
            let a = p[3] as u16;
            for v in &mut p.0[..3] {
                *v = ((*v as u16 * a + 127) / 255) as u8;
            }
            p
        });
        let mut resized = resize(&crop, dw, dh, FilterType::Triangle);
        for p in resized.pixels_mut() {
            let a = p[3] as u16;
            for v in &mut p.0[..3] {
                *v = (*v as u16 * 255 + a / 2)
                    .checked_div(a)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
        resized
    } else {
        resize(&*view, dw, dh, FilterType::Triangle)
    };
    let scrim = [Scrim::top_down(
        gpui::black().opacity(0.06),
        gpui::black().opacity(0.84),
    )];
    bake_scrims_onto(&mut pixels, 0., 0., dwf, dhf, dwf, dhf, &scrim);
    Some(Arc::new(RenderImage::new(
        SmallVec::<[Frame; 1]>::from_elem(Frame::new(pixels), 1),
    )))
}

/// Full-bleed rounded backdrop surface with optional crossfade and scrims.
pub(crate) struct Backdrop {
    fill: Hsla,
    radius: f32,
    previous: Option<Arc<RenderImage>>,
    image: Option<Arc<RenderImage>>,
    opacity: f32,
    scrims: Vec<Scrim>,
}

impl Backdrop {
    pub(crate) fn new(fill_color: impl Into<Hsla>, radius: f32) -> Self {
        Self {
            fill: fill_color.into(),
            radius: radius.max(0.),
            previous: None,
            image: None,
            opacity: 1.,
            scrims: Vec::new(),
        }
    }

    pub(crate) fn previous(mut self, image: Option<Arc<RenderImage>>) -> Self {
        self.previous = image;
        self
    }

    pub(crate) fn image(mut self, image: Option<Arc<RenderImage>>) -> Self {
        self.image = image;
        self
    }

    pub(crate) fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0., 1.);
        self
    }

    pub(crate) fn scrim(mut self, scrim: Scrim) -> Self {
        self.scrims.push(scrim);
        self
    }

    pub(crate) fn detail_fade(self, poster_top: f32, theme: &HikTheme) -> Self {
        let dark = gpui::black();
        self.scrim(Scrim::horizontal(dark.opacity(0.77), dark.opacity(0.04)))
            .scrim(Scrim::bottom_up(dark.opacity(0.95), dark.opacity(0.04)))
            .scrim(Scrim::top_down(dark.opacity(0.54), dark.opacity(0.)))
            .scrim(Scrim::poster_fade(
                poster_top,
                theme.bg_canvas,
                theme.bg_canvas.opacity(0.),
            ))
    }

    pub(crate) fn render(self) -> Div {
        let Self {
            fill: fill_color,
            radius,
            previous,
            image,
            opacity,
            scrims,
        } = self;
        let scrims = Arc::<[Scrim]>::from(scrims);
        let crossfading = image.is_some() && opacity > 0.001 && opacity < 0.999;
        if !crossfading {
            let photo = if opacity > 0.001 {
                image.or(previous)
            } else {
                previous
            };
            return div().absolute().inset_0().child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let Some((visible, paint, corners)) =
                            clipped_surface(w.content_mask().bounds, bounds, radius)
                        else {
                            return;
                        };
                        let frame = cover_frame(w.content_mask().bounds, bounds);
                        w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                            paint_backdrop_layer(
                                w,
                                cx,
                                photo.as_ref(),
                                fill_color,
                                frame,
                                bounds,
                                paint,
                                corners,
                                &scrims,
                            );
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        }

        let incoming = image.expect("crossfading requires an incoming image");
        let base_scrims = scrims.clone();
        let base = canvas(
            |_, _, _| (),
            move |bounds, _, w, cx| {
                let Some((visible, paint, corners)) =
                    clipped_surface(w.content_mask().bounds, bounds, radius)
                else {
                    return;
                };
                let frame = cover_frame(w.content_mask().bounds, bounds);
                w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                    paint_backdrop_layer(
                        w,
                        cx,
                        previous.as_ref(),
                        fill_color,
                        frame,
                        bounds,
                        paint,
                        corners,
                        &base_scrims,
                    );
                });
            },
        )
        .absolute()
        .inset_0();
        let top = div().absolute().inset_0().opacity(opacity).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, cx| {
                    let Some((visible, paint, corners)) =
                        clipped_surface(w.content_mask().bounds, bounds, radius)
                    else {
                        return;
                    };
                    let frame = cover_frame(w.content_mask().bounds, bounds);
                    w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                        paint_backdrop_layer(
                            w,
                            cx,
                            Some(&incoming),
                            fill_color,
                            frame,
                            bounds,
                            paint,
                            corners,
                            &scrims,
                        );
                    });
                },
            )
            .absolute()
            .inset_0(),
        );
        div().absolute().inset_0().child(base).child(top)
    }
}

/// Frame cover-scaled artwork to the live canvas size so Discovery, Details, and
/// TV Series never zoom or crop the same backdrop differently due to bleed gutters.
fn cover_frame(clip: Bounds<Pixels>, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    if clip.size.width > px(0.) && clip.size.height > px(0.) {
        Bounds::new(point(clip.origin.x, bounds.origin.y), clip.size)
    } else {
        bounds
    }
}

/// Scroll-invariant local image placement relative to `source.origin`, ensuring
/// expanded detail heroes stay covered down to `source.bottom()` while keeping
/// horizontal framing locked to `frame.size.width`.
fn local_backdrop_fitted(
    frame: Bounds<Pixels>,
    source: Bounds<Pixels>,
    image_size: Size<DevicePixels>,
) -> Bounds<Pixels> {
    let local_frame = Bounds::new(point(frame.origin.x - source.origin.x, px(0.)), frame.size);
    let covered = cover_bounds(local_frame, image_size, 0.5, 1.);
    let vertical_span = Bounds::new(
        point(local_frame.origin.x, px(0.)),
        size(local_frame.size.width, source.size.height),
    );
    enclose(covered, vertical_span)
}

fn backdrop_cache_key(
    image_id: Option<gpui::ImageId>,
    fill_color: Hsla,
    local_fitted: Bounds<Pixels>,
    source_size: Size<Pixels>,
    scrims: &[Scrim],
) -> u64 {
    let q = |v: Pixels| f32::from(v).round() as i32;
    let mut hasher = DefaultHasher::new();
    match image_id {
        Some(id) => {
            1u8.hash(&mut hasher);
            id.hash(&mut hasher);
        }
        None => {
            0u8.hash(&mut hasher);
            let r: Rgba = fill_color.into();
            (r.r.to_bits(), r.g.to_bits(), r.b.to_bits(), r.a.to_bits()).hash(&mut hasher);
        }
    }
    (
        q(local_fitted.origin.x),
        q(local_fitted.origin.y),
        q(local_fitted.size.width),
        q(local_fitted.size.height),
        q(source_size.width),
        q(source_size.height),
    )
        .hash(&mut hasher);
    scrims.len().hash(&mut hasher);
    for &s in scrims {
        s.hash_into(&mut hasher);
    }
    hasher.finish()
}

fn build_scrimmed_backdrop_photo(
    source: &RenderImage,
    local_fitted: Bounds<Pixels>,
    source_size: Size<Pixels>,
    scrims: &[Scrim],
) -> Option<Arc<RenderImage>> {
    let img_size = source.size(0);
    let w = u32::try_from(img_size.width.0).ok()?;
    let h = u32::try_from(img_size.height.0).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    let bytes = source.as_bytes(0)?;
    let mut pixels = RgbaImage::from_raw(w, h, bytes.to_vec())?;
    bake_scrims_onto(
        &mut pixels,
        f32::from(local_fitted.origin.x),
        f32::from(local_fitted.origin.y),
        f32::from(local_fitted.size.width),
        f32::from(local_fitted.size.height),
        f32::from(source_size.width),
        f32::from(source_size.height),
        scrims,
    );
    Some(Arc::new(RenderImage::new(
        SmallVec::<[Frame; 1]>::from_elem(Frame::new(pixels), 1),
    )))
}

fn build_scrimmed_solid_fill(
    fill_color: Hsla,
    source_size: Size<Pixels>,
    scrims: &[Scrim],
) -> Option<Arc<RenderImage>> {
    const W: u32 = 64;
    const H: u32 = 256;
    let c: Rgba = fill_color.into();
    let base = image::Rgba([
        (c.b * 255.).round().clamp(0., 255.) as u8,
        (c.g * 255.).round().clamp(0., 255.) as u8,
        (c.r * 255.).round().clamp(0., 255.) as u8,
        (c.a * 255.).round().clamp(0., 255.) as u8,
    ]);
    let mut pixels = RgbaImage::from_pixel(W, H, base);
    let bw = f32::from(source_size.width).max(1.);
    let bh = f32::from(source_size.height).max(1.);
    bake_scrims_onto(&mut pixels, 0., 0., bw, bh, bw, bh, scrims);
    Some(Arc::new(RenderImage::new(
        SmallVec::<[Frame; 1]>::from_elem(Frame::new(pixels), 1),
    )))
}

#[allow(clippy::too_many_arguments)]
fn paint_backdrop_layer(
    window: &mut Window,
    cx: &mut App,
    photo: Option<&Arc<RenderImage>>,
    fill_color: Hsla,
    frame: Bounds<Pixels>,
    source: Bounds<Pixels>,
    paint: Bounds<Pixels>,
    corners: Corners<Pixels>,
    scrims: &[Scrim],
) {
    if let Some(art) = photo {
        let local_fitted = local_backdrop_fitted(frame, source, art.size(0));
        let fitted = enclose(
            Bounds::new(source.origin + local_fitted.origin, local_fitted.size),
            paint,
        );
        let painted = if scrims.is_empty() {
            art.clone()
        } else {
            let key =
                backdrop_cache_key(Some(art.id), fill_color, local_fitted, source.size, scrims);
            cached_scrim_image(key, window, cx, || {
                build_scrimmed_backdrop_photo(art, local_fitted, source.size, scrims)
            })
            .unwrap_or_else(|| art.clone())
        };
        let _ = window.paint_image(paint, fitted, corners, painted, 0, false);
    } else if scrims.is_empty() {
        window.paint_quad(fill(paint, fill_color).corner_radii(corners));
    } else {
        let local_bounds = Bounds::new(point(px(0.), px(0.)), source.size);
        let key = backdrop_cache_key(None, fill_color, local_bounds, source.size, scrims);
        if let Some(baked) = cached_scrim_image(key, window, cx, || {
            build_scrimmed_solid_fill(fill_color, source.size, scrims)
        }) {
            let fitted = enclose(source, paint);
            let _ = window.paint_image(paint, fitted, corners, baked, 0, false);
        } else {
            window.paint_quad(fill(paint, fill_color).corner_radii(corners));
        }
    }
}

fn enclose(image_bounds: Bounds<Pixels>, paint: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(
            image_bounds.left().min(paint.left()),
            image_bounds.top().min(paint.top()),
        ),
        point(
            image_bounds.right().max(paint.right()),
            image_bounds.bottom().max(paint.bottom()),
        ),
    )
}

pub(crate) fn rounded_subrect_corners(
    outer: Bounds<Pixels>,
    inner: Bounds<Pixels>,
    radius: f32,
) -> Corners<Pixels> {
    if radius <= 0. {
        return Corners::all(px(0.));
    }
    let left = (f32::from(inner.left()) - f32::from(outer.left())).max(0.);
    let right = (f32::from(outer.right()) - f32::from(inner.right())).max(0.);
    let top = (f32::from(inner.top()) - f32::from(outer.top())).max(0.);
    let bottom = (f32::from(outer.bottom()) - f32::from(inner.bottom())).max(0.);
    let corner = |dx: f32, dy: f32| px((radius - dx.max(dy)).max(0.));
    Corners {
        top_left: corner(left, top),
        top_right: corner(right, top),
        bottom_right: corner(right, bottom),
        bottom_left: corner(left, bottom),
    }
}

fn clipped_surface(
    clip: Bounds<Pixels>,
    bounds: Bounds<Pixels>,
    radius: f32,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>, Corners<Pixels>)> {
    let visible = bounds.intersect(&clip);
    if visible.is_empty() {
        return None;
    }
    let corners = rounded_subrect_corners(clip, visible, radius);
    let mut paint = visible;
    let top_r = f32::from(corners.top_left).max(f32::from(corners.top_right));
    let bottom_r = f32::from(corners.bottom_left).max(f32::from(corners.bottom_right));
    if top_r > 0. && bottom_r == 0. {
        let min_h = px(top_r * 2.);
        if paint.size.height < min_h {
            paint.size.height = min_h;
        }
    } else if bottom_r > 0. && top_r == 0. {
        let min_h = px(bottom_r * 2.);
        if paint.size.height < min_h {
            let bottom = paint.bottom();
            paint.origin.y = bottom - min_h;
            paint.size.height = min_h;
        }
    }
    let left_r = f32::from(corners.top_left).max(f32::from(corners.bottom_left));
    let right_r = f32::from(corners.top_right).max(f32::from(corners.bottom_right));
    if left_r > 0. && right_r == 0. {
        let min_w = px(left_r * 2.);
        if paint.size.width < min_w {
            paint.size.width = min_w;
        }
    } else if right_r > 0. && left_r == 0. {
        let min_w = px(right_r * 2.);
        if paint.size.width < min_w {
            let right = paint.right();
            paint.origin.x = right - min_w;
            paint.size.width = min_w;
        }
    }
    let corners = corners.clamp_radii_for_quad_size(paint.size);
    Some((visible, paint, corners))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;
    use hik_gpui::tokens::{ThemeId, theme_tokens};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn canvas_inner_radius_matches_canvas_frame_and_compact_rules() {
        let dark = theme_tokens(ThemeId::Obsidian);
        assert_eq!(canvas_inner_radius(&dark, false), 9.);
        assert_eq!(canvas_inner_radius(&dark, true), 0.);

        let glass = theme_tokens(ThemeId::GlassDark);
        assert_eq!(canvas_inner_radius(&glass, false), 0.);
        assert_eq!(canvas_inner_radius(&glass, true), 0.);
    }

    #[test]
    fn full_canvas_backdrop_rounds_all_four_inner_corners() {
        let clip = rect(224., 45., 900., 680.);
        let (visible, paint, corners) = clipped_surface(clip, clip, 12.).unwrap();
        assert_eq!(visible, clip);
        assert_eq!(paint, clip);
        assert_eq!(corners, Corners::all(px(12.)));
    }

    #[test]
    fn detail_hero_bleed_rounds_only_top_corners_while_clear_of_bottom() {
        let clip = rect(224., 45., 900., 680.);
        let hero = rect(176., -3., 996., 410.);
        let (visible, paint, corners) = clipped_surface(clip, hero, 12.).unwrap();
        assert_eq!(visible, rect(224., 45., 900., 362.));
        assert_eq!(paint, visible);
        assert_eq!(
            corners,
            Corners {
                top_left: px(12.),
                top_right: px(12.),
                bottom_right: px(0.),
                bottom_left: px(0.),
            }
        );
    }

    #[test]
    fn short_scrolled_hero_strip_preserves_full_top_corner_radius() {
        let clip = rect(224., 45., 900., 680.);
        // Only the last 8 px of the hero remain visible at the top of the canvas.
        let hero = rect(176., -357., 996., 410.);
        let (visible, paint, corners) = clipped_surface(clip, hero, 12.).unwrap();
        assert_eq!(visible, rect(224., 45., 900., 8.));
        assert_eq!(paint, rect(224., 45., 900., 24.));
        assert_eq!(corners.top_left, px(12.));
        assert_eq!(corners.top_right, px(12.));
        assert_eq!(corners.bottom_left, px(0.));
        assert_eq!(corners.bottom_right, px(0.));
    }

    #[test]
    fn short_window_detail_hero_rounds_bottom_corners_concentrically() {
        let clip = rect(224., 45., 900., 366.);
        let hero = rect(176., -3., 996., 410.);
        // Hero bottom is 407, 4 px above clip bottom 411 -> concentric bottom radius = 8 px.
        let (_, _, corners) = clipped_surface(clip, hero, 12.).unwrap();
        assert_eq!(corners.top_left, px(12.));
        assert_eq!(corners.top_right, px(12.));
        assert_eq!(corners.bottom_left, px(8.));
        assert_eq!(corners.bottom_right, px(8.));
    }

    #[test]
    fn baked_backdrop_scrim_is_scroll_invariant_and_matches_scrim_math() {
        let white_img = RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
            Frame::new(RgbaImage::from_pixel(
                64,
                64,
                image::Rgba([255, 255, 255, 255]),
            )),
            1,
        ));
        let clip = rect(224., 45., 900., 640.);
        let hero_top = rect(176., 45., 996., 640.);
        let hero_scrolled = rect(176., -213.7, 996., 640.);
        let dark = gpui::black();
        let canvas_bg = gpui::rgba(0x101114ff).into();
        let scrims = [
            Scrim::horizontal(dark.opacity(0.77), dark.opacity(0.04)),
            Scrim::bottom_up(dark.opacity(0.95), dark.opacity(0.04)),
            Scrim::top_down(dark.opacity(0.54), dark.opacity(0.)),
            Scrim::poster_fade(320., canvas_bg, Hsla { a: 0., ..canvas_bg }),
        ];

        let f1 = local_backdrop_fitted(cover_frame(clip, hero_top), hero_top, white_img.size(0));
        let f2 = local_backdrop_fitted(
            cover_frame(clip, hero_scrolled),
            hero_scrolled,
            white_img.size(0),
        );
        assert_eq!(f1, f2);
        assert_eq!(
            backdrop_cache_key(Some(white_img.id), dark, f1, hero_top.size, &scrims),
            backdrop_cache_key(Some(white_img.id), dark, f2, hero_scrolled.size, &scrims)
        );

        let baked = build_scrimmed_backdrop_photo(
            &white_img,
            Bounds::new(point(px(0.), px(0.)), size(px(64.), px(64.))),
            size(px(64.), px(64.)),
            &[
                Scrim::horizontal(dark.opacity(0.77), dark.opacity(0.04)),
                Scrim::bottom_up(dark.opacity(0.95), dark.opacity(0.04)),
                Scrim::top_down(dark.opacity(0.54), dark.opacity(0.)),
            ],
        )
        .unwrap();
        let raw = baked.as_bytes(0).unwrap();
        // Top-left corner: 255 * (1-0.77) * (1-0.04) * (1-0.54) ~= 26.
        assert!((raw[0] as i32 - 26).abs() <= 3, "top-left pixel={}", raw[0]);
        // Top-right corner: 255 * (1-0.04) * (1-0.04) * (1-0.54) ~= 108.
        let tr = raw[63 * 4];
        assert!((tr as i32 - 108).abs() <= 4, "top-right pixel={tr}");
        // Bottom-left corner: 255 * (1-0.77) * (1-0.95) * (1-0.0) ~= 3.
        let bl = raw[63 * 64 * 4];
        assert!(bl <= 6, "bottom-left pixel={bl}");
    }

    #[test]
    fn rail_scrim_darkens_bottom_while_keeping_top_bright_and_opaque() {
        let white_img = RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
            Frame::new(RgbaImage::from_pixel(
                100,
                150,
                image::Rgba([255, 255, 255, 255]),
            )),
            1,
        ));
        let baked = build_rail_scrimmed_image(&white_img, 190, 128, 0.5, 0.3).unwrap();
        assert_eq!(baked.size(0), size(DevicePixels(190), DevicePixels(128)));
        let raw = baked.as_bytes(0).unwrap();
        let top_px = &raw[0..4];
        let bot_px = &raw[(127 * 190) * 4..][..4];
        // Top row ~ 255 * 0.94 ~= 240, bottom row ~ 255 * 0.16 ~= 41, both fully opaque.
        assert!((top_px[0] as i32 - 240).abs() <= 2 && top_px[3] == 255);
        assert!((bot_px[0] as i32 - 41).abs() <= 2 && bot_px[3] == 255);
    }

    #[test]
    fn cover_frame_normalizes_bleed_gutters_to_clip_size() {
        let clip = rect(224., 45., 900., 640.);
        let details_bleed = rect(200., 0., 948., 700.);
        let discovery_exact = rect(224., 45., 900., 640.);
        let f1 = cover_frame(clip, details_bleed);
        let f2 = cover_frame(clip, discovery_exact);
        assert_eq!(f1.size, clip.size);
        assert_eq!(f2.size, clip.size);
        assert_eq!(f1.origin.x, clip.origin.x);
        assert_eq!(f1.origin.y, details_bleed.origin.y);
    }
}
