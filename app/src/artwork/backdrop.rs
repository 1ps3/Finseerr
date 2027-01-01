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
    Task, Window, canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px,
    size,
};
use hik_gpui::{layout::ShellLayout, tokens::HikTheme};
use image::{
    Frame, GenericImageView, ImageBuffer, RgbaImage,
    imageops::{FilterType, resize},
};
use smallvec::SmallVec;
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

const MAX_BACKDROP_CACHE_ENTRIES: usize = 16;
const MAX_RAIL_SCRIM_CACHE_ENTRIES: usize = 24;
const BACKDROP_KEY_BUCKET_PX: f32 = 16.0;
const BACKDROP_RESIZE_DEBOUNCE: Duration = Duration::from_millis(100);
const SOLID_FILL_SIZE: (u32, u32) = (64, 256);

struct CachedBackdrop {
    exact_key: u64,
    content_key: u64,
    image: Arc<RenderImage>,
}

struct PendingBackdropBake {
    exact_key: u64,
    generation: u64,
    /// Dropping this task cancels any queued resize debounce timer or stale
    /// completion handler when a newer quantized bucket supersedes it.
    _task: Task<()>,
}

#[derive(Default)]
struct BackdropScrimCache {
    entries: Vec<CachedBackdrop>,
    pending: HashMap<u64, PendingBackdropBake>,
    next_generation: u64,
}

impl gpui::Global for BackdropScrimCache {}

impl BackdropScrimCache {
    fn get_exact(&mut self, exact_key: u64, content_key: u64) -> Option<Arc<RenderImage>> {
        let pos = self.entries.iter().position(|e| e.exact_key == exact_key)?;
        let entry = self.entries.remove(pos);
        let image = entry.image.clone();
        self.entries.push(entry);
        // Any previously queued bake for a different size is now obsolete.
        self.pending.remove(&content_key);
        Some(image)
    }

    fn latest_for_content(&self, content_key: u64) -> Option<Arc<RenderImage>> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.content_key == content_key)
            .map(|e| e.image.clone())
    }

    fn should_schedule(&self, content_key: u64, exact_key: u64, has_fallback: bool) -> bool {
        match self.pending.get(&content_key) {
            None => true,
            // On a cold miss, let the already-in-flight job finish instead of
            // starving first paint during a continuous resize.
            Some(_) if !has_fallback => false,
            // On a warm resize, keep the existing timer when repaints occur at
            // the same target bucket, and replace/reset only when the bucket moves.
            Some(pending) => pending.exact_key != exact_key,
        }
    }

    fn alloc_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.next_generation
    }

    fn register_pending(
        &mut self,
        content_key: u64,
        exact_key: u64,
        generation: u64,
        task: Task<()>,
    ) {
        // Each queued bake holds its full-size source. Rapid navigation between
        // different titles must not retain an unbounded queue of decoded photos.
        if self.pending.len() >= MAX_BACKDROP_CACHE_ENTRIES
            && !self.pending.contains_key(&content_key)
            && let Some((&oldest, _)) = self.pending.iter().min_by_key(|(_, p)| p.generation)
        {
            self.pending.remove(&oldest);
        }
        self.pending.insert(
            content_key,
            PendingBackdropBake {
                exact_key,
                generation,
                _task: task,
            },
        );
    }

    fn finish_pending(&mut self, content_key: u64, generation: u64) -> bool {
        if self
            .pending
            .get(&content_key)
            .is_none_or(|p| p.generation != generation)
        {
            return false;
        }
        self.pending.remove(&content_key);
        true
    }

    fn insert(
        &mut self,
        exact_key: u64,
        content_key: u64,
        image: Arc<RenderImage>,
    ) -> Option<Arc<RenderImage>> {
        if let Some(pos) = self.entries.iter().position(|e| e.exact_key == exact_key) {
            let old = self.entries.remove(pos).image;
            self.entries.push(CachedBackdrop {
                exact_key,
                content_key,
                image,
            });
            return Some(old);
        }
        self.entries.push(CachedBackdrop {
            exact_key,
            content_key,
            image,
        });
        if self.entries.len() > MAX_BACKDROP_CACHE_ENTRIES {
            Some(self.entries.remove(0).image)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct RailScrimCache {
    entries: Vec<(u64, Arc<RenderImage>)>,
}

impl gpui::Global for RailScrimCache {}

impl RailScrimCache {
    fn get(&mut self, key: u64) -> Option<Arc<RenderImage>> {
        let pos = self.entries.iter().position(|(k, _)| *k == key)?;
        let entry = self.entries.remove(pos);
        let image = entry.1.clone();
        self.entries.push(entry);
        Some(image)
    }

    fn insert(&mut self, key: u64, image: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            let old = self.entries.remove(pos).1;
            self.entries.push((key, image));
            return Some(old);
        }
        self.entries.push((key, image));
        if self.entries.len() > MAX_RAIL_SCRIM_CACHE_ENTRIES {
            Some(self.entries.remove(0).1)
        } else {
            None
        }
    }
}

fn cached_rail_scrim_image(
    key: u64,
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce() -> Option<Arc<RenderImage>>,
) -> Option<Arc<RenderImage>> {
    if let Some(image) = cx.default_global::<RailScrimCache>().get(key) {
        return Some(image);
    }
    let image = build()?;
    let evicted = cx
        .default_global::<RailScrimCache>()
        .insert(key, image.clone());
    if let Some(old) = evicted {
        cx.drop_image(old, Some(window));
    }
    Some(image)
}

fn cached_solid_backdrop_image(
    exact_key: u64,
    content_key: u64,
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce() -> Option<Arc<RenderImage>>,
) -> Option<Arc<RenderImage>> {
    if let Some(image) = cx
        .default_global::<BackdropScrimCache>()
        .get_exact(exact_key, content_key)
    {
        return Some(image);
    }
    let image = build()?;
    let evicted =
        cx.default_global::<BackdropScrimCache>()
            .insert(exact_key, content_key, image.clone());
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

    fn hash_hsla<H: Hasher>(c: Hsla, h: &mut H) {
        let r: Rgba = c.into();
        (r.r.to_bits(), r.g.to_bits(), r.b.to_bits(), r.a.to_bits()).hash(h);
    }

    fn hash_identity<H: Hasher>(self, h: &mut H) {
        match self {
            Self::Horizontal { from, to } => {
                0u8.hash(h);
                Self::hash_hsla(from, h);
                Self::hash_hsla(to, h);
            }
            Self::BottomUp { from, to } => {
                1u8.hash(h);
                Self::hash_hsla(from, h);
                Self::hash_hsla(to, h);
            }
            Self::TopDown { from, to } => {
                2u8.hash(h);
                Self::hash_hsla(from, h);
                Self::hash_hsla(to, h);
            }
            Self::PosterFade { from, to, .. } => {
                3u8.hash(h);
                Self::hash_hsla(from, h);
                Self::hash_hsla(to, h);
            }
        }
    }

    fn hash_into<H: Hasher>(self, h: &mut H) {
        self.hash_identity(h);
        if let Self::PosterFade { offset, .. } = self {
            offset.round().to_bits().hash(h);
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
    cached_rail_scrim_image(key, window, cx, || {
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

fn quantize_backdrop_px(v: Pixels) -> i32 {
    let n = f32::from(v);
    if !n.is_finite() {
        return 0;
    }
    ((n / BACKDROP_KEY_BUCKET_PX).round() as i32) * BACKDROP_KEY_BUCKET_PX as i32
}

/// Viewport-clamped physical pixel target for baking a backdrop photo.
/// Downscales oversized sources before running per-pixel scrim + Bayer dithering,
/// snaps to bucket boundaries to avoid per-pixel cache misses, and never upscales
/// past the source image's native dimensions.
fn target_backdrop_size(
    source_size: Size<DevicePixels>,
    local_fitted: Bounds<Pixels>,
    scale_factor: f32,
) -> Option<(u32, u32)> {
    let sw = u32::try_from(source_size.width.0).ok()?;
    let sh = u32::try_from(source_size.height.0).ok()?;
    if sw == 0 || sh == 0 {
        return None;
    }
    let scale = if scale_factor.is_finite() && scale_factor > 0. {
        scale_factor
    } else {
        1.
    };
    let bucket = BACKDROP_KEY_BUCKET_PX;
    let quantize_dim = |logical: Pixels, max_dim: u32| -> u32 {
        let logical_f = f32::from(logical);
        if !logical_f.is_finite() {
            return max_dim;
        }
        let physical = (logical_f.max(1.) * scale).ceil();
        if physical >= max_dim as f32 {
            return max_dim;
        }
        let rounded = ((physical / bucket).round().max(1.) as u32).saturating_mul(bucket as u32);
        rounded.clamp(1, max_dim)
    };
    Some((
        quantize_dim(local_fitted.size.width, sw),
        quantize_dim(local_fitted.size.height, sh),
    ))
}

fn backdrop_content_key(
    image_id: Option<gpui::ImageId>,
    fill_color: Hsla,
    scrims: &[Scrim],
) -> u64 {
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
    scrims.len().hash(&mut hasher);
    for &s in scrims {
        s.hash_identity(&mut hasher);
    }
    hasher.finish()
}

fn backdrop_cache_key(
    image_id: Option<gpui::ImageId>,
    fill_color: Hsla,
    local_fitted: Bounds<Pixels>,
    source_size: Size<Pixels>,
    target_size: (u32, u32),
    scrims: &[Scrim],
) -> u64 {
    let q = quantize_backdrop_px;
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
        target_size.0,
        target_size.1,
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
    target_size: (u32, u32),
    scrims: &[Scrim],
) -> Option<Arc<RenderImage>> {
    let img_size = source.size(0);
    let sw = u32::try_from(img_size.width.0).ok()?;
    let sh = u32::try_from(img_size.height.0).ok()?;
    if sw == 0 || sh == 0 {
        return None;
    }
    let bytes = source.as_bytes(0)?;
    let tw = target_size.0.clamp(1, sw);
    let th = target_size.1.clamp(1, sh);
    let mut pixels = if tw == sw && th == sh {
        RgbaImage::from_raw(sw, sh, bytes.to_vec())?
    } else {
        let input = ImageBuffer::<image::Rgba<u8>, _>::from_raw(sw, sh, bytes)?;
        if bytes.as_chunks::<4>().0.iter().any(|px| px[3] != 255) {
            let mut premul = RgbaImage::from_raw(sw, sh, bytes.to_vec())?;
            for p in premul.pixels_mut() {
                let a = p[3] as u16;
                for v in &mut p.0[..3] {
                    *v = ((*v as u16 * a + 127) / 255) as u8;
                }
            }
            let mut resized = resize(&premul, tw, th, FilterType::Triangle);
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
            resize(&input, tw, th, FilterType::Triangle)
        }
    };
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
    let (w, h) = SOLID_FILL_SIZE;
    let c: Rgba = fill_color.into();
    let base = image::Rgba([
        (c.b * 255.).round().clamp(0., 255.) as u8,
        (c.g * 255.).round().clamp(0., 255.) as u8,
        (c.r * 255.).round().clamp(0., 255.) as u8,
        (c.a * 255.).round().clamp(0., 255.) as u8,
    ]);
    let mut pixels = RgbaImage::from_pixel(w, h, base);
    let bw = f32::from(source_size.width).max(1.);
    let bh = f32::from(source_size.height).max(1.);
    bake_scrims_onto(&mut pixels, 0., 0., bw, bh, bw, bh, scrims);
    Some(Arc::new(RenderImage::new(
        SmallVec::<[Frame; 1]>::from_elem(Frame::new(pixels), 1),
    )))
}

/// Immediate GPU-quad scrim fallback for the single first-paint frame while a
/// brand-new backdrop's background bake is in flight, preventing both bright
/// un-scrimmed flashes and blank frames without touching the UI thread CPU.
fn paint_fallback_scrims(
    window: &mut Window,
    source: Bounds<Pixels>,
    paint: Bounds<Pixels>,
    corners: Corners<Pixels>,
    scrims: &[Scrim],
) {
    let bw = f32::from(source.size.width).max(1.);
    let bh = f32::from(source.size.height).max(1.);
    let left_rel = f32::from(paint.left() - source.left());
    let right_rel = f32::from(paint.right() - source.left());
    let top_rel = f32::from(paint.top() - source.top());
    let bottom_rel = f32::from(paint.bottom() - source.top());
    let paint_h = f32::from(paint.size.height);

    for &scrim in scrims {
        match scrim {
            Scrim::Horizontal { .. } => {
                let c0: Hsla = scrim.sample_rgba(left_rel, 0., bw, bh).into();
                let c1: Hsla = scrim.sample_rgba(right_rel, 0., bw, bh).into();
                let bg = linear_gradient(90., linear_color_stop(c0, 0.), linear_color_stop(c1, 1.));
                window.paint_quad(fill(paint, bg).corner_radii(corners));
            }
            Scrim::BottomUp { .. } | Scrim::TopDown { .. } => {
                let c0: Hsla = scrim.sample_rgba(0., top_rel, bw, bh).into();
                let c1: Hsla = scrim.sample_rgba(0., bottom_rel, bw, bh).into();
                let bg =
                    linear_gradient(180., linear_color_stop(c0, 0.), linear_color_stop(c1, 1.));
                window.paint_quad(fill(paint, bg).corner_radii(corners));
            }
            Scrim::PosterFade { offset, from, to } => {
                if paint_h <= 0. || bh <= offset {
                    let color = if bottom_rel <= offset { to } else { from };
                    window.paint_quad(fill(paint, color).corner_radii(corners));
                    continue;
                }
                let start_y = offset.max(top_rel);
                let end_y = bh.min(bottom_rel);
                if end_y <= start_y {
                    let c: Hsla = scrim.sample_rgba(0., bottom_rel, bw, bh).into();
                    window.paint_quad(fill(paint, c).corner_radii(corners));
                    continue;
                }
                let p0 = ((start_y - top_rel) / paint_h).clamp(0., 1.);
                let p1 = ((end_y - top_rel) / paint_h).clamp(0., 1.);
                if (p1 - p0) < 1e-4 {
                    let c: Hsla = scrim.sample_rgba(0., bottom_rel, bw, bh).into();
                    window.paint_quad(fill(paint, c).corner_radii(corners));
                } else {
                    let c0: Hsla = scrim.sample_rgba(0., start_y, bw, bh).into();
                    let c1: Hsla = scrim.sample_rgba(0., end_y, bw, bh).into();
                    let bg =
                        linear_gradient(180., linear_color_stop(c0, p0), linear_color_stop(c1, p1));
                    window.paint_quad(fill(paint, bg).corner_radii(corners));
                }
            }
        }
    }
}

fn resolve_baked_backdrop_photo(
    window: &mut Window,
    cx: &mut App,
    art: &Arc<RenderImage>,
    fill_color: Hsla,
    local_fitted: Bounds<Pixels>,
    source_size: Size<Pixels>,
    scrims: &Arc<[Scrim]>,
) -> Option<Arc<RenderImage>> {
    let target_size = target_backdrop_size(art.size(0), local_fitted, window.scale_factor())?;
    let content_key = backdrop_content_key(Some(art.id), fill_color, scrims);
    let exact_key = backdrop_cache_key(
        Some(art.id),
        fill_color,
        local_fitted,
        source_size,
        target_size,
        scrims,
    );
    let (fallback, schedule_gen) = {
        let cache = cx.default_global::<BackdropScrimCache>();
        if let Some(exact) = cache.get_exact(exact_key, content_key) {
            return Some(exact);
        }
        let fallback = cache.latest_for_content(content_key);
        let schedule_gen = cache
            .should_schedule(content_key, exact_key, fallback.is_some())
            .then(|| cache.alloc_generation());
        (fallback, schedule_gen)
    };

    if let Some(generation) = schedule_gen {
        let debounce = fallback.is_some().then_some(BACKDROP_RESIZE_DEBOUNCE);
        let source = art.clone();
        let scrims = Arc::clone(scrims);
        let bg = cx.background_executor().clone();
        let app = cx.to_async();
        let task = window.spawn(cx, async move |cx| {
            if let Some(delay) = debounce {
                bg.timer(delay).await;
            }
            let baked = bg
                .spawn(async move {
                    build_scrimmed_backdrop_photo(
                        &source,
                        local_fitted,
                        source_size,
                        target_size,
                        &scrims,
                    )
                })
                .await;
            let updated = cx.update(|window, cx| {
                let produced = baked.is_some();
                let evicted = {
                    let cache = cx.default_global::<BackdropScrimCache>();
                    if !cache.finish_pending(content_key, generation) {
                        return;
                    }
                    baked.and_then(|image| cache.insert(exact_key, content_key, image))
                };
                if let Some(old) = evicted {
                    cx.drop_image(old, Some(window));
                }
                if produced {
                    window.refresh();
                }
            });
            if updated.is_err() {
                app.update(|cx| {
                    cx.default_global::<BackdropScrimCache>()
                        .finish_pending(content_key, generation);
                });
            }
        });
        cx.default_global::<BackdropScrimCache>().register_pending(
            content_key,
            exact_key,
            generation,
            task,
        );
    }

    fallback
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
    scrims: &Arc<[Scrim]>,
) {
    if let Some(art) = photo {
        let local_fitted = local_backdrop_fitted(frame, source, art.size(0));
        let fitted = enclose(
            Bounds::new(source.origin + local_fitted.origin, local_fitted.size),
            paint,
        );
        if scrims.is_empty() {
            let _ = window.paint_image(paint, fitted, corners, art.clone(), 0, false);
        } else if let Some(baked) = resolve_baked_backdrop_photo(
            window,
            cx,
            art,
            fill_color,
            local_fitted,
            source.size,
            scrims,
        ) {
            let _ = window.paint_image(paint, fitted, corners, baked, 0, false);
        } else {
            let _ = window.paint_image(paint, fitted, corners, art.clone(), 0, false);
            paint_fallback_scrims(window, source, paint, corners, scrims);
        }
    } else if scrims.is_empty() {
        window.paint_quad(fill(paint, fill_color).corner_radii(corners));
    } else {
        let local_bounds = Bounds::new(point(px(0.), px(0.)), source.size);
        let content_key = backdrop_content_key(None, fill_color, scrims);
        let exact_key = backdrop_cache_key(
            None,
            fill_color,
            local_bounds,
            source.size,
            SOLID_FILL_SIZE,
            scrims,
        );
        if let Some(baked) = cached_solid_backdrop_image(exact_key, content_key, window, cx, || {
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
        let target = target_backdrop_size(white_img.size(0), f1, 1.0).unwrap();
        assert_eq!(
            backdrop_cache_key(Some(white_img.id), dark, f1, hero_top.size, target, &scrims,),
            backdrop_cache_key(
                Some(white_img.id),
                dark,
                f2,
                hero_scrolled.size,
                target,
                &scrims,
            )
        );

        let baked = build_scrimmed_backdrop_photo(
            &white_img,
            Bounds::new(point(px(0.), px(0.)), size(px(64.), px(64.))),
            size(px(64.), px(64.)),
            (64, 64),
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
    fn target_backdrop_size_downscales_oversized_sources_and_never_upscales() {
        let uhd = size(DevicePixels(3840), DevicePixels(2160));
        let hd = size(DevicePixels(1280), DevicePixels(720));
        let viewport = rect(0., 0., 900., 506.);

        // Oversized 4K source at 1x downscales to quantized viewport pixel size.
        assert_eq!(target_backdrop_size(uhd, viewport, 1.0), Some((896, 512)));
        // Same viewport at 2x HiDPI targets 1808x1008 for 4K, but clamps to native 1280x720 for w1280.
        assert_eq!(target_backdrop_size(uhd, viewport, 2.0), Some((1808, 1008)));
        assert_eq!(target_backdrop_size(hd, viewport, 2.0), Some((1280, 720)));
        // Small sources never upscale past native dimensions.
        let tiny = size(DevicePixels(64), DevicePixels(36));
        assert_eq!(target_backdrop_size(tiny, viewport, 1.0), Some((64, 36)));
        assert_eq!(
            target_backdrop_size(size(DevicePixels(0), DevicePixels(100)), viewport, 1.0),
            None
        );
    }

    #[test]
    fn build_scrimmed_backdrop_photo_downscales_before_baking_and_preserves_scrim_values() {
        let large = RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
            Frame::new(RgbaImage::from_pixel(
                640,
                360,
                image::Rgba([255, 255, 255, 255]),
            )),
            1,
        ));
        let dark = gpui::black();
        let scrims = [
            Scrim::horizontal(dark.opacity(0.77), dark.opacity(0.04)),
            Scrim::bottom_up(dark.opacity(0.95), dark.opacity(0.04)),
            Scrim::top_down(dark.opacity(0.54), dark.opacity(0.)),
        ];
        let baked = build_scrimmed_backdrop_photo(
            &large,
            rect(0., 0., 160., 96.),
            size(px(160.), px(96.)),
            (160, 96),
            &scrims,
        )
        .unwrap();
        assert_eq!(baked.size(0), size(DevicePixels(160), DevicePixels(96)));
        let raw = baked.as_bytes(0).unwrap();
        // Top-left ~ 26, top-right ~ 108, bottom-left <= 6 — identical to full-res math.
        assert!((raw[0] as i32 - 26).abs() <= 3, "top-left={}", raw[0]);
        let tr = raw[159 * 4];
        assert!((tr as i32 - 108).abs() <= 4, "top-right={tr}");
        let bl = raw[(95 * 160) * 4];
        assert!(bl <= 6, "bottom-left={bl}");

        // Semi-transparent source downscaling must preserve straight-alpha BGRA
        // cleanly without dark premultiplication fringes.
        let translucent = RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
            Frame::new(RgbaImage::from_pixel(
                128,
                64,
                image::Rgba([200, 100, 50, 128]),
            )),
            1,
        ));
        let downscaled = build_scrimmed_backdrop_photo(
            &translucent,
            rect(0., 0., 64., 32.),
            size(px(64.), px(32.)),
            (64, 32),
            &[],
        )
        .unwrap();
        assert_eq!(downscaled.size(0), size(DevicePixels(64), DevicePixels(32)));
        let px0 = &downscaled.as_bytes(0).unwrap()[0..4];
        assert!((px0[0] as i32 - 200).abs() <= 2, "b={}", px0[0]);
        assert!((px0[1] as i32 - 100).abs() <= 2, "g={}", px0[1]);
        assert!((px0[2] as i32 - 50).abs() <= 2, "r={}", px0[2]);
        assert!((px0[3] as i32 - 128).abs() <= 2, "a={}", px0[3]);
    }

    #[test]
    fn backdrop_cache_keys_bucket_small_resizes_and_share_content_key_across_sizes() {
        let img = RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
            Frame::new(RgbaImage::from_pixel(
                1280,
                720,
                image::Rgba([200, 200, 200, 255]),
            )),
            1,
        ));
        let dark = gpui::black();
        let scrims = [
            Scrim::horizontal(dark.opacity(0.77), dark.opacity(0.04)),
            Scrim::bottom_up(dark.opacity(0.95), dark.opacity(0.04)),
            Scrim::top_down(dark.opacity(0.54), dark.opacity(0.)),
        ];
        let f_a = rect(-4., 0., 900., 510.);
        let f_b = rect(-2., 0., 903., 512.);
        let t_a = target_backdrop_size(img.size(0), f_a, 1.0).unwrap();
        let t_b = target_backdrop_size(img.size(0), f_b, 1.0).unwrap();
        assert_eq!(t_a, t_b);
        assert_eq!(
            backdrop_cache_key(
                Some(img.id),
                dark,
                f_a,
                size(px(900.), px(510.)),
                t_a,
                &scrims
            ),
            backdrop_cache_key(
                Some(img.id),
                dark,
                f_b,
                size(px(903.), px(512.)),
                t_b,
                &scrims
            ),
        );

        // Moving across buckets (or changing HiDPI scale) changes exact key,
        // while keeping the same content key for stale-size fallback during resize.
        let f_large = rect(0., 0., 1200., 680.);
        let t_large = target_backdrop_size(img.size(0), f_large, 1.0).unwrap();
        assert_ne!(
            backdrop_cache_key(
                Some(img.id),
                dark,
                f_a,
                size(px(900.), px(510.)),
                t_a,
                &scrims
            ),
            backdrop_cache_key(
                Some(img.id),
                dark,
                f_large,
                size(px(1200.), px(680.)),
                t_large,
                &scrims,
            ),
        );
        let t_hidpi = target_backdrop_size(img.size(0), f_a, 2.0).unwrap();
        assert_ne!(t_a, t_hidpi);
        assert_ne!(
            backdrop_cache_key(
                Some(img.id),
                dark,
                f_a,
                size(px(900.), px(510.)),
                t_a,
                &scrims
            ),
            backdrop_cache_key(
                Some(img.id),
                dark,
                f_a,
                size(px(900.), px(510.)),
                t_hidpi,
                &scrims,
            ),
        );

        // Different scrim sets (e.g. Discovery vs Details PosterFade) must never
        // share a content key.
        let details_scrims = [
            scrims[0],
            scrims[1],
            scrims[2],
            Scrim::poster_fade(320., dark, dark.opacity(0.)),
        ];
        assert_ne!(
            backdrop_content_key(Some(img.id), dark, &scrims),
            backdrop_content_key(Some(img.id), dark, &details_scrims),
        );
    }

    #[test]
    fn backdrop_and_rail_caches_evict_lru_and_stay_isolated() {
        let make_img = || {
            Arc::new(RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
                Frame::new(RgbaImage::new(4, 4)),
                1,
            )))
        };

        let mut backdrop_cache = BackdropScrimCache::default();
        let mut inserted_ids = Vec::new();
        for i in 0..MAX_BACKDROP_CACHE_ENTRIES as u64 {
            let img = make_img();
            inserted_ids.push(img.id);
            assert!(backdrop_cache.insert(i, i, img).is_none());
        }
        // Touch entry 0 so entry 1 becomes least-recently-used.
        assert_eq!(backdrop_cache.get_exact(0, 0).unwrap().id, inserted_ids[0]);
        let evicted = backdrop_cache
            .insert(999, 999, make_img())
            .expect("exceeding backdrop cache capacity must evict LRU");
        assert_eq!(evicted.id, inserted_ids[1]);
        assert!(backdrop_cache.get_exact(1, 1).is_none());
        assert!(backdrop_cache.get_exact(0, 0).is_some());

        let mut rail_cache = RailScrimCache::default();
        let mut rail_ids = Vec::new();
        for i in 0..MAX_RAIL_SCRIM_CACHE_ENTRIES as u64 {
            let img = make_img();
            rail_ids.push(img.id);
            assert!(rail_cache.insert(i, img).is_none());
        }
        assert_eq!(rail_cache.get(0).unwrap().id, rail_ids[0]);
        let evicted_rail = rail_cache
            .insert(999, make_img())
            .expect("exceeding rail cache capacity must evict LRU");
        assert_eq!(evicted_rail.id, rail_ids[1]);
        // Backdrop cache remains completely untouched by rail evictions.
        assert_eq!(backdrop_cache.entries.len(), MAX_BACKDROP_CACHE_ENTRIES);
    }

    #[test]
    fn pending_backdrop_bakes_are_bounded_and_reject_stale_completions() {
        let mut cache = BackdropScrimCache::default();
        for key in 0..MAX_BACKDROP_CACHE_ENTRIES as u64 {
            let generation = cache.alloc_generation();
            cache.register_pending(key, key, generation, Task::ready(()));
        }
        // Replacing a pending resize must not cancel an unrelated title.
        let resized = cache.alloc_generation();
        cache.register_pending(0, 100, resized, Task::ready(()));
        assert_eq!(cache.pending.len(), MAX_BACKDROP_CACHE_ENTRIES);
        assert!(!cache.finish_pending(0, 1));

        let next = cache.alloc_generation();
        cache.register_pending(99, 99, next, Task::ready(()));
        assert_eq!(cache.pending.len(), MAX_BACKDROP_CACHE_ENTRIES);
        assert!(!cache.pending.contains_key(&1));
        assert!(!cache.finish_pending(1, 2));
        assert!(cache.finish_pending(0, resized));
        assert!(cache.finish_pending(99, next));
    }

    #[gpui::test]
    fn backdrop_bakes_off_thread_and_debounces_resize_without_ui_stall(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Stage {
            image: Option<Arc<RenderImage>>,
            width: f32,
            height: f32,
        }
        impl Render for Stage {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let dark = gpui::black();
                let mut root = div()
                    .relative()
                    .w(px(self.width))
                    .h(px(self.height))
                    .overflow_hidden();
                if let Some(image) = self.image.clone() {
                    root = root.child(
                        Backdrop::new(dark, 10.)
                            .image(Some(image))
                            .scrim(Scrim::horizontal(dark.opacity(0.77), dark.opacity(0.04)))
                            .scrim(Scrim::bottom_up(dark.opacity(0.95), dark.opacity(0.04)))
                            .scrim(Scrim::top_down(dark.opacity(0.54), dark.opacity(0.)))
                            .render(),
                    );
                }
                root
            }
        }

        let source = Arc::new(RenderImage::new(SmallVec::<[Frame; 1]>::from_elem(
            Frame::new(RgbaImage::from_pixel(
                1280,
                720,
                image::Rgba([255, 255, 255, 255]),
            )),
            1,
        )));
        let (view, vcx) = cx.add_window_view(|_, _| Stage {
            image: None,
            width: 320.,
            height: 180.,
        });
        view.update(vcx, |stage, cx| {
            stage.image = Some(source.clone());
            cx.notify();
        });

        // First draw (cold miss): must NOT bake synchronously on the UI thread;
        // paints raw image + GPU fallback scrims and queues 1 immediate background bake.
        vcx.update(|w, app| w.draw(app).clear(app));
        let (entries_before, pending_before) = vcx.read(|app| {
            let cache = app.global::<BackdropScrimCache>();
            (cache.entries.len(), cache.pending.len())
        });
        assert_eq!(entries_before, 0, "cold miss must not block UI thread");
        assert_eq!(pending_before, 1, "cold miss must schedule background bake");

        // Let the immediate background bake finish: baked texture is downscaled
        // from 1280x720 to the quantized physical viewport dimensions (TestWindow uses 2x scale).
        vcx.run_until_parked();
        let first_baked = vcx.read(|app| {
            let cache = app.global::<BackdropScrimCache>();
            assert_eq!(cache.entries.len(), 1);
            assert!(cache.pending.is_empty());
            cache.entries[0].image.clone()
        });
        assert!(
            first_baked.size(0).width.0 < 1280 && first_baked.size(0).height.0 < 720,
            "baked backdrop should be downscaled to viewport: {:?}",
            first_baked.size(0)
        );

        // Simulate rapid window resize across multiple buckets: must keep the
        // warm cached backdrop painted and debounce without baking intermediate sizes.
        for (w, h) in [(368., 208.), (416., 240.), (480., 272.)] {
            view.update(vcx, |stage, cx| {
                stage.width = w;
                stage.height = h;
                cx.notify();
            });
            vcx.update(|win, app| win.draw(app).clear(app));
        }
        vcx.run_until_parked();
        let (entries_during_drag, pending_during_drag) = vcx.read(|app| {
            let cache = app.global::<BackdropScrimCache>();
            (cache.entries.len(), cache.pending.len())
        });
        assert_eq!(
            entries_during_drag, 1,
            "intermediate resize frames must not bake before debounce settles"
        );
        assert_eq!(pending_during_drag, 1);

        // After debounce settles, exactly one background bake runs for the final size.
        vcx.background_executor
            .advance_clock(BACKDROP_RESIZE_DEBOUNCE);
        vcx.run_until_parked();
        let settled_size = vcx.read(|app| {
            let cache = app.global::<BackdropScrimCache>();
            assert_eq!(cache.entries.len(), 2);
            assert!(cache.pending.is_empty());
            cache.entries[1].image.size(0)
        });
        assert!(
            settled_size.width.0 > first_baked.size(0).width.0,
            "settled resize bake ({settled_size:?}) should be larger than initial ({:?})",
            first_baked.size(0)
        );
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
