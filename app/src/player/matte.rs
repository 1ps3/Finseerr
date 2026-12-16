//! Find symmetric baked-in mattes. Ratios only validate observed boundaries.
//! Verify every pixel to be covered on every frame, including after seeks.
#[derive(Default)]
pub(super) struct Detector {
    last: Option<(usize, usize, bool, usize)>,
    streak: u8,
}

impl Detector {
    pub fn active_aspect(&mut self, w: u32, h: u32, data: &[u8]) -> f32 {
        let original = w as f32 / h as f32;
        let (w, h) = (w as usize, h as usize);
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
        let Some((_, _, vertical, margin)) = candidate else {
            return original;
        };
        if self.streak < 5 {
            return original;
        }
        // Leave two pixels at the seam for chroma bleed and texture filtering.
        let cut = margin - 2;
        let black = |bytes: &[u8]| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] <= 8 && p[1] <= 8 && p[2] <= 8)
        };
        if vertical {
            if data
                .chunks_exact(4 * w)
                .all(|row| black(&row[..4 * cut]) && black(&row[4 * (w - cut)..]))
            {
                return (w - 2 * cut) as f32 / h as f32;
            }
        } else if black(&data[..w * 4 * cut]) && black(&data[(h - cut) * w * 4..]) {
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
}
