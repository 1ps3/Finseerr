//! Cheap, letterbox-aware edge colour sampling for the player's ambient glow.
//! Samples packed BGRA frames from libmpv before `RenderImage` conversion,
//! throttles pixel reads, and eases edge colours smoothly in sRGB space.
use gpui::{Hsla, Rgba, black};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

/// Minimum time between pixel scans. Between scans, colours keep easing toward
/// the latest sampled target without touching the frame buffer.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(100);

/// Exponential smoothing time constant in seconds (~63% at 0.55s, ~90% at 1.25s).
const ADAPTATION_TAU: f32 = 0.55;

/// Cap elapsed time per smoothing step so resuming after a long pause still
/// eases in smoothly rather than snapping on the first frame.
const MAX_STEP_SECS: f32 = 0.25;

/// Initial smoothing step on the first valid frame so the glow immediately
/// starts fading up from black without waiting for a second frame.
const INITIAL_STEP_SECS: f32 = 0.12;

/// Maximum per-channel (0..=255) value treated as encoded matte black. Covers
/// limited-range YUV black (16) plus minor H.264/HEVC compression ringing.
const BAR_PIXEL_MAX: u8 = 22;

/// Maximum fraction (1/4 = 25%) of each dimension scanned for encoded letterbox
/// or pillarbox bars, leaving at least half the frame as active picture.
const MAX_BAR_DIVISOR: usize = 4;

/// Number of evenly spaced pixels probed on each candidate bar row/column.
const BAR_PROBES: usize = 16;

/// Coarse probe steps across the maximum bar depth before binary refinement.
const BAR_COARSE_STEPS: usize = 16;

// Keep the original budget of 384 pixels, distributed across 32 zones.
// Horizontal edges run left to right and vertical edges run top to bottom.
pub(super) const ZONES: usize = 8;
pub(super) type Edges = [[Hsla; ZONES]; 4];
type Samples = [[[f32; 3]; ZONES]; 4];
const SAMPLES_ALONG: usize = 3;
const SAMPLES_ACROSS: usize = 4;

/// Soft ambient colour ceilings so bright or neon edges yield a calm cinema wash.
const MAX_LIGHTNESS: f32 = 0.46;
const MAX_SATURATION: f32 = 0.48;

pub(super) struct Ambient {
    current: Samples,
    target: Samples,
    edges: Edges,
    last_sample: Option<Instant>,
    last_step: Option<Instant>,
}

impl Default for Ambient {
    fn default() -> Self {
        Self {
            current: [[[0.; 3]; ZONES]; 4],
            target: [[[0.; 3]; ZONES]; 4],
            edges: [[black(); ZONES]; 4],
            last_sample: None,
            last_step: None,
        }
    }
}

impl Ambient {
    /// Sample edge colours from a packed BGRA frame (`[B, G, R, A]`, row-major,
    /// stride `width * 4`) and advance temporal adaptation.
    pub(super) fn update(&mut self, width: u32, height: u32, pixels: &[u8]) {
        self.update_at(width, height, pixels, Instant::now());
    }

    /// Current smoothed opaque edge colours in `[top, right, bottom, left]` order.
    pub(super) fn edges(&self) -> Edges {
        self.edges
    }

    fn update_at(&mut self, width: u32, height: u32, pixels: &[u8], now: Instant) {
        let w = width as usize;
        let h = height as usize;
        let Some(expected) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
            return;
        };
        if w == 0 || h == 0 || pixels.len() < expected {
            return;
        }

        let should_sample = self
            .last_sample
            .is_none_or(|prev| now.saturating_duration_since(prev) >= SAMPLE_INTERVAL);
        if should_sample {
            self.target = sample_edges(w, h, pixels);
            self.last_sample = Some(now);
        }

        let dt = match self.last_step {
            None => INITIAL_STEP_SECS,
            Some(prev) => now
                .saturating_duration_since(prev)
                .as_secs_f32()
                .min(MAX_STEP_SECS),
        };
        self.last_step = Some(now);
        if dt <= 0. {
            return;
        }

        let alpha = 1. - (-dt / ADAPTATION_TAU).exp();
        for i in 0..4 {
            for zone in 0..ZONES {
                let mut peak = 0.0_f32;
                for c in 0..3 {
                    let next = self.current[i][zone][c]
                        + (self.target[i][zone][c] - self.current[i][zone][c]) * alpha;
                    let next = if self.target[i][zone][c] == 0. && next < 0.001 {
                        0.
                    } else {
                        next.clamp(0., 1.)
                    };
                    self.current[i][zone][c] = next;
                    peak = peak.max(next);
                }
                self.edges[i][zone] = if peak < 0.001 {
                    black()
                } else {
                    let [r, g, b] = self.current[i][zone];
                    let mut color = Hsla::from(Rgba { r, g, b, a: 1. });
                    color.a = 1.;
                    color
                };
            }
        }
    }
}

fn sample_edges(width: usize, height: usize, pixels: &[u8]) -> Samples {
    let (x0, y0, x1, y1) = active_bounds(width, height, pixels);
    let active_w = x1 - x0;
    let active_h = y1 - y0;

    let band_y = (active_h / 10).max(1);
    let band_x = (active_w / 10).max(1);
    let zone = |origin: usize, length: usize, i: usize| {
        let start = origin + i * length / ZONES;
        start..(origin + (i + 1) * length / ZONES).max(start + 1)
    };
    std::array::from_fn(|side| {
        std::array::from_fn(|i| {
            let xs = zone(x0, active_w, i);
            let ys = zone(y0, active_h, i);
            let (xs, ys) = match side {
                0 => (xs, y0..y0 + band_y),
                1 => (x1 - band_x..x1, ys),
                2 => (xs, y1 - band_y..y1),
                _ => (x0..x0 + band_x, ys),
            };
            let grid = if side % 2 == 0 {
                (SAMPLES_ALONG, SAMPLES_ACROSS)
            } else {
                (SAMPLES_ACROSS, SAMPLES_ALONG)
            };
            soften_rgb(sample_region(pixels, width, xs, ys, grid))
        })
    })
}

fn active_bounds(width: usize, height: usize, pixels: &[u8]) -> (usize, usize, usize, usize) {
    let max_y = height / MAX_BAR_DIVISOR;
    let max_x = width / MAX_BAR_DIVISOR;

    // Probe horizontal bars across the central half of the frame so simultaneous
    // pillarbox bars do not distort top/bottom matte detection.
    let probe_x0 = width / 4;
    let probe_x1 = (width - probe_x0).max(probe_x0 + 1);
    let raw_top = scan_bar(max_y, |d| is_bar_row(pixels, width, d, probe_x0..probe_x1));
    let raw_bottom = scan_bar(max_y, |d| {
        is_bar_row(pixels, width, height - 1 - d, probe_x0..probe_x1)
    });
    let (mut top, mut bottom) = pair_bars(raw_top, raw_bottom, max_y);

    // Step 1-2px past detected matte seams to avoid chroma-subsampling ringing.
    if top > 0 && bottom > 0 {
        let active_h = height - top - bottom;
        let seam = (active_h / 64).min(2);
        top += seam;
        bottom += seam;
    }

    let y0 = top;
    let y1 = height - bottom;

    // Probe vertical bars only within the detected active vertical span.
    let raw_left = scan_bar(max_x, |d| is_bar_col(pixels, width, d, y0..y1));
    let raw_right = scan_bar(max_x, |d| is_bar_col(pixels, width, width - 1 - d, y0..y1));
    let (mut left, mut right) = pair_bars(raw_left, raw_right, max_x);

    if left > 0 && right > 0 {
        let active_w = width - left - right;
        let seam = (active_w / 64).min(2);
        left += seam;
        right += seam;
    }

    (left, y0, width - right, y1)
}

/// Require matching bars on opposite edges so a single dark edge (such as a
/// night sky or dark foreground) is preserved instead of cropped away.
fn pair_bars(a: usize, b: usize, max_bar: usize) -> (usize, usize) {
    let common = a.min(b);
    if common == 0 {
        return (0, 0);
    }
    let slack = (common / 8).min(8);
    (
        a.min(common + slack).min(max_bar),
        b.min(common + slack).min(max_bar),
    )
}

/// Scan inward from an edge (`0` is the outermost line) and return how many
/// consecutive matte-black bar lines precede active content, up to `max_depth`.
fn scan_bar(max_depth: usize, is_bar: impl Fn(usize) -> bool) -> usize {
    if max_depth == 0 || !is_bar(0) {
        return 0;
    }
    let step = (max_depth / BAR_COARSE_STEPS).max(1);
    let mut lo = 0usize;
    let mut hi = None;

    let mut pos = step;
    while pos < max_depth {
        if is_bar(pos) {
            lo = pos;
            pos += step;
        } else {
            hi = Some(pos);
            break;
        }
    }

    let mut hi = match hi {
        Some(h) => h,
        None => {
            let last = max_depth - 1;
            if last == lo || is_bar(last) {
                return max_depth;
            }
            last
        }
    };

    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if is_bar(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

fn is_bar_row(pixels: &[u8], width: usize, y: usize, xs: Range<usize>) -> bool {
    let span = xs.end - xs.start;
    let count = span.min(BAR_PROBES);
    let row = y * width;
    let mut bright = 0usize;
    for i in 0..count {
        let x = xs.start + sample_offset(i, count, span);
        if !is_bar_pixel(pixels, (row + x) * 4) {
            bright += 1;
        }
    }
    bright * 12 <= count
}

fn is_bar_col(pixels: &[u8], width: usize, x: usize, ys: Range<usize>) -> bool {
    let span = ys.end - ys.start;
    let count = span.min(BAR_PROBES);
    let mut bright = 0usize;
    for i in 0..count {
        let y = ys.start + sample_offset(i, count, span);
        if !is_bar_pixel(pixels, (y * width + x) * 4) {
            bright += 1;
        }
    }
    bright * 12 <= count
}

#[inline]
fn is_bar_pixel(pixels: &[u8], offset: usize) -> bool {
    let b = pixels[offset];
    let g = pixels[offset + 1];
    let r = pixels[offset + 2];
    r.max(g).max(b) <= BAR_PIXEL_MAX
}

fn sample_region(
    pixels: &[u8],
    width: usize,
    xs: Range<usize>,
    ys: Range<usize>,
    (max_x, max_y): (usize, usize),
) -> [f32; 3] {
    let span_x = xs.end - xs.start;
    let span_y = ys.end - ys.start;
    let count_x = span_x.min(max_x);
    let count_y = span_y.min(max_y);
    let mut sum = [0u64; 3];
    for iy in 0..count_y {
        let y = ys.start + sample_offset(iy, count_y, span_y);
        let row = y * width;
        for ix in 0..count_x {
            let x = xs.start + sample_offset(ix, count_x, span_x);
            let offset = (row + x) * 4;
            // Packed BGRA bytes from libmpv's `bgr0` software surface.
            sum[0] += u64::from(pixels[offset + 2]);
            sum[1] += u64::from(pixels[offset + 1]);
            sum[2] += u64::from(pixels[offset]);
        }
    }
    let denom = (count_x * count_y * 255) as f32;
    [
        sum[0] as f32 / denom,
        sum[1] as f32 / denom,
        sum[2] as f32 / denom,
    ]
}

#[inline]
fn sample_offset(index: usize, count: usize, span: usize) -> usize {
    ((index as u64 * span as u64 + (span / 2) as u64) / count as u64) as usize
}

/// Shape a raw sampled edge colour into a calm, muted cinema wash while
/// preserving its hue and keeping true black at zero.
fn soften_rgb([r, g, b]: [f32; 3]) -> [f32; 3] {
    let mut color = Hsla::from(Rgba {
        r: r.clamp(0., 1.),
        g: g.clamp(0., 1.),
        b: b.clamp(0., 1.),
        a: 1.,
    });
    if color.l <= 0.015 {
        return [0.; 3];
    }
    let dark_taper = (color.l / 0.10).clamp(0., 1.);
    color.s = (color.s * (0.68 - 0.20 * color.s) * dark_taper).clamp(0., MAX_SATURATION);
    color.l = (color.l * (0.86 - 0.40 * color.l)).clamp(0., MAX_LIGHTNESS);
    color.a = 1.;
    let rgb = color.to_rgb();
    [
        rgb.r.clamp(0., 1.),
        rgb.g.clamp(0., 1.),
        rgb.b.clamp(0., 1.),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgra(width: u32, height: u32, bgra: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width as usize * height as usize) {
            buf.extend_from_slice(&bgra);
        }
        buf
    }

    fn fill_rect(buf: &mut [u8], width: u32, xs: Range<u32>, ys: Range<u32>, bgra: [u8; 4]) {
        let w = width as usize;
        for y in ys {
            let row = y as usize * w;
            for x in xs.clone() {
                let offset = (row + x as usize) * 4;
                buf[offset..offset + 4].copy_from_slice(&bgra);
            }
        }
    }

    fn settle(
        ambient: &mut Ambient,
        width: u32,
        height: u32,
        pixels: &[u8],
        start: Instant,
    ) -> Instant {
        let mut now = start;
        for _ in 0..45 {
            ambient.update_at(width, height, pixels, now);
            now += SAMPLE_INTERVAL;
        }
        now
    }

    #[test]
    fn zones_follow_the_picture_in_screen_order_inside_black_bars() {
        let (w, h) = (160, 100);
        let mut frame = solid_bgra(w, h, [0, 0, 0, 255]);
        for (xs, ys, color) in [
            (0..80, 12..50, [255, 0, 0, 255]),
            (80..160, 12..50, [0, 0, 255, 255]),
            (0..80, 50..88, [0, 255, 0, 255]),
            (80..160, 50..88, [0, 255, 255, 255]),
        ] {
            fill_rect(&mut frame, w, xs, ys, color);
        }
        let mut ambient = Ambient::default();
        settle(&mut ambient, w, h, &frame, Instant::now());
        let [top, right, bottom, left] = ambient.edges();
        assert!(top[0].to_rgb().b > top[0].to_rgb().r + 0.2);
        assert!(top[ZONES - 1].to_rgb().r > top[ZONES - 1].to_rgb().b + 0.2);
        assert_eq!(top[0], left[0]);
        assert_eq!(top[ZONES - 1], right[0]);
        assert_eq!(bottom[0], left[ZONES - 1]);
        assert_eq!(bottom[ZONES - 1], right[ZONES - 1]);
        assert_ne!(bottom[0], bottom[ZONES - 1]);
    }

    #[test]
    fn default_edges_are_opaque_black() {
        let ambient = Ambient::default();
        assert_eq!(ambient.edges(), [[black(); ZONES]; 4]);
        for edge in ambient.edges().into_iter().flatten() {
            assert_eq!(edge.a, 1.);
            assert_eq!(edge.l, 0.);
        }
    }

    #[test]
    fn bgra_edges_map_to_top_right_bottom_left_and_stay_soft_and_opaque() {
        let (w, h) = (160, 100);
        let mut frame = solid_bgra(w, h, [120, 120, 120, 255]);
        // BGRA byte order: red = [0, 0, 255, 255], green = [0, 255, 0, 255],
        // blue = [255, 0, 0, 255], yellow = [0, 255, 255, 255].
        fill_rect(&mut frame, w, 0..w, 0..12, [0, 0, 255, 255]);
        fill_rect(&mut frame, w, 0..w, 88..h, [255, 0, 0, 255]);
        fill_rect(&mut frame, w, 0..20, 10..90, [0, 255, 255, 255]);
        fill_rect(&mut frame, w, 140..w, 10..90, [0, 255, 0, 255]);

        let mut ambient = Ambient::default();
        let t = settle(&mut ambient, w, h, &frame, Instant::now());
        let [top, right, bottom, left] = ambient.edges().map(|edge| edge[ZONES / 2]);

        for edge in [top, right, bottom, left] {
            assert_eq!(edge.a, 1.);
            assert!(edge.s <= MAX_SATURATION + 0.001);
            assert!(edge.l > 0.2 && edge.l <= MAX_LIGHTNESS + 0.001);
        }

        let tr = top.to_rgb();
        assert!(tr.r > tr.g + 0.2 && tr.r > tr.b + 0.2);

        let rr = right.to_rgb();
        assert!(rr.g > rr.r + 0.2 && rr.g > rr.b + 0.2);

        let br = bottom.to_rgb();
        assert!(br.b > br.r + 0.2 && br.b > br.g + 0.2);

        let lr = left.to_rgb();
        assert!(lr.r > lr.b + 0.2 && lr.g > lr.b + 0.2 && (lr.r - lr.g).abs() < 0.02);

        let white = solid_bgra(w, h, [255, 255, 255, 255]);
        settle(&mut ambient, w, h, &white, t);
        for edge in ambient.edges().into_iter().flatten() {
            assert_eq!(edge.a, 1.);
            assert!(edge.s < 0.01);
            assert!(edge.l > 0.35 && edge.l <= MAX_LIGHTNESS + 0.001);
        }
    }

    #[test]
    fn sampling_is_throttled_and_adapts_smoothly_over_time() {
        let (w, h) = (64, 64);
        let red = solid_bgra(w, h, [0, 0, 255, 255]);
        let blue = solid_bgra(w, h, [255, 0, 0, 255]);
        let dark = solid_bgra(w, h, [0, 0, 0, 255]);

        let mut ambient = Ambient::default();
        let t0 = Instant::now();

        // First valid frame starts adapting from black without snapping.
        ambient.update_at(w, h, &red, t0);
        let first = ambient.edges()[0][ZONES / 2];
        assert_eq!(first.a, 1.);
        assert!(first.l > 0.02 && first.l < 0.20);
        assert!(first.to_rgb().r > first.to_rgb().b);

        // Within the throttle interval, a new frame is not sampled yet while
        // temporal smoothing keeps easing toward the previous red target.
        ambient.update_at(w, h, &blue, t0 + Duration::from_millis(20));
        let throttled = ambient.edges()[0][ZONES / 2];
        assert!(throttled.to_rgb().r > first.to_rgb().r);
        assert!(throttled.to_rgb().r > throttled.to_rgb().b);

        // Once the sample interval elapses, blue is sampled and blended smoothly.
        ambient.update_at(w, h, &blue, t0 + SAMPLE_INTERVAL);
        let mid = ambient.edges()[0][ZONES / 2];
        assert!(mid.to_rgb().b > throttled.to_rgb().b + 0.04);
        assert!(mid.to_rgb().r > mid.to_rgb().b);

        let t = settle(&mut ambient, w, h, &blue, t0 + SAMPLE_INTERVAL * 2);
        let settled = ambient.edges()[0][ZONES / 2];
        assert!(settled.to_rgb().b > settled.to_rgb().r + 0.25);

        // Fading to black returns cleanly to exact opaque black.
        settle(&mut ambient, w, h, &dark, t);
        assert_eq!(ambient.edges(), [[black(); ZONES]; 4]);
    }

    #[test]
    fn encoded_letterbox_and_pillarbox_are_skipped_without_cropping_dark_scenes() {
        let (w, h) = (160, 100);
        let t0 = Instant::now();

        // 2.39:1-style limited-range letterbox (14px black matte top & bottom).
        let mut letterboxed = solid_bgra(w, h, [16, 16, 16, 255]);
        fill_rect(&mut letterboxed, w, 0..w, 14..26, [0, 0, 255, 255]);
        fill_rect(&mut letterboxed, w, 0..w, 26..74, [0, 255, 0, 255]);
        fill_rect(&mut letterboxed, w, 0..w, 74..86, [255, 0, 0, 255]);

        let mut ambient = Ambient::default();
        settle(&mut ambient, w, h, &letterboxed, t0);
        let [top, _, bottom, _] = ambient.edges().map(|edge| edge[ZONES / 2]);
        assert!(top.l > 0.2 && top.to_rgb().r > top.to_rgb().b + 0.2);
        assert!(bottom.l > 0.2 && bottom.to_rgb().b > bottom.to_rgb().r + 0.2);

        // 4:3-style pillarbox (22px matte left & right).
        let mut pillarboxed = solid_bgra(w, h, [12, 12, 12, 255]);
        fill_rect(&mut pillarboxed, w, 22..42, 0..h, [0, 255, 0, 255]);
        fill_rect(&mut pillarboxed, w, 42..118, 0..h, [100, 100, 100, 255]);
        fill_rect(&mut pillarboxed, w, 118..138, 0..h, [0, 0, 255, 255]);

        let mut ambient = Ambient::default();
        settle(&mut ambient, w, h, &pillarboxed, t0);
        let [_, right, _, left] = ambient.edges().map(|edge| edge[ZONES / 2]);
        assert!(left.l > 0.2 && left.to_rgb().g > left.to_rgb().r + 0.2);
        assert!(right.l > 0.2 && right.to_rgb().r > right.to_rgb().g + 0.2);

        // A dark sky along only one edge is not treated as letterbox.
        let mut night_sky = solid_bgra(w, h, [0, 0, 255, 255]);
        fill_rect(&mut night_sky, w, 0..w, 0..20, [0, 0, 0, 255]);

        let mut ambient = Ambient::default();
        settle(&mut ambient, w, h, &night_sky, t0);
        let [top, _, bottom, _] = ambient.edges().map(|edge| edge[ZONES / 2]);
        assert_eq!(top, black());
        assert!(bottom.l > 0.2 && bottom.to_rgb().r > bottom.to_rgb().b + 0.2);

        // A completely black frame remains opaque black.
        let dark = solid_bgra(w, h, [0, 0, 0, 255]);
        let mut ambient = Ambient::default();
        settle(&mut ambient, w, h, &dark, t0);
        assert_eq!(ambient.edges(), [[black(); ZONES]; 4]);
    }

    #[test]
    fn invalid_and_minimal_frames_are_safe() {
        let mut ambient = Ambient::default();
        ambient.update(0, 0, &[]);
        ambient.update(0, 10, &[]);
        ambient.update(10, 0, &[]);
        ambient.update(10, 10, &[255; 100]);
        ambient.update(u32::MAX, u32::MAX, &[255; 16]);
        assert_eq!(ambient.edges(), [[black(); ZONES]; 4]);

        ambient.update(1, 1, &[0, 255, 0, 255]);
        for edge in ambient.edges().into_iter().flatten() {
            assert_eq!(edge.a, 1.);
            assert!(edge.l > 0.02);
            let rgb = edge.to_rgb();
            assert!(rgb.g > rgb.r && rgb.g > rgb.b);
        }
    }
}
