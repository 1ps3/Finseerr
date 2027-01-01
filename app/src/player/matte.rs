//! Find symmetric baked-in mattes. Ratios only validate observed boundaries.
//! Verify covered matte regions with resolution-adaptive striding and throttled
//! cadence so high-resolution playback avoids scanning millions of pixels per frame.
use std::time::{Duration, Instant};

/// Minimum interval between boundary searches during playback (~10 Hz, matching
/// ambient edge sampling). Recheck any area we would paint over on each frame.
const DETECT_INTERVAL: Duration = Duration::from_millis(100);

/// Reference resolution for 1× pixel stride; larger frames scale stride up to
/// `MAX_SCAN_STRIDE` on each axis (up to 64× fewer pixels checked at 4K).
const BASE_STRIDE_WIDTH: usize = 320;
const BASE_STRIDE_HEIGHT: usize = 180;
const MAX_SCAN_STRIDE: usize = 8;

#[derive(Default)]
pub(super) struct Detector {
    last: Option<(usize, usize, bool, usize)>,
    streak: u8,
    last_sample: Option<Instant>,
    cached_dims: Option<(u32, u32)>,
}

fn scan_strides(w: usize, h: usize) -> (usize, usize) {
    (
        (w / BASE_STRIDE_WIDTH).clamp(1, MAX_SCAN_STRIDE),
        (h / BASE_STRIDE_HEIGHT).clamp(1, MAX_SCAN_STRIDE),
    )
}

#[inline]
fn is_matte_black(data: &[u8], pixel_index: usize) -> bool {
    let offset = pixel_index * 4;
    data[offset] <= 8 && data[offset + 1] <= 8 && data[offset + 2] <= 8
}

fn row_segment_black(
    data: &[u8],
    row_start: usize,
    x_start: usize,
    x_end: usize,
    stride_x: usize,
) -> bool {
    if x_start >= x_end {
        return true;
    }
    let mut x = x_start;
    while x < x_end {
        if !is_matte_black(data, row_start + x) {
            return false;
        }
        x += stride_x;
    }
    let last_x = x_end - 1;
    (last_x - x_start).is_multiple_of(stride_x) || is_matte_black(data, row_start + last_x)
}

fn horizontal_band_black(
    data: &[u8],
    w: usize,
    y_start: usize,
    y_end: usize,
    stride_x: usize,
    stride_y: usize,
) -> bool {
    if y_start >= y_end {
        return true;
    }
    let mut y = y_start;
    while y < y_end {
        if !row_segment_black(data, y * w, 0, w, stride_x) {
            return false;
        }
        y += stride_y;
    }
    let last_y = y_end - 1;
    (last_y - y_start).is_multiple_of(stride_y)
        || row_segment_black(data, last_y * w, 0, w, stride_x)
}

fn vertical_bands_black(
    data: &[u8],
    w: usize,
    h: usize,
    cut: usize,
    stride_x: usize,
    stride_y: usize,
) -> bool {
    if cut == 0 || h == 0 {
        return true;
    }
    let row_black = |y: usize| {
        let row = y * w;
        row_segment_black(data, row, 0, cut, stride_x)
            && row_segment_black(data, row, w - cut, w, stride_x)
    };
    let mut y = 0;
    while y < h {
        if !row_black(y) {
            return false;
        }
        y += stride_y;
    }
    let last_y = h - 1;
    last_y.is_multiple_of(stride_y) || row_black(last_y)
}

impl Detector {
    /// Throttle boundary searches, but never apply an old mask blindly. A seek
    /// or subtitle can change the matte even on the last frame before pausing.
    pub fn active_aspect_at(&mut self, w: u32, h: u32, data: &[u8], now: Instant) -> f32 {
        let dims = (w, h);
        let due = self.cached_dims != Some(dims)
            || self
                .last_sample
                .is_none_or(|prev| now.saturating_duration_since(prev) >= DETECT_INTERVAL);
        if !due {
            return self.checked_aspect(w, h, data);
        }
        let aspect = self.active_aspect(w, h, data);
        self.last_sample = Some(now);
        self.cached_dims = Some(dims);
        aspect
    }

    pub fn active_aspect(&mut self, w: u32, h: u32, data: &[u8]) -> f32 {
        if w == 0 || h == 0 {
            return 16. / 9.;
        }
        let original = w as f32 / h as f32;
        let (w, h) = (w as usize, h as usize);
        let Some(expected) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
            return original;
        };
        if data.len() < expected {
            return original;
        }
        let candidate = [false, true].into_iter().find_map(|vertical| {
            let (len, depth) = if vertical { (h, w) } else { (w, h) };
            if depth < 80 || len < 80 {
                return None;
            }
            let pixel = |d: usize, i: usize| {
                let offset = if vertical { i * w + d } else { d * w + i };
                let b = &data[offset * 4..][..3];
                b[0].max(b[1]).max(b[2])
            };
            let boundary = |rev: bool| {
                (0..depth / 4).find(|&d| {
                    let d = if rev { depth - 1 - d } else { d };
                    (1..32)
                        .filter(|i| pixel(d, i * len / 32) > 22)
                        .nth(6)
                        .is_some()
                })
            };
            let a = boundary(false)?;
            if a < 4 {
                return None;
            }
            let b = boundary(true)?;
            if a.abs_diff(b) > 2 {
                return None;
            }
            let margin = a.min(b);
            let ratio = if vertical {
                (w - 2 * margin) as f32 / h as f32
            } else {
                w as f32 / (h - 2 * margin) as f32
            };
            if ![
                1.33, 1.375, 1.43, 1.5, 1.66, 1.78, 1.85, 1.9, 2., 2.2, 2.35, 2.39, 2.4, 2.55, 2.76,
            ]
            .iter()
            .any(|r: &f32| (ratio - *r).abs() < 0.024)
            {
                return None;
            }
            Some((w, h, vertical, margin))
        });
        self.streak = if self.last == candidate {
            self.streak.saturating_add(1)
        } else {
            1
        };
        self.last = candidate;
        self.checked_aspect(w as u32, h as u32, data)
    }

    fn checked_aspect(&self, w: u32, h: u32, data: &[u8]) -> f32 {
        if w == 0 || h == 0 {
            return 16. / 9.;
        }
        let original = w as f32 / h as f32;
        let Some((width, height, vertical, margin)) = self.last else {
            return original;
        };
        let (w, h) = (w as usize, h as usize);
        // `last` only contains dimensions validated in `active_aspect`.
        if self.streak < 5 || (w, h) != (width, height) || data.len() < w * h * 4 {
            return original;
        }
        // Leave two pixels at the seam for chroma bleed and texture filtering.
        let cut = margin - 2;
        let (stride_x, stride_y) = scan_strides(w, h);
        if vertical {
            if vertical_bands_black(data, w, h, cut, stride_x, stride_y) {
                return (w - 2 * cut) as f32 / h as f32;
            }
        } else if horizontal_band_black(data, w, 0, cut, stride_x, stride_y)
            && horizontal_band_black(data, w, h - cut, h, stride_x, stride_y)
        {
            return w as f32 / (h - 2 * cut) as f32;
        }
        original
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dark_scenes_and_one_sided_masks_stay_intact() {
        let mut detector = Detector::default();
        let mut data = vec![0; 320 * 180 * 4];
        for (top, bottom, level) in [(23, 0, 120), (23, 23, 15), (11, 11, 120), (23, 23, 120)] {
            data.fill(0);
            data[top * 320 * 4..(180 - bottom) * 320 * 4].fill(level);
            if top == 23 && bottom == 23 && level == 120 {
                // A bright subtitle in an otherwise convincing lower matte.
                data[170 * 320 * 4 + 480..170 * 320 * 4 + 800].fill(255);
            }
            for _ in 0..10 {
                assert_eq!(detector.active_aspect(320, 180, &data), 320. / 180.);
            }
        }
    }
    #[test]
    fn only_stable_black_bands_are_eligible() {
        let mut detector = Detector::default();
        let mut data = vec![0; 320 * 180 * 4];
        for _ in 0..8 {
            assert_eq!(detector.active_aspect(320, 180, &data), 320. / 180.);
        }
        data[23 * 320 * 4..157 * 320 * 4].fill(120);
        for _ in 0..4 {
            assert_eq!(detector.active_aspect(320, 180, &data), 320. / 180.);
        }
        assert_eq!(detector.active_aspect(320, 180, &data), 320. / 138.);
        data[179 * 320 * 4 + 20] = 255;
        assert_eq!(detector.active_aspect(320, 180, &data), 320. / 180.);
        data.fill(0);
        for row in data.as_chunks_mut::<{ 320 * 4 }>().0 {
            row[40 * 4..280 * 4].fill(75);
        }
        for _ in 0..5 {
            detector.active_aspect(320, 180, &data);
        }
        assert_eq!(detector.active_aspect(320, 180, &data), 244. / 180.);
        data.fill(100);
        assert_eq!(detector.active_aspect(320, 180, &data), 320. / 180.);
    }

    #[test]
    fn strided_hd_detection_catches_letterbox_pillarbox_and_subtitles() {
        assert_eq!(scan_strides(320, 180), (1, 1));
        assert_eq!(scan_strides(1280, 720), (4, 4));
        assert_eq!(scan_strides(1920, 1080), (6, 6));
        assert_eq!(scan_strides(3840, 2160), (8, 8));

        let (w, h) = (1280usize, 720usize);
        let mut data = vec![0u8; w * h * 4];
        // 2.39:1 scope bars in 720p: 92px top and bottom (1280 / 536 = 2.388).
        let margin = 92;
        data[margin * w * 4..(h - margin) * w * 4].fill(110);

        let mut detector = Detector::default();
        for _ in 0..4 {
            assert_eq!(
                detector.active_aspect(w as u32, h as u32, &data),
                w as f32 / h as f32
            );
        }
        let expected = w as f32 / (h - 2 * (margin - 2)) as f32;
        assert_eq!(detector.active_aspect(w as u32, h as u32, &data), expected);

        // A realistic subtitle block in the lower matte invalidates the cut.
        for y in 664..684 {
            let row = y * w * 4;
            data[row + 400 * 4..row + 880 * 4].fill(240);
        }
        assert_eq!(
            detector.active_aspect(w as u32, h as u32, &data),
            w as f32 / h as f32
        );

        // 4:3 pillarbox in 720p: 160px left and right (960 / 720 = 1.333).
        data.fill(0);
        for y in 0..h {
            let row = y * w * 4;
            data[row + 160 * 4..row + (w - 160) * 4].fill(90);
        }
        for _ in 0..5 {
            detector.active_aspect(w as u32, h as u32, &data);
        }
        let expected_pillar = (w - 2 * 158) as f32 / h as f32;
        assert_eq!(
            detector.active_aspect(w as u32, h as u32, &data),
            expected_pillar
        );

        // Truncated or zero-sized buffers never panic.
        assert_eq!(detector.active_aspect(0, 720, &[]), 16. / 9.);
        assert_eq!(detector.active_aspect(1280, 720, &[0; 16]), 1280. / 720.);
    }

    #[test]
    fn throttled_detection_respects_cadence_and_rescans_on_dimension_change() {
        let mut detector = Detector::default();
        let mut data = vec![0u8; 320 * 180 * 4];
        data[23 * 320 * 4..157 * 320 * 4].fill(120);
        let t0 = Instant::now();

        // First 4 samples spaced by DETECT_INTERVAL build the streak to 4.
        for step in 0..4 {
            let t = t0 + DETECT_INTERVAL * step;
            assert_eq!(detector.active_aspect_at(320, 180, &data, t), 320. / 180.);
            // Frames arriving inside the throttle window reuse cached aspect
            // without advancing streak.
            assert_eq!(
                detector.active_aspect_at(320, 180, &data, t + Duration::from_millis(16)),
                320. / 180.
            );
        }
        // 5th throttled sample confirms the 2.39-like active aspect.
        let t_confirm = t0 + DETECT_INTERVAL * 4;
        assert_eq!(
            detector.active_aspect_at(320, 180, &data, t_confirm),
            320. / 138.
        );

        // A subtitle or a seek into a bright scene must immediately suppress
        // the glow overlay, even between samples while paused.
        data[170 * 320 * 4 + 480..170 * 320 * 4 + 800].fill(255);
        assert_eq!(
            detector.active_aspect_at(320, 180, &data, t_confirm + Duration::from_millis(16)),
            320. / 180.
        );
        let bright = vec![120u8; 320 * 180 * 4];
        assert_eq!(
            detector.active_aspect_at(320, 180, &bright, t_confirm + Duration::from_millis(50)),
            320. / 180.
        );
        // Once DETECT_INTERVAL elapses, the bright frame drops back to original.
        assert_eq!(
            detector.active_aspect_at(320, 180, &bright, t_confirm + DETECT_INTERVAL),
            320. / 180.
        );

        // Dimension changes bypass the throttle immediately.
        let big = vec![120u8; 640 * 360 * 4];
        assert_eq!(
            detector.active_aspect_at(
                640,
                360,
                &big,
                t_confirm + DETECT_INTERVAL + Duration::from_millis(5)
            ),
            640. / 360.
        );
    }
}
