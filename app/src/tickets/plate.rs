//! One full-resolution background per issued ticket on disk. Fit the artwork
//! to the display on a worker thread and keep the lettering native.
use super::*;
use image::{Rgba, RgbaImage};
use std::sync::OnceLock;

const STAMP_HALLOWEEN: &[u8] = include_bytes!("../../artwork/stamps/halloween.png");
const STAMP_HOLIDAY: &[u8] = include_bytes!("../../artwork/stamps/holiday.png");
const STAMP_NEW_YEAR: &[u8] = include_bytes!("../../artwork/stamps/new_year.png");
const STAMP_VALENTINE: &[u8] = include_bytes!("../../artwork/stamps/valentine.png");
const STAMP_LATE_SHOW: &[u8] = include_bytes!("../../artwork/stamps/late_show.png");
const STAMP_MATINEE: &[u8] = include_bytes!("../../artwork/stamps/matinee.png");
const STAMP_REWATCH: &[u8] = include_bytes!("../../artwork/stamps/rewatch.png");
const STAMP_MARATHON: &[u8] = include_bytes!("../../artwork/stamps/marathon.png");

fn stamp_rgba(kind: StampKind) -> &'static RgbaImage {
    static CACHE: [OnceLock<RgbaImage>; 8] = [const { OnceLock::new() }; 8];
    let (idx, bytes) = match kind {
        StampKind::Halloween => (0, STAMP_HALLOWEEN),
        StampKind::Holiday => (1, STAMP_HOLIDAY),
        StampKind::NewYear => (2, STAMP_NEW_YEAR),
        StampKind::Valentine => (3, STAMP_VALENTINE),
        StampKind::LateShow => (4, STAMP_LATE_SHOW),
        StampKind::Matinee => (5, STAMP_MATINEE),
        StampKind::Rewatch => (6, STAMP_REWATCH),
        StampKind::Marathon => (7, STAMP_MARATHON),
    };
    CACHE[idx].get_or_init(|| {
        image::load_from_memory(bytes)
            .expect("bundled stamp PNG")
            .into_rgba8()
    })
}

fn stamp_color(kind: StampKind) -> [u8; 3] {
    match kind {
        StampKind::Halloween => [0xff, 0x8a, 0x3d],
        StampKind::Holiday => [0x8e, 0xca, 0xff],
        StampKind::NewYear => [0xff, 0xe0, 0x82],
        StampKind::Valentine => [0xf4, 0x72, 0xb6],
        StampKind::LateShow => [0xa5, 0xb4, 0xfc],
        StampKind::Matinee => [0xfb, 0xbf, 0x24],
        StampKind::Rewatch => [0x5e, 0xea, 0xd4],
        StampKind::Marathon => [0xfb, 0x71, 0x85],
    }
}

/// Area-averaged, pure-ink downsampler for crisp, halo-free rubber stamps at
/// exact display pixel sizes (avoiding GPU single-tap minification aliasing).
fn downsample_stamp(src: &RgbaImage, color: [u8; 3], target_h: u32) -> RgbaImage {
    let sw = src.width();
    let sh = src.height();
    let dh = target_h.clamp(16, sh.max(16));
    let dw = (((sw as f32) * (dh as f32 / sh.max(1) as f32)).round() as u32).max(1);
    let mut out = RgbaImage::new(dw, dh);
    let sx_step = sw as f32 / dw as f32;
    let sy_step = sh as f32 / dh as f32;
    for dy in 0..dh {
        let y0 = dy as f32 * sy_step;
        let y1 = (dy + 1) as f32 * sy_step;
        let iy0 = (y0.floor() as u32).min(sh - 1);
        let iy1 = (y1.ceil() as u32).min(sh);
        for dx in 0..dw {
            let x0 = dx as f32 * sx_step;
            let x1 = (dx + 1) as f32 * sx_step;
            let ix0 = (x0.floor() as u32).min(sw - 1);
            let ix1 = (x1.ceil() as u32).min(sw);
            let mut sum_a = 0.0_f32;
            let mut max_a = 0.0_f32;
            let mut area = 0.0_f32;
            for sy in iy0..iy1 {
                let wy = ((sy + 1) as f32).min(y1) - (sy as f32).max(y0);
                if wy <= 0. {
                    continue;
                }
                for sx in ix0..ix1 {
                    let wx = ((sx + 1) as f32).min(x1) - (sx as f32).max(x0);
                    if wx <= 0. {
                        continue;
                    }
                    let w = wx * wy;
                    let a = f32::from(src.get_pixel(sx, sy).0[3]) / 255.;
                    sum_a += a * w;
                    if a > max_a {
                        max_a = a;
                    }
                    area += w;
                }
            }
            let avg = if area > 0. { sum_a / area } else { 0. };
            // Gently preserve thin 1–2px stamp strokes when shrinking sharply.
            let boosted = if avg > 0.01 {
                (avg * 0.80 + max_a * 0.20).min(1.0)
            } else {
                0.0
            };
            let a_u8 = (boosted * 255.).round().clamp(0., 255.) as u8;
            // Output directly in BGRA for GPUI RenderImage, with pure ink RGB (zero dark fringe).
            out.put_pixel(dx, dy, Rgba([color[2], color[1], color[0], a_u8]));
        }
    }
    out
}

type StampImageMap = std::collections::HashMap<(StampKind, u32), Arc<gpui::RenderImage>>;

pub(super) fn stamp_render_image(kind: StampKind, target_h_px: u32) -> Arc<gpui::RenderImage> {
    use std::sync::Mutex;
    static CACHE: OnceLock<Mutex<StampImageMap>> = OnceLock::new();
    // Bucket heights to nearest 4px so DPI changes cache cleanly without unbounded growth.
    let h = ((target_h_px.clamp(32, 256) + 2) / 4) * 4;
    let map = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut guard = map.lock().unwrap();
    if let Some(existing) = guard.get(&(kind, h)) {
        return existing.clone();
    }
    let pixels = downsample_stamp(stamp_rgba(kind), stamp_color(kind), h);
    let img = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(pixels)
    ]));
    guard.insert((kind, h), img.clone());
    img
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PlacedStamp {
    pub(super) kind: StampKind,
    pub(super) cx: f32,
    pub(super) cy: f32,
    pub(super) hw: f32,
    pub(super) hh: f32,
    pub(super) fit: f32,
    pub(super) rot: f32,
    pub(super) sub_seed: u32,
}

impl PlacedStamp {
    #[cfg(test)]
    pub(super) fn rot_extents(&self) -> (f32, f32) {
        let ca = self.rot.cos().abs();
        let sa = self.rot.sin().abs();
        (self.hw * ca + self.hh * sa, self.hw * sa + self.hh * ca)
    }
}

/// Deterministically lays out all earned rubber stamps on the right torn stub
/// (`x in 540..720`), biased toward the right edge with at most ~19% off-paper
/// overhang and guaranteed zero overlap between stamps.
pub(super) fn layout_stub_stamps(stamps: &[StampKind], stamp_seed: u64) -> Vec<PlacedStamp> {
    let count = stamps.len().min(4);
    if count == 0 {
        return Vec::new();
    }
    let base =
        splitmix32((stamp_seed as u32) ^ ((stamp_seed >> 32) as u32).wrapping_mul(0x9e37_79b9));
    // Deterministically shuffle slot assignment per ticket so multi-stamp layouts vary naturally.
    let mut slots: Vec<usize> = (0..count).collect();
    for i in (1..count).rev() {
        let j = (splitmix32(base ^ (i as u32).wrapping_mul(0x85eb_ca6b)) as usize) % (i + 1);
        slots.swap(i, j);
    }

    let mut placed: Vec<PlacedStamp> = Vec::with_capacity(count);
    for (idx, &kind) in stamps.iter().take(count).enumerate() {
        let stamp = stamp_rgba(kind);
        let sw = stamp.width() as f32;
        let sh = stamp.height() as f32;
        if sw <= 0. || sh <= 0. {
            continue;
        }
        let sub_seed = splitmix32(base ^ ((idx as u32).wrapping_add(1)).wrapping_mul(0x9e37_79b9));
        let wide = sw / sh > 1.55;
        let target_max = match count {
            1 => {
                if wide {
                    104.
                } else {
                    90.
                }
            }
            2 => {
                if wide {
                    78.
                } else {
                    66.
                }
            }
            _ => {
                if wide {
                    64.
                } else {
                    54.
                }
            }
        };
        let fit = (target_max / sw.max(sh)).min(1.);
        let hw = sw * fit * 0.5;
        let hh = sh * fit * 0.5;

        let rot_sign = if (sub_seed & 1) == 0 { -1. } else { 1. };
        let rot_deg = rot_sign * (4.0 + 8.5 * hash01(sub_seed, 4));
        let rot = rot_deg.to_radians();
        let ca = rot.cos().abs();
        let sa = rot.sin().abs();
        let rot_hw = hw * ca + hh * sa;
        let rot_hh = hw * sa + hh * ca;

        // Max 19% overhang off the right/top/bottom paper edges:
        // center must be at least 0.62*hw inside right edge (so <= 19% hangs past 720).
        let right_cx_max = TICKET_W - hw * 0.64;
        let right_cx_min = (TICKET_W - hw * 1.12).max(TEAR_X + rot_hw + 8.);
        let top_cy_min = (hh * 0.68).max(16.);
        let bot_cy_max = (TICKET_H - hh * 0.68).min(TICKET_H - 16.);

        let slot = slots[idx];
        let (cx, cy) = match count {
            1 => {
                let cx = right_cx_min + (right_cx_max - right_cx_min).max(0.) * hash01(sub_seed, 1);
                let top_half = hash01(sub_seed, 2) < 0.5;
                let cy = if top_half {
                    let hi = (104. - rot_hh * 0.25).max(top_cy_min);
                    top_cy_min + (hi - top_cy_min) * hash01(sub_seed, 3)
                } else {
                    let lo = (136. + rot_hh * 0.25).min(bot_cy_max);
                    lo + (bot_cy_max - lo) * hash01(sub_seed, 3)
                };
                (cx, cy)
            }
            2 => {
                // Slot 0 = upper-right, Slot 1 = lower-right (guaranteed >= 12px gap across center y=120).
                let cx = right_cx_min + (right_cx_max - right_cx_min).max(0.) * hash01(sub_seed, 1);
                let cy = if slot == 0 {
                    let hi = (113. - rot_hh).max(top_cy_min);
                    top_cy_min + (hi - top_cy_min) * hash01(sub_seed, 3)
                } else {
                    let lo = (127. + rot_hh).min(bot_cy_max);
                    lo + (bot_cy_max - lo) * hash01(sub_seed, 3)
                };
                (cx, cy)
            }
            _ => {
                // 3 or 4 stamps: 4 disjoint quadrants on the right stub (top-right, bottom-right,
                // top-inner, bottom-inner) so every stamp stays clearly separated.
                let right_col = slot < 2;
                let top_row = slot.is_multiple_of(2);
                let cx = if right_col {
                    let lo = (636. + rot_hw).min(right_cx_max);
                    lo + (right_cx_max - lo).max(0.) * hash01(sub_seed, 1)
                } else {
                    let lo = TEAR_X + rot_hw + 6.;
                    let hi = (628. - rot_hw).max(lo);
                    lo + (hi - lo) * hash01(sub_seed, 1)
                };
                let cy = if top_row {
                    let hi = (113. - rot_hh).max(top_cy_min);
                    top_cy_min + (hi - top_cy_min) * hash01(sub_seed, 3)
                } else {
                    let lo = (127. + rot_hh).min(bot_cy_max);
                    lo + (bot_cy_max - lo) * hash01(sub_seed, 3)
                };
                (cx, cy)
            }
        };

        placed.push(PlacedStamp {
            kind,
            cx,
            cy,
            hw,
            hh,
            fit,
            rot,
            sub_seed,
        });
    }
    placed
}

fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let fx = x - xi as f32;
    let fy = y - yi as f32;
    let ux = fx * fx * (3. - 2. * fx);
    let uy = fy * fy * (3. - 2. * fy);
    let n = |ix: i32, iy: i32| -> f32 {
        let h = splitmix32(
            (ix as u32).wrapping_mul(0x27d4_eb2d) ^ (iy as u32).wrapping_mul(0x1656_67b1) ^ seed,
        );
        h as f32 / u32::MAX as f32
    };
    let a = n(xi, yi);
    let b = n(xi + 1, yi);
    let c = n(xi, yi + 1);
    let d = n(xi + 1, yi + 1);
    let top = a + (b - a) * ux;
    let bot = c + (d - c) * ux;
    top + (bot - top) * uy
}

/// Permanently positioned & procedurally weathered rubber ink stamps on the right
/// stub (`x in 540..720`), clipped cleanly to the cardstock paper silhouette.
pub(super) fn apply_stub_stamps(raw: &mut RgbaImage, stamps: &[StampKind], stamp_seed: u64) {
    let layout = layout_stub_stamps(stamps, stamp_seed);
    for ps in layout {
        let stamp = stamp_rgba(ps.kind);
        let ink = stamp_color(ps.kind);
        let (cr, sr) = (ps.rot.cos(), ps.rot.sin());
        let grad_ang = hash01(ps.sub_seed, 5) * std::f32::consts::TAU;
        let (gx, gy) = (grad_ang.cos(), grad_ang.sin());
        let streak_ang = hash01(ps.sub_seed, 6) * std::f32::consts::PI;
        let (st_c, st_s) = (streak_ang.cos(), streak_ang.sin());
        let dry_bias = 0.08 + 0.14 * hash01(ps.sub_seed, 7);
        let wear_seed = splitmix32(ps.sub_seed ^ 0xa5a5_5a5a);
        let streak_seed = splitmix32(ps.sub_seed ^ 0x3c6e_f372);

        let radius = ps.hw.hypot(ps.hh) + 2.;
        let px_x0 = ((ps.cx - radius) * SCALE).floor().max(TEAR_X * SCALE) as u32;
        let px_x1 = ((ps.cx + radius) * SCALE)
            .ceil()
            .min(raw.width() as f32 - 1.) as u32;
        let px_y0 = ((ps.cy - radius) * SCALE).floor().max(0.) as u32;
        let px_y1 = ((ps.cy + radius) * SCALE)
            .ceil()
            .min(raw.height() as f32 - 1.) as u32;

        // 2x2 supersampling inside each pixel eliminates thin-line minification aliasing!
        let step_u = 0.25 / SCALE;
        for py in px_y0..=px_y1 {
            let ly_base = (py as f32 + 0.5) / SCALE;
            for px_i in px_x0..=px_x1 {
                let dst = raw.get_pixel_mut(px_i, py);
                if dst.0[3] < 24 {
                    continue;
                }
                let lx_base = (px_i as f32 + 0.5) / SCALE;
                let mut cov = 0.0_f32;
                let mut any_inside = false;
                for sy_off in [-step_u, step_u] {
                    let dy = (ly_base + sy_off) - ps.cy;
                    for sx_off in [-step_u, step_u] {
                        let dx = (lx_base + sx_off) - ps.cx;
                        let ux = dx * cr + dy * sr;
                        let uy = -dx * sr + dy * cr;
                        if ux.abs() <= ps.hw && uy.abs() <= ps.hh {
                            any_inside = true;
                            let sx = (ux + ps.hw) / ps.fit;
                            let sy = (uy + ps.hh) / ps.fit;
                            cov += sample_bilinear(stamp, sx - 0.5, sy - 0.5)[3] * 0.25;
                        }
                    }
                }
                if !any_inside || cov <= 0.02 {
                    continue;
                }
                let dx = lx_base - ps.cx;
                let dy = ly_base - ps.cy;
                let ux = dx * cr + dy * sr;
                let uy = -dx * sr + dy * cr;

                // Authentic vintage ink-stamp broken-line & dry-ink skip texture:
                // crisp full-strength ink where rubber hits cardstock, breaking sharply
                // to zero along hairline dry streaks and tiny paper-grain skips instead
                // of uniformly fading to translucent ink.
                let proj = ((ux * gx + uy * gy) / radius * 0.5 + 0.5).clamp(0., 1.);
                let cut = 0.22 + (1. - proj) * dry_bias;

                let sx_dir = lx_base * st_c + ly_base * st_s;
                let sy_dir = -lx_base * st_s + ly_base * st_c;
                let pits = value_noise(lx_base * 0.62, ly_base * 0.62, wear_seed);
                let micro = value_noise(lx_base * 1.45, ly_base * 1.45, wear_seed.wrapping_add(31));
                let streak = value_noise(sx_dir * 0.16, sy_dir * 1.15, streak_seed);

                let ink_field = pits * 0.45 + micro * 0.25 + streak * 0.30;
                let break_mask = smooth((ink_field - cut) / 0.14);
                let hairline_skip = if streak < 0.16 {
                    smooth((streak - 0.08) / 0.08)
                } else {
                    1.0
                };
                let transfer = break_mask * hairline_skip;
                if transfer <= 0.02 {
                    continue;
                }
                let paper_a = f32::from(dst.0[3]) / 255.;
                let alpha = (cov * transfer * paper_a * 0.95).clamp(0., 0.96);
                if alpha <= 0.01 {
                    continue;
                }
                for c in 0..3 {
                    let bg = f32::from(dst.0[c]);
                    dst.0[c] = (bg + (f32::from(ink[c]) - bg) * alpha)
                        .round()
                        .clamp(0., 255.) as u8;
                }
            }
        }
    }
}

const INK: [u8; 3] = [9, 30, 32];
const GOLD: [u8; 3] = [225, 189, 120];
const STRENGTH: f32 = 0.40;
pub(super) const SCALE: f32 = 2.;
pub(super) const TICKET_W: f32 = 720.;
pub(super) const TICKET_H: f32 = 240.;
pub(super) const TEAR_X: f32 = 540.;
pub(super) const CORNER_RADIUS: f32 = 12.;
pub(super) const SIDE_NOTCH: f32 = 13.;
pub(super) const TEAR_NOTCH: f32 = 11.;
pub(super) const TEAR_PITCH: usize = 8;
pub(super) const TORN_W: f32 = 780.;
pub(super) const TORN_H: f32 = 304.;
pub(super) const RIP_PAD: f32 = 12.;
pub(super) const RIP_MAIN_LEFT: f32 = -28.;
pub(super) const RIP_MAIN_TOP: f32 = -32.;
pub(super) const RIP_MAIN_W: f32 = 592.;
pub(super) const RIP_MAIN_H: f32 = 304.;
pub(super) const RIP_MAIN_PIVOT: (f32, f32) = (260., 125.);
pub(super) const RIP_MAIN_MIN_DEG: f32 = -3.2;
pub(super) const RIP_MAIN_MAX_DEG: f32 = 1.6;
pub(super) const RIP_MAIN_FRAMES: usize = 7;

pub(super) const RIP_STUB_LEFT: f32 = TEAR_X - 48.;
pub(super) const RIP_STUB_TOP: f32 = -56.;
pub(super) const RIP_STUB_W: f32 = 360.;
pub(super) const RIP_STUB_H: f32 = 420.;
pub(super) const RIP_TOTAL_W: f32 = TICKET_W + RIP_PAD * 2.;
pub(super) const RIP_TOTAL_H: f32 = TICKET_H + RIP_PAD * 2.;
type Colour = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    Main,
    Stub,
}

/// Deterministic resting pose for one torn ticket in the Ticket Book.
/// Both the rasterized torn plate and native GPUI text/sparkles share this exact transform.
#[derive(Clone, Copy, Debug)]
pub(super) struct TearPose {
    main_rad: f32,
    stub_rad: f32,
    main_cos: f32,
    main_sin: f32,
    stub_cos: f32,
    stub_sin: f32,
    main_src: (f32, f32),
    stub_src: (f32, f32),
    main_dst: (f32, f32),
    stub_dst: (f32, f32),
}

pub(super) fn splitmix32(mut x: u32) -> u32 {
    x = x.wrapping_add(0x9e37_79b9);
    x = (x ^ (x >> 16)).wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 13)).wrapping_mul(0xc2b2_ae35);
    x ^ (x >> 16)
}

pub(super) fn hash01(seed: u32, salt: u32) -> f32 {
    splitmix32(seed ^ salt.wrapping_mul(0x9e37_79b9)) as f32 / u32::MAX as f32
}

impl TearPose {
    pub(super) fn for_rip(main_deg: f32, stub_pivot: (f32, f32), stub_deg: f32) -> Self {
        let main_rad = main_deg.to_radians();
        let stub_rad = stub_deg.to_radians();
        Self {
            main_rad,
            stub_rad,
            main_cos: main_rad.cos(),
            main_sin: main_rad.sin(),
            stub_cos: stub_rad.cos(),
            stub_sin: stub_rad.sin(),
            main_src: RIP_MAIN_PIVOT,
            stub_src: stub_pivot,
            main_dst: RIP_MAIN_PIVOT,
            stub_dst: stub_pivot,
        }
    }

    pub(super) fn for_ticket(serial: usize) -> Self {
        let seed = splitmix32((serial as u32).wrapping_mul(0x517c_c1b7) ^ 0x6c8e_9cf5);
        // Soft, subtle resting tilt so the ticket feels natural and handwritten
        // while keeping native typography crisp and cleanly centered inside the frame.
        let main_sign = if (seed & 1) == 0 { -1. } else { 1. };
        let main_deg = main_sign * (0.50 + 0.65 * hash01(seed, 1));

        // Torn stub tilts subtly relative to the main body, usually splaying
        // gently in the opposite direction like a freshly torn stub laid down.
        let opposite = hash01(seed, 2) < 0.78;
        let rel_sign = if opposite { -main_sign } else { main_sign };
        let rel_deg = rel_sign * (0.95 + 0.90 * hash01(seed, 3));
        let stub_deg = (main_deg + rel_deg).clamp(-2.35, 2.35);

        // Separation gap guarantees the jagged torn teeth never overlap even at
        // the tightest corner of a counter-tilted pair.
        let gap = 13.5 + 5.0 * hash01(seed, 4);
        let half_gap = gap * 0.5;
        let main_dy = (hash01(seed, 5) * 2. - 1.) * 3.5;
        let stub_slip = (hash01(seed, 6) * 2. - 1.) * 6.0;
        let stub_dy = (main_dy + stub_slip).clamp(-8.5, 8.5);

        let pad_x = (TORN_W - TICKET_W) * 0.5;
        let pad_y = (TORN_H - TICKET_H) * 0.5;

        let main_rad = main_deg.to_radians();
        let stub_rad = stub_deg.to_radians();
        Self {
            main_rad,
            stub_rad,
            main_cos: main_rad.cos(),
            main_sin: main_rad.sin(),
            stub_cos: stub_rad.cos(),
            stub_sin: stub_rad.sin(),
            main_src: (270., 120.),
            stub_src: (630., 120.),
            main_dst: (pad_x - half_gap + 270., pad_y + 120. + main_dy),
            stub_dst: (pad_x + half_gap + 630., pad_y + 120. + stub_dy),
        }
    }

    pub(super) fn angle(&self, piece: Piece) -> f32 {
        match piece {
            Piece::Main => self.main_rad,
            Piece::Stub => self.stub_rad,
        }
    }

    /// Forward map from untorn `720×240` ticket space into `780×304` torn canvas space.
    pub(super) fn map_point(&self, piece: Piece, sx: f32, sy: f32) -> (f32, f32) {
        let ((src_px, src_py), (dst_px, dst_py), c, s) = match piece {
            Piece::Main => (self.main_src, self.main_dst, self.main_cos, self.main_sin),
            Piece::Stub => (self.stub_src, self.stub_dst, self.stub_cos, self.stub_sin),
        };
        let rx = sx - src_px;
        let ry = sy - src_py;
        (dst_px + rx * c - ry * s, dst_py + rx * s + ry * c)
    }

    /// Inverse map from `780×304` torn canvas space back into untorn `720×240` ticket space.
    pub(super) fn unmap_point(&self, piece: Piece, dx: f32, dy: f32) -> (f32, f32) {
        let ((src_px, src_py), (dst_px, dst_py), c, s) = match piece {
            Piece::Main => (self.main_src, self.main_dst, self.main_cos, self.main_sin),
            Piece::Stub => (self.stub_src, self.stub_dst, self.stub_cos, self.stub_sin),
        };
        let rx = dx - dst_px;
        let ry = dy - dst_py;
        (src_px + rx * c + ry * s, src_py - rx * s + ry * c)
    }
}

/// Deterministic jagged perforation tear X coordinate (in logical `720×240` space)
/// at vertical coordinate `y`, shared by both the main body and torn stub so the
/// two halves interlock like real torn cardstock.
pub(super) fn tear_x(serial: usize, y: f32) -> f32 {
    let clamped_y = y.clamp(0., TICKET_H);
    let seg = (clamped_y / TEAR_PITCH as f32).floor();
    let k = seg as u32;
    let frac = (clamped_y / TEAR_PITCH as f32) - seg;
    let seed = (serial as u32).wrapping_mul(0x9e37_79b9) ^ 0x3c6e_f372;
    let tooth = |idx: u32| -> f32 {
        let sign = if (idx & 1) == 0 { 1. } else { -1. };
        let amp = 0.85 + 1.45 * hash01(seed, idx.wrapping_add(17));
        let jitter = (hash01(seed, idx.wrapping_add(101)) * 2. - 1.) * 0.65;
        sign * amp + jitter
    };
    let t0 = tooth(k);
    let t1 = tooth(k + 1);
    let jagged = t0 + (t1 - t0) * frac;
    let phase = hash01(seed, 5) * std::f32::consts::TAU;
    let meander = (clamped_y * 0.028 + phase).sin() * 0.95;
    TEAR_X + meander + jagged
}

fn blend(a: Colour, b: Colour, t: f32) -> Colour {
    let t = t.clamp(0., 1.);
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8)
}
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn stops(stops: &[f32], p: f32) -> f32 {
    let z = p.clamp(0., 1.) * (stops.len() - 1) as f32;
    let i = (z as usize).min(stops.len() - 2);
    stops[i] + (stops[i + 1] - stops[i]) * (z - i as f32)
}
struct Poster<'a> {
    bytes: &'a [u8],
    width: usize,
    height: usize,
    scale: f32,
    offset: (f32, f32),
}
impl<'a> Poster<'a> {
    fn new(art: &'a artwork::Artwork, cinema: bool) -> Option<Self> {
        let bytes = art.image.as_bytes(0)?;
        let size = art.image.size(0);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        if w == 0 || h == 0 || bytes.len() != 4 * w * h {
            return None;
        }
        let (width, height, left, top) = if cinema {
            (500., 188., 20., 26.)
        } else {
            (390., 240., 150., 0.)
        };
        let scale = (width / w as f32).max(height / h as f32);
        Some(Self {
            bytes,
            width: w,
            height: h,
            scale,
            offset: (
                left + (width - w as f32 * scale) * 0.5,
                top + (height - h as f32 * scale) * 0.46,
            ),
        })
    }
    fn pixel(&self, x: f32, y: f32) -> Colour {
        let i = (((y - self.offset.1) / self.scale) as usize).min(self.height - 1) * self.width
            + (((x - self.offset.0) / self.scale) as usize).min(self.width - 1);
        let p = &self.bytes[4 * i..];
        [p[2], p[1], p[0]]
    }
}

fn colour(x: f32, y: f32, art: Option<&Poster<'_>>, cinema: bool) -> Colour {
    let base = if cinema { INK } else { [11, 23, 38] };
    if x >= 540. {
        return base;
    }
    let Some(art) = art else {
        return base;
    };
    if !cinema {
        if x < 150. {
            return base;
        }
        // Fade the shaded poster, so the shade itself never cuts into the paper.
        let opacity = 0.96 * smooth((x - 150.) / 300.) * smooth((540. - x) / 64.);
        let shaded = blend(art.pixel(x, y), [4, 10, 22], 0.35 * (y - 100.) / 140.);
        return blend(base, shaded, opacity);
    }
    // Carve out the central field, leaving the frame and stub untouched.
    let dx = x.min(540. - x);
    let dy = y.min(240. - y);
    if dy < 28. || dx + dy < 89. || dx < (20. + (120. - y).abs() * 0.47).min(38.) {
        return base;
    }
    let rgb = art.pixel(x, y);
    let light =
        (0.26 * f32::from(rgb[0]) + 0.64 * f32::from(rgb[1]) + 0.10 * f32::from(rgb[2])) / 255.;
    // Curve each engraved line slightly. Its thickness follows the local
    // luminance, so coloured highlights survive beneath the gold.
    let phase = (2. * y - 0.30 * x + 165. + 2.7 * (x * 0.024 + y * 0.004).sin()).rem_euclid(7.);
    let weight = (0.82 + 1.975 * light.powf(0.77) - (phase - 3.5).abs()).clamp(0., 1.);
    let exposed = std::array::from_fn(|i| {
        ((1.43 * rgb[i] as f32 - light * 110.).max(0.) * (1. - 0.63 * STRENGTH) + [4., 10., 14.][i])
            as u8
    });
    let dyed = blend(
        exposed,
        [255, 210, 120],
        STRENGTH * weight * (0.5 + 0.5 * light.sqrt()),
    );
    let vertical = stops(
        &[0.98, 0.51, 0., 0.21, 0.71, 0.22, 0., 0.55, 0.98],
        (y - 30.) / 180.,
    );
    let edge = stops(&[0.99, 0.12, 0.], (dx - 26.) / 244.);
    blend(dyed, base, 1. - (1. - vertical) * (1. - edge))
}

struct Plate(RgbaImage);
impl Plate {
    fn line(&mut self, a: (f32, f32), b: (f32, f32), thick: f32, ink: Colour) {
        let (x, y) = (a.0 * SCALE, a.1 * SCALE);
        let dx = b.0 * SCALE - x;
        let dy = b.1 * SCALE - y;
        let steps = dx.abs().max(dy.abs()).ceil().max(1.) as usize;
        let r = thick * SCALE / 2.;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let (u, v) = (x + dx * t, y + dy * t);
            for j in (v - r).floor() as u32..=(v + r).ceil() as u32 {
                for k in (u - r).floor() as u32..=(u + r).ceil() as u32 {
                    let dist = ((k as f32 - u).powi(2) + (j as f32 - v).powi(2)).sqrt();
                    if dist > r + 0.5 {
                        continue;
                    }
                    if let Some(p) = self.0.get_pixel_mut_checked(k, j) {
                        let [red, green, blue, alpha] = p.0;
                        let [red, green, blue] = blend([red, green, blue], ink, r + 0.5 - dist);
                        *p = Rgba([red, green, blue, alpha]);
                    }
                }
            }
        }
    }
    fn stroke(&mut self, points: &[(f32, f32)], width: f32) {
        for pair in points.windows(2) {
            self.line(pair[0], pair[1], width, GOLD);
        }
    }
    fn deco(&mut self) {
        for sx in [false, true] {
            for sy in [false, true] {
                let pt =
                    |x: f32, y: f32| (if sx { 540. - x } else { x }, if sy { 240. - y } else { y });
                self.stroke(
                    &[
                        pt(270., 14.),
                        pt(52., 14.),
                        pt(15., 51.),
                        pt(15., 92.),
                        pt(34., 120.),
                    ],
                    1.2,
                );
                self.stroke(
                    &[
                        pt(270., 20.),
                        pt(57., 20.),
                        pt(23., 54.),
                        pt(23., 89.),
                        pt(43., 120.),
                    ],
                    0.7,
                );
                self.stroke(
                    &[
                        pt(15., 64.),
                        pt(15., 14.),
                        pt(84., 14.),
                        pt(68., 37.),
                        pt(39., 37.),
                        pt(30., 64.),
                        pt(15., 64.),
                    ],
                    1.0,
                );
                self.stroke(&[pt(9., 92.), pt(25., 120.)], 1.7);
                self.line(pt(8., 103.), pt(17., 120.), 2.4, [162, 58, 54]);
                for i in 0..8 {
                    let angle = i as f32 * std::f32::consts::PI / 14.;
                    self.stroke(
                        &[
                            pt(15., 14.),
                            pt(15. + angle.cos() * 49., 14. + angle.sin() * 49.),
                        ],
                        0.7,
                    );
                }
            }
        }
        self.stroke(
            &[
                (574., 14.),
                (685., 14.),
                (703., 32.),
                (703., 94.),
                (690., 120.),
                (703., 146.),
                (703., 208.),
                (685., 226.),
                (574., 226.),
                (556., 208.),
                (556., 32.),
                (574., 14.),
            ],
            1.3,
        );
        self.stroke(
            &[
                (579., 20.),
                (681., 20.),
                (696., 35.),
                (696., 93.),
                (683., 120.),
                (696., 147.),
                (696., 205.),
                (681., 220.),
                (579., 220.),
                (563., 205.),
                (563., 35.),
                (579., 20.),
            ],
            0.6,
        );
        for (x, y, len) in [
            (114., 45., 52.),
            (374., 45., 52.),
            (580., 121., 32.),
            (644., 121., 32.),
        ] {
            self.stroke(&[(x, y), (x + len, y)], 0.9);
        }
    }
}

fn render(cinema: bool, art: Option<&artwork::Artwork>) -> RgbaImage {
    let poster = art.and_then(|a| Poster::new(a, cinema));
    let mut image = Plate(RgbaImage::from_fn(1440, 480, |i, j| {
        let x = i as f32 / SCALE;
        let y = j as f32 / SCALE;
        let dx = x.min(TICKET_W - x);
        let dy = y.min(TICKET_H - y);
        let hole = dx * dx + (y - TICKET_H * 0.5).powi(2) < SIDE_NOTCH.powi(2)
            || (x - TEAR_X).powi(2) + dy * dy < TEAR_NOTCH.powi(2)
            || (CORNER_RADIUS - dx).max(0.).powi(2) + (CORNER_RADIUS - dy).max(0.).powi(2)
                > CORNER_RADIUS.powi(2);
        if hole {
            return Rgba([0; 4]);
        }
        let [r, g, b] = colour(x, y, poster.as_ref(), cinema);
        Rgba([r, g, b, 255])
    }));
    if cinema {
        image.deco();
    } else {
        image.line((33., 163.), (278., 163.), 1., [94, 102, 112]);
    }
    for dy in (14..224).step_by(8) {
        image.line(
            (540., dy as f32),
            (540., dy as f32 + 3.),
            1.5,
            if cinema { GOLD } else { [152, 157, 160] },
        );
    }
    image.0
}
// Remove the old rasterized barcode baked into previously saved standard plates
// so the stub paints a crisp, straight native barcode over clean cardstock.
fn strip_legacy_barcode(image: &mut RgbaImage) {
    let paper = [11, 23, 38];
    for y in 284..=364 {
        for x in 1142..=1374 {
            let pixel = image.get_pixel_mut(x, y);
            if pixel[3] > 0 {
                pixel.0[..3].copy_from_slice(&paper);
            }
        }
    }
}
// Normalize older cached standard plates in memory. The previous renderer
// shaded even fully transparent artwork at the left boundary. Never rewrite
// an earned ticket just to change its presentation.
fn soften_legacy(image: &mut RgbaImage) {
    let paper = [11, 23, 38];
    if image.get_pixel(300, 420).0[..3] == paper {
        return;
    }
    for y in 0..480 {
        for x in (300..510).chain(952..1079) {
            let pixel = image.get_pixel_mut(x, y);
            if pixel[3] == 0 || (y.abs_diff(326) <= 1 && x < 556) {
                continue;
            }
            let opacity = smooth((x as f32 - 300.) / 210.) * smooth((1079. - x as f32) / 127.);
            let rgb = blend(paper, [pixel[0], pixel[1], pixel[2]], opacity);
            pixel.0[..3].copy_from_slice(&rgb);
        }
    }
}

fn sample_bilinear(img: &RgbaImage, x: f32, y: f32) -> [f32; 4] {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if x < -0.5 || y < -0.5 || x > (w as f32 - 0.5) || y > (h as f32 - 0.5) {
        return [0.; 4];
    }
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let fetch = |px: i32, py: i32| -> [f32; 4] {
        if px < 0 || py < 0 || px >= w || py >= h {
            return [0.; 4];
        }
        let p = img.get_pixel(px as u32, py as u32).0;
        let a = f32::from(p[3]) / 255.;
        [
            f32::from(p[0]) * a,
            f32::from(p[1]) * a,
            f32::from(p[2]) * a,
            a,
        ]
    };
    let c00 = fetch(x0, y0);
    let c10 = fetch(x0 + 1, y0);
    let c01 = fetch(x0, y0 + 1);
    let c11 = fetch(x0 + 1, y0 + 1);
    let w00 = (1. - fx) * (1. - fy);
    let w10 = fx * (1. - fy);
    let w01 = (1. - fx) * fy;
    let w11 = fx * fy;
    let a = c00[3] * w00 + c10[3] * w10 + c01[3] * w01 + c11[3] * w11;
    if a <= 1e-4 {
        return [0.; 4];
    }
    [
        (c00[0] * w00 + c10[0] * w10 + c01[0] * w01 + c11[0] * w11) / a,
        (c00[1] * w00 + c10[1] * w10 + c01[1] * w01 + c11[1] * w11) / a,
        (c00[2] * w00 + c10[2] * w10 + c01[2] * w01 + c11[2] * w11) / a,
        a.clamp(0., 1.),
    ]
}

fn box_blur_separable(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    let mut tmp = vec![0f32; w * h];
    let inv = 1. / (2 * radius + 1) as f32;
    for y in 0..h {
        let row = y * w;
        let mut sum = src[row] * (radius + 1) as f32;
        for x in 1..=radius {
            sum += src[row + x.min(w - 1)];
        }
        for x in 0..w {
            tmp[row + x] = sum * inv;
            let remove = x.saturating_sub(radius);
            let add = (x + radius + 1).min(w - 1);
            sum += src[row + add] - src[row + remove];
        }
    }
    let mut dst = vec![0f32; w * h];
    for x in 0..w {
        let mut sum = tmp[x] * (radius + 1) as f32;
        for y in 1..=radius {
            sum += tmp[y.min(h - 1) * w + x];
        }
        for y in 0..h {
            dst[y * w + x] = sum * inv;
            let remove = y.saturating_sub(radius);
            let add = (y + radius + 1).min(h - 1);
            sum += tmp[add * w + x] - tmp[remove * w + x];
        }
    }
    dst
}

pub(super) fn compose_torn(raw: &RgbaImage, serial: usize, cinema: bool) -> RgbaImage {
    let out_w = (TORN_W * SCALE) as u32;
    let out_h = (TORN_H * SCALE) as u32;
    let pose = TearPose::for_ticket(serial);
    let fiber_ink = if cinema {
        [232f32, 214., 180.]
    } else {
        [218f32, 224., 232.]
    };

    let mut out = RgbaImage::new(out_w, out_h);
    let mask_w = TORN_W as usize;
    let mask_h = TORN_H as usize;
    let mut mask = vec![0f32; mask_w * mask_h];

    for oy in 0..out_h {
        let dy = (oy as f32 + 0.5) / SCALE;
        let my = (oy as usize / 2).min(mask_h - 1);
        for ox in 0..out_w {
            let dx = (ox as f32 + 0.5) / SCALE;
            let mut best: Option<[f32; 4]> = None;
            for piece in [Piece::Main, Piece::Stub] {
                let (sx, sy) = pose.unmap_point(piece, dx, dy);
                if !(-1. ..=TICKET_W + 1.).contains(&sx) || !(-1. ..=TICKET_H + 1.).contains(&sy) {
                    continue;
                }
                let boundary = tear_x(serial, sy);
                let dist = match piece {
                    Piece::Main => boundary - sx,
                    Piece::Stub => sx - boundary,
                };
                if dist < -0.75 {
                    continue;
                }
                let edge_cov = (dist * 2.0 + 0.5).clamp(0., 1.);
                if edge_cov <= 0. {
                    continue;
                }
                let mut sample = sample_bilinear(raw, sx * SCALE - 0.5, sy * SCALE - 0.5);
                sample[3] *= edge_cov;
                if sample[3] <= 0.004 {
                    continue;
                }
                // Subtle light paper-fiber highlight along the freshly torn cardstock edge.
                if (0. ..1.7).contains(&dist) {
                    let f = ((1.7 - dist) / 1.7) * 0.34;
                    for c in 0..3 {
                        sample[c] += (fiber_ink[c] - sample[c]) * f;
                    }
                }
                best = Some(sample);
                break;
            }
            if let Some(px) = best {
                out.put_pixel(
                    ox,
                    oy,
                    Rgba([
                        px[0].round().clamp(0., 255.) as u8,
                        px[1].round().clamp(0., 255.) as u8,
                        px[2].round().clamp(0., 255.) as u8,
                        (px[3] * 255.).round().clamp(0., 255.) as u8,
                    ]),
                );
                let mx = (ox as usize / 2).min(mask_w - 1);
                mask[my * mask_w + mx] += px[3] * 0.25;
            }
        }
    }

    // Fast two-pass separable blur for a soft resting paper drop shadow under both pieces.
    let blur1 = box_blur_separable(&mask, mask_w, mask_h, 5);
    let blur2 = box_blur_separable(&blur1, mask_w, mask_h, 5);
    for oy in 0..out_h {
        let sy = ((oy as f32 + 0.5) / SCALE - 5.0).round() as i32;
        if sy < 0 || sy >= mask_h as i32 {
            continue;
        }
        let srow = sy as usize * mask_w;
        for ox in 0..out_w {
            let p = out.get_pixel_mut(ox, oy);
            if p.0[3] == 255 {
                continue;
            }
            let sx = ((ox as f32 + 0.5) / SCALE - 2.5).round() as i32;
            if sx < 0 || sx >= mask_w as i32 {
                continue;
            }
            let sh_a = (blur2[srow + sx as usize] * 0.42).clamp(0., 0.42);
            if sh_a <= 0.004 {
                continue;
            }
            let sa = f32::from(p.0[3]) / 255.;
            let out_a = sa + sh_a * (1. - sa);
            if out_a > 1e-4 {
                let k = sa / out_a;
                p.0[0] = (f32::from(p.0[0]) * k).round().clamp(0., 255.) as u8;
                p.0[1] = (f32::from(p.0[1]) * k).round().clamp(0., 255.) as u8;
                p.0[2] = (f32::from(p.0[2]) * k).round().clamp(0., 255.) as u8;
                p.0[3] = (out_a * 255.).round().clamp(0., 255.) as u8;
            }
        }
    }
    out
}

fn load_raw(path: Option<&Path>, cinema: bool) -> RgbaImage {
    let mut pixels = path
        .filter(|p| {
            fs::symlink_metadata(p)
                .is_ok_and(|m| m.file_type().is_file() && m.len() <= 8 * 1024 * 1024)
        })
        .and_then(|p| {
            let mut reader = image::ImageReader::open(p)
                .ok()?
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(1440);
            limits.max_image_height = Some(480);
            limits.max_alloc = Some(8 * 1024 * 1024);
            reader.limits(limits);
            reader.decode().ok()
        })
        .filter(|i| i.width() == 1440 && i.height() == 480)
        .map(|i| i.into_rgba8())
        .unwrap_or_else(|| render(cinema, None));
    if !cinema {
        soften_legacy(&mut pixels);
        strip_legacy_barcode(&mut pixels);
    }
    pixels
}

pub(super) struct RipHalves {
    pub(super) main: Arc<gpui::RenderImage>,
    pub(super) stub: Arc<gpui::RenderImage>,
    pub(super) main_frames: usize,
    pub(super) stub_frames: usize,
}

pub(super) fn rip_main_frame_index(rot_deg: f32, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let u = ((rot_deg - RIP_MAIN_MIN_DEG) / (RIP_MAIN_MAX_DEG - RIP_MAIN_MIN_DEG)).clamp(0., 1.);
    (u * (count - 1) as f32).round() as usize
}

pub(super) fn rip_main_frame_deg(frame: usize, count: usize) -> f32 {
    if count <= 1 {
        return 0.;
    }
    let u = (frame.min(count - 1) as f32) / (count - 1) as f32;
    RIP_MAIN_MIN_DEG + (RIP_MAIN_MAX_DEG - RIP_MAIN_MIN_DEG) * u
}

pub(super) fn rip_stub_frame_index(pose: &TicketRipPose, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let u = match pose.style {
        TicketRipStyle::HingeTear => (pose.stub_rot_deg / 32.0).clamp(0., 1.),
        TicketRipStyle::CounterSnap => ((pose.stub_rot_deg + 2.0) / 40.0).clamp(0., 1.),
        TicketRipStyle::ClassicGlint => (pose.stub_rot_deg / 12.0).clamp(0., 1.),
        TicketRipStyle::PeelAndCurl => pose.stub_curl_u.clamp(0., 1.),
    };
    (u * (count - 1) as f32).round() as usize
}

pub(super) fn rip_stub_pivot(style: TicketRipStyle) -> (f32, f32) {
    match style {
        TicketRipStyle::CounterSnap => (TEAR_X + 6., TICKET_H - 18.),
        TicketRipStyle::PeelAndCurl => (615., 135.),
        TicketRipStyle::HingeTear | TicketRipStyle::ClassicGlint => (TEAR_X, TICKET_H - 8.),
    }
}

enum GlyphPrim {
    Seg(f32, f32, f32, f32),
    Arc(f32, f32, f32, f32, f32, f32),
}

fn glyph_strokes(ch: char) -> &'static [GlyphPrim] {
    use GlyphPrim::{Arc, Seg};
    match ch {
        '0' => &[Arc(0.50, 0.50, 0.36, 0.44, 0., 360.)],
        '1' => &[
            Seg(0.54, 0.07, 0.54, 0.93),
            Seg(0.28, 0.22, 0.54, 0.07),
            Seg(0.24, 0.93, 0.84, 0.93),
        ],
        '2' => &[
            Arc(0.50, 0.30, 0.34, 0.24, 195., 380.),
            Seg(0.81, 0.38, 0.16, 0.93),
            Seg(0.16, 0.93, 0.86, 0.93),
        ],
        '3' => &[
            Arc(0.48, 0.28, 0.33, 0.22, 200., 450.),
            Arc(0.48, 0.71, 0.35, 0.23, 270., 530.),
        ],
        '4' => &[
            Seg(0.68, 0.07, 0.14, 0.67),
            Seg(0.14, 0.67, 0.88, 0.67),
            Seg(0.68, 0.07, 0.68, 0.93),
        ],
        '5' => &[
            Seg(0.82, 0.07, 0.22, 0.07),
            Seg(0.22, 0.07, 0.21, 0.51),
            Arc(0.50, 0.68, 0.34, 0.25, 212., 520.),
        ],
        '6' => &[
            Arc(0.54, 0.48, 0.38, 0.42, 150., 325.),
            Arc(0.50, 0.69, 0.34, 0.25, 0., 360.),
        ],
        '7' => &[Seg(0.14, 0.07, 0.86, 0.07), Seg(0.86, 0.07, 0.36, 0.93)],
        '8' => &[
            Arc(0.50, 0.28, 0.31, 0.21, 0., 360.),
            Arc(0.50, 0.71, 0.35, 0.23, 0., 360.),
        ],
        '9' => &[
            Arc(0.50, 0.31, 0.34, 0.25, 0., 360.),
            Arc(0.46, 0.52, 0.38, 0.42, -30., 145.),
        ],
        'A' => &[
            Seg(0.14, 0.93, 0.50, 0.07),
            Seg(0.50, 0.07, 0.86, 0.93),
            Seg(0.27, 0.64, 0.73, 0.64),
        ],
        'B' => &[
            Seg(0.18, 0.07, 0.18, 0.93),
            Seg(0.18, 0.07, 0.54, 0.07),
            Seg(0.18, 0.49, 0.56, 0.49),
            Seg(0.18, 0.93, 0.56, 0.93),
            Arc(0.54, 0.28, 0.26, 0.21, -90., 90.),
            Arc(0.56, 0.71, 0.28, 0.22, -90., 90.),
        ],
        'C' => &[Arc(0.54, 0.50, 0.38, 0.43, 42., 318.)],
        'D' => &[
            Seg(0.18, 0.07, 0.18, 0.93),
            Seg(0.18, 0.07, 0.46, 0.07),
            Seg(0.18, 0.93, 0.46, 0.93),
            Arc(0.46, 0.50, 0.38, 0.43, -90., 90.),
        ],
        'E' => &[
            Seg(0.20, 0.07, 0.20, 0.93),
            Seg(0.20, 0.07, 0.82, 0.07),
            Seg(0.20, 0.49, 0.74, 0.49),
            Seg(0.20, 0.93, 0.82, 0.93),
        ],
        'F' => &[
            Seg(0.20, 0.07, 0.20, 0.93),
            Seg(0.20, 0.07, 0.82, 0.07),
            Seg(0.20, 0.49, 0.72, 0.49),
        ],
        'G' => &[
            Arc(0.52, 0.50, 0.38, 0.43, 30., 325.),
            Seg(0.54, 0.54, 0.86, 0.54),
            Seg(0.86, 0.54, 0.86, 0.84),
        ],
        'H' => &[
            Seg(0.18, 0.07, 0.18, 0.93),
            Seg(0.82, 0.07, 0.82, 0.93),
            Seg(0.18, 0.50, 0.82, 0.50),
        ],
        'I' => &[
            Seg(0.50, 0.07, 0.50, 0.93),
            Seg(0.28, 0.07, 0.72, 0.07),
            Seg(0.28, 0.93, 0.72, 0.93),
        ],
        'J' => &[
            Seg(0.72, 0.07, 0.72, 0.68),
            Arc(0.46, 0.68, 0.26, 0.25, 0., 175.),
        ],
        'K' => &[
            Seg(0.20, 0.07, 0.20, 0.93),
            Seg(0.82, 0.07, 0.22, 0.54),
            Seg(0.38, 0.43, 0.84, 0.93),
        ],
        'L' => &[Seg(0.20, 0.07, 0.20, 0.93), Seg(0.20, 0.93, 0.82, 0.93)],
        'M' => &[
            Seg(0.14, 0.93, 0.14, 0.07),
            Seg(0.14, 0.07, 0.50, 0.62),
            Seg(0.50, 0.62, 0.86, 0.07),
            Seg(0.86, 0.07, 0.86, 0.93),
        ],
        'N' => &[
            Seg(0.18, 0.93, 0.18, 0.07),
            Seg(0.18, 0.07, 0.82, 0.93),
            Seg(0.82, 0.93, 0.82, 0.07),
        ],
        'O' => &[Arc(0.50, 0.50, 0.36, 0.43, 0., 360.)],
        'P' => &[
            Seg(0.20, 0.07, 0.20, 0.93),
            Seg(0.20, 0.07, 0.54, 0.07),
            Seg(0.20, 0.53, 0.54, 0.53),
            Arc(0.54, 0.30, 0.28, 0.23, -90., 90.),
        ],
        'Q' => &[
            Arc(0.50, 0.50, 0.36, 0.43, 0., 360.),
            Seg(0.58, 0.66, 0.88, 0.95),
        ],
        'R' => &[
            Seg(0.20, 0.07, 0.20, 0.93),
            Seg(0.20, 0.07, 0.54, 0.07),
            Seg(0.20, 0.52, 0.54, 0.52),
            Arc(0.54, 0.295, 0.28, 0.225, -90., 90.),
            Seg(0.54, 0.52, 0.84, 0.93),
        ],
        'S' => &[
            Arc(0.50, 0.28, 0.32, 0.21, 90., 340.),
            Arc(0.50, 0.71, 0.34, 0.22, -90., 165.),
        ],
        'T' => &[Seg(0.12, 0.07, 0.88, 0.07), Seg(0.50, 0.07, 0.50, 0.93)],
        'U' => &[
            Seg(0.18, 0.07, 0.18, 0.66),
            Seg(0.82, 0.07, 0.82, 0.66),
            Arc(0.50, 0.66, 0.32, 0.27, 0., 180.),
        ],
        'V' => &[Seg(0.14, 0.07, 0.50, 0.93), Seg(0.50, 0.93, 0.86, 0.07)],
        'W' => &[
            Seg(0.10, 0.07, 0.28, 0.93),
            Seg(0.28, 0.93, 0.50, 0.36),
            Seg(0.50, 0.36, 0.72, 0.93),
            Seg(0.72, 0.93, 0.90, 0.07),
        ],
        'X' => &[Seg(0.16, 0.07, 0.84, 0.93), Seg(0.84, 0.07, 0.16, 0.93)],
        'Y' => &[
            Seg(0.14, 0.07, 0.50, 0.52),
            Seg(0.86, 0.07, 0.50, 0.52),
            Seg(0.50, 0.52, 0.50, 0.93),
        ],
        'Z' => &[
            Seg(0.16, 0.07, 0.84, 0.07),
            Seg(0.84, 0.07, 0.16, 0.93),
            Seg(0.16, 0.93, 0.84, 0.93),
        ],
        _ => &[],
    }
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 1e-6 {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0., 1.)
    } else {
        0.
    };
    let cx = ax + dx * t;
    let cy = ay + dy * t;
    (px - cx).hypot(py - cy)
}

fn glyph_advance(ch: char) -> f32 {
    match ch {
        ' ' => 0.42,
        'I' => 0.48,
        '1' => 0.62,
        'M' | 'W' => 0.88,
        _ => 0.72,
    }
}

/// Engrave crisp anti-aliased Art Deco vector text onto the stub portion of
/// `raw` (`1440×480` at `SCALE = 2.0`) so lettering rotates and curls locked
/// to the cardstock during the opening rip animation.
fn engrave_centered_text(
    raw: &mut RgbaImage,
    text: &str,
    (cx, cy): (f32, f32),
    height: f32,
    max_w: f32,
    stroke_ratio: f32,
    color: Colour,
) {
    let chars: Vec<char> = text.chars().map(|c| c.to_ascii_uppercase()).collect();
    if chars.is_empty() {
        return;
    }
    let gap = 0.14;
    let total_units: f32 = chars.iter().map(|&c| glyph_advance(c)).sum::<f32>()
        + gap * (chars.len().saturating_sub(1)) as f32;
    let h = if total_units * height > max_w && total_units > 0. {
        max_w / total_units
    } else {
        height
    };
    let total_w = total_units * h;
    let start_x = cx - total_w * 0.5;
    let start_y = cy - h * 0.5;
    let radius_px = (h * stroke_ratio * 0.5 * SCALE).max(1.0);

    // Flatten every glyph into pixel-space line segments once, then evaluate exact
    // Euclidean SDF inside each glyph's tight pixel bounds.
    let mut cursor = start_x;
    let mut segs: Vec<(f32, f32, f32, f32)> = Vec::new();
    for ch in chars {
        let adv = glyph_advance(ch) * h;
        let prims = glyph_strokes(ch);
        if !prims.is_empty() {
            segs.clear();
            let gx = cursor;
            let gy = start_y;
            let gw = adv;
            for prim in prims {
                match *prim {
                    GlyphPrim::Seg(x0, y0, x1, y1) => {
                        segs.push((
                            (gx + x0 * gw) * SCALE,
                            (gy + y0 * h) * SCALE,
                            (gx + x1 * gw) * SCALE,
                            (gy + y1 * h) * SCALE,
                        ));
                    }
                    GlyphPrim::Arc(acx, acy, rx, ry, a0, a1) => {
                        let steps = 14usize;
                        let r0 = a0.to_radians();
                        let r1 = a1.to_radians();
                        let mut prev = (
                            (gx + (acx + rx * r0.cos()) * gw) * SCALE,
                            (gy + (acy + ry * r0.sin()) * h) * SCALE,
                        );
                        for s in 1..=steps {
                            let a = r0 + (r1 - r0) * (s as f32 / steps as f32);
                            let cur = (
                                (gx + (acx + rx * a.cos()) * gw) * SCALE,
                                (gy + (acy + ry * a.sin()) * h) * SCALE,
                            );
                            segs.push((prev.0, prev.1, cur.0, cur.1));
                            prev = cur;
                        }
                    }
                }
            }
            let x0 = ((gx * SCALE - radius_px - 2.).floor().max(0.)) as u32;
            let x1 = (((gx + gw) * SCALE + radius_px + 2.)
                .ceil()
                .min((raw.width() - 1) as f32)) as u32;
            let y0 = ((gy * SCALE - radius_px - 2.).floor().max(0.)) as u32;
            let y1 = (((gy + h) * SCALE + radius_px + 4.)
                .ceil()
                .min((raw.height() - 1) as f32)) as u32;
            for py in y0..=y1 {
                let fy = py as f32 + 0.5;
                for px_i in x0..=x1 {
                    let dst = raw.get_pixel_mut(px_i, py);
                    if dst.0[3] < 24 {
                        continue;
                    }
                    let fx = px_i as f32 + 0.5;
                    let mut d_ink = f32::MAX;
                    let mut d_sh = f32::MAX;
                    for &(ax, ay, bx, by) in &segs {
                        let di = dist_to_segment(fx, fy, ax, ay, bx, by);
                        if di < d_ink {
                            d_ink = di;
                        }
                        let ds = dist_to_segment(fx, fy - 1.5, ax, ay, bx, by);
                        if ds < d_sh {
                            d_sh = ds;
                        }
                    }
                    let sh_a = (radius_px + 0.9 - d_sh).clamp(0., 1.) * 0.72;
                    let ink_a = (radius_px + 0.65 - d_ink).clamp(0., 1.);
                    if sh_a <= 0.01 && ink_a <= 0.01 {
                        continue;
                    }
                    let mut rgb = [
                        f32::from(dst.0[0]),
                        f32::from(dst.0[1]),
                        f32::from(dst.0[2]),
                    ];
                    if sh_a > 0.01 {
                        for c in &mut rgb {
                            *c *= 1. - sh_a;
                        }
                    }
                    if ink_a > 0.01 {
                        for (c, &ic) in rgb.iter_mut().zip(&color) {
                            *c += (f32::from(ic) - *c) * ink_a;
                        }
                    }
                    dst.0[0] = rgb[0].round().clamp(0., 255.) as u8;
                    dst.0[1] = rgb[1].round().clamp(0., 255.) as u8;
                    dst.0[2] = rgb[2].round().clamp(0., 255.) as u8;
                }
            }
        }
        cursor += adv + gap * h;
    }
}

fn engrave_star(raw: &mut RgbaImage, cx: f32, cy: f32, arm: f32, color: Colour) {
    let scx = cx * SCALE;
    let scy = cy * SCALE;
    let r = arm * SCALE;
    let x0 = ((scx - r - 2.).floor().max(0.)) as u32;
    let x1 = ((scx + r + 2.).ceil().min((raw.width() - 1) as f32)) as u32;
    let y0 = ((scy - r - 2.).floor().max(0.)) as u32;
    let y1 = ((scy + r + 2.).ceil().min((raw.height() - 1) as f32)) as u32;
    for py in y0..=y1 {
        let dy = (py as f32 + 0.5 - scy).abs() / r;
        for px_i in x0..=x1 {
            let dst = raw.get_pixel_mut(px_i, py);
            if dst.0[3] < 24 {
                continue;
            }
            let dx = (px_i as f32 + 0.5 - scx).abs() / r;
            // Concave 4-point astroid star (x^0.6 + y^0.6 <= 1).
            let val = dx.powf(0.62) + dy.powf(0.62);
            let a = ((1.0 - val) * r * 0.65).clamp(0., 1.);
            if a <= 0.01 {
                continue;
            }
            for c in 0..3 {
                let bg = f32::from(dst.0[c]);
                dst.0[c] = (bg + (f32::from(color[c]) - bg) * a)
                    .round()
                    .clamp(0., 255.) as u8;
            }
        }
    }
}

fn engrave_stub_labels(
    raw: &mut RgbaImage,
    cinema: bool,
    cinema_number: u8,
    seat: &str,
    quality: &str,
) {
    let num = format!("{cinema_number:02}");
    if cinema {
        let gold = [231, 199, 140];
        let cream = [255, 240, 204];
        engrave_centered_text(raw, "CINEMA", (628., 44.), 13.5, 112., 0.16, gold);
        engrave_centered_text(raw, &num, (628., 84.), 41., 98., 0.15, cream);
        engrave_star(raw, 628., 121., 8.5, gold);
        engrave_centered_text(raw, "SEAT", (628., 143.), 13., 110., 0.16, gold);
        engrave_centered_text(raw, seat, (628., 169.), 22., 110., 0.16, cream);
        engrave_centered_text(raw, quality, (628., 197.), 12.5, 110., 0.15, gold);
    } else {
        let white = [255, 255, 255];
        let muted = [228, 220, 210];
        engrave_centered_text(raw, "CINEMA", (630., 39.), 14., 130., 0.16, muted);
        engrave_centered_text(raw, &num, (630., 91.), 58., 124., 0.15, white);
        engrave_centered_text(
            raw,
            &format!("SEAT {seat}"),
            (630., 204.),
            16.,
            140.,
            0.16,
            white,
        );
    }
}

struct SoftShadow {
    data: Vec<f32>,
    w: usize,
    h: usize,
    ox: f32,
    oy: f32,
}

impl SoftShadow {
    fn build(raw: &RgbaImage, serial: usize, is_main: bool) -> Self {
        let ox = if is_main { -18. } else { TEAR_X - 24. };
        let oy = -18.;
        let w = if is_main {
            (TEAR_X + 36.) as usize
        } else {
            (TICKET_W - TEAR_X + 42.) as usize
        };
        let h = (TICKET_H + 36.) as usize;
        let mut mask = vec![0f32; w * h];
        for my in 0..h {
            let ty = oy + my as f32 + 0.5;
            if !(0. ..TICKET_H).contains(&ty) {
                continue;
            }
            let ry = ((ty * SCALE).floor() as u32).min(raw.height() - 1);
            let boundary = tear_x(serial, ty);
            for mx in 0..w {
                let tx = ox + mx as f32 + 0.5;
                if !(0. ..TICKET_W).contains(&tx) {
                    continue;
                }
                let dist = if is_main {
                    boundary - tx
                } else {
                    tx - boundary
                };
                if dist < 0. {
                    continue;
                }
                let rx = ((tx * SCALE).floor() as u32).min(raw.width() - 1);
                mask[my * w + mx] = f32::from(raw.get_pixel(rx, ry).0[3]) / 255.;
            }
        }
        let b1 = box_blur_separable(&mask, w, h, 4);
        let data = box_blur_separable(&b1, w, h, 4);
        Self { data, w, h, ox, oy }
    }

    fn sample(&self, tx: f32, ty: f32) -> f32 {
        let fx = tx - self.ox - 0.5;
        let fy = ty - self.oy - 0.5;
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        if x0 < 0 || y0 < 0 || x0 + 1 >= self.w as i32 || y0 + 1 >= self.h as i32 {
            return 0.;
        }
        let ux = fx - x0 as f32;
        let uy = fy - y0 as f32;
        let x0 = x0 as usize;
        let y0 = y0 as usize;
        let r0 = y0 * self.w;
        let r1 = (y0 + 1) * self.w;
        let top = self.data[r0 + x0] * (1. - ux) + self.data[r0 + x0 + 1] * ux;
        let bot = self.data[r1 + x0] * (1. - ux) + self.data[r1 + x0 + 1] * ux;
        top * (1. - uy) + bot * uy
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_rigid_frame(
    raw: &RgbaImage,
    shadow: &SoftShadow,
    serial: usize,
    is_main: bool,
    fiber_ink: [f32; 3],
    frame_left: f32,
    frame_top: f32,
    out_w: u32,
    out_h: u32,
    display_scale: f32,
    pivot: (f32, f32),
    rot_deg: f32,
    scale_x: f32,
    skew_y: f32,
    sheen: f32,
    sh_dx: f32,
    sh_dy: f32,
    sh_opacity: f32,
) -> RgbaImage {
    let mut out = RgbaImage::new(out_w, out_h);
    let rad = rot_deg.to_radians();
    let (c, s) = (rad.cos(), rad.sin());
    let inv_scale_x = 1. / scale_x.max(0.5);
    let inv_disp = 1. / display_scale;
    let unmap = |dx: f32, dy: f32| -> (f32, f32) {
        let rx = dx - pivot.0;
        let ry = dy - pivot.1;
        // Inverse of rotate(rad) * affine(scale_x, skew_y)
        let lx = rx * c + ry * s;
        let ly = -rx * s + ry * c;
        let ux = lx * inv_scale_x;
        let uy = ly - ux * skew_y;
        (pivot.0 + ux, pivot.1 + uy)
    };
    let (min_x, max_x) = if is_main {
        (-1., TEAR_X + 10.)
    } else {
        (TEAR_X - 10., TICKET_W + 1.)
    };
    for oy in 0..out_h {
        let dy = frame_top + (oy as f32 + 0.5) * inv_disp;
        for ox in 0..out_w {
            let dx = frame_left + (ox as f32 + 0.5) * inv_disp;
            let (sx, sy) = unmap(dx, dy);
            let mut paper_a = 0.;
            let mut rgb = [0f32; 3];
            if (min_x..=max_x).contains(&sx) && (-1. ..=TICKET_H + 1.).contains(&sy) {
                let boundary = tear_x(serial, sy);
                let dist = if is_main {
                    boundary - sx
                } else {
                    sx - boundary
                };
                if dist >= -0.75 {
                    let edge_cov = (dist * 2.0 + 0.75).clamp(0., 1.);
                    if edge_cov > 0. {
                        let sample = sample_bilinear(raw, sx * SCALE - 0.5, sy * SCALE - 0.5);
                        paper_a = sample[3] * edge_cov;
                        if paper_a > 0.004 {
                            rgb = [sample[0], sample[1], sample[2]];
                            if (0. ..1.6).contains(&dist) {
                                let f = ((1.6 - dist) / 1.6) * 0.26;
                                for ch in 0..3 {
                                    rgb[ch] += (fiber_ink[ch] - rgb[ch]) * f;
                                }
                            }
                            if sheen > 0.02 && !is_main {
                                let diag = (((sx - TEAR_X) / (TICKET_W - TEAR_X)) * 0.55
                                    + (sy / TICKET_H) * 0.45)
                                    .clamp(0., 1.);
                                if diag < 0.45 {
                                    let hi = (1. - diag / 0.45) * sheen * 0.22;
                                    for (ch, target) in rgb.iter_mut().zip([255., 244., 214.]) {
                                        *ch += (target - *ch) * hi;
                                    }
                                } else {
                                    let lo = ((diag - 0.45) / 0.55) * sheen * 0.24;
                                    for ch in &mut rgb {
                                        *ch *= 1. - lo;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let sh_a = if paper_a < 0.995 && sh_opacity > 0.004 {
                let (ssx, ssy) = unmap(dx - sh_dx, dy - sh_dy);
                (shadow.sample(ssx, ssy) * sh_opacity).clamp(0., sh_opacity)
            } else {
                0.
            };
            let out_a = paper_a + sh_a * (1. - paper_a);
            if out_a <= 1e-4 {
                continue;
            }
            let k = paper_a / out_a;
            // Write BGRA directly for GPUI RenderImage.
            out.put_pixel(
                ox,
                oy,
                Rgba([
                    (rgb[2] * k).round().clamp(0., 255.) as u8,
                    (rgb[1] * k).round().clamp(0., 255.) as u8,
                    (rgb[0] * k).round().clamp(0., 255.) as u8,
                    (out_a * 255.).round().clamp(0., 255.) as u8,
                ]),
            );
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn raster_curled_stub_frame(
    raw: &RgbaImage,
    shadow: &SoftShadow,
    serial: usize,
    fiber_ink: [f32; 3],
    out_w: u32,
    out_h: u32,
    display_scale: f32,
    progress: f32,
    curl: f32,
    open_deg: f32,
) -> RgbaImage {
    let mut out = RgbaImage::new(out_w, out_h);
    let inv_disp = 1. / display_scale;
    let split_y = TEAR_NOTCH + progress * (TICKET_H - TEAR_NOTCH * 2.);
    let unmap = |dx: f32, dy: f32| -> (f32, f32, f32) {
        let mut sy = dy;
        let mut sx = dx;
        let mut above = 0.;
        for _ in 0..3 {
            above = ((split_y - sy).max(0.) / TICKET_H).clamp(0., 1.);
            let bend = above * above * (open_deg * 1.45 + curl * 28.);
            let scale_x = (1. - curl * above.powf(1.15) * 0.24).max(0.5);
            let skew_y = if above > 0. {
                above * (open_deg * 0.011 + curl * 0.14)
            } else {
                0.
            };
            let lift_y = -curl * above.powf(1.4) * 14. + bend * 0.18;
            sx = TEAR_X + (dx - TEAR_X - bend) / scale_x;
            sy = dy - lift_y - (sx - TEAR_X).max(0.) * skew_y;
        }
        (sx, sy, above)
    };
    let sh_dx = 3.5 + curl * 5.5;
    let sh_dy = 6. + curl * 8.;
    let sh_opacity = 0.46;
    for oy in 0..out_h {
        let dy = RIP_STUB_TOP + (oy as f32 + 0.5) * inv_disp;
        for ox in 0..out_w {
            let dx = RIP_STUB_LEFT + (ox as f32 + 0.5) * inv_disp;
            let (sx, sy, above) = unmap(dx, dy);
            let mut paper_a = 0.;
            let mut rgb = [0f32; 3];
            if (TEAR_X - 10. ..=TICKET_W + 1.).contains(&sx) && (-1. ..=TICKET_H + 1.).contains(&sy)
            {
                let boundary = tear_x(serial, sy);
                let dist = sx - boundary;
                if dist >= -0.75 {
                    let edge_cov = (dist * 2.0 + 0.75).clamp(0., 1.);
                    if edge_cov > 0. {
                        let sample = sample_bilinear(raw, sx * SCALE - 0.5, sy * SCALE - 0.5);
                        paper_a = sample[3] * edge_cov;
                        if paper_a > 0.004 {
                            rgb = [sample[0], sample[1], sample[2]];
                            if (0. ..1.6).contains(&dist) {
                                let f = ((1.6 - dist) / 1.6) * 0.26;
                                for ch in 0..3 {
                                    rgb[ch] += (fiber_ink[ch] - rgb[ch]) * f;
                                }
                            }
                            if curl > 0.02 && above > 0. && above < 0.42 {
                                let crest =
                                    ((above / 0.42) * std::f32::consts::PI).sin() * curl * 0.24;
                                for (ch, target) in rgb.iter_mut().zip([255., 244., 214.]) {
                                    *ch += (target - *ch) * crest;
                                }
                            }
                        }
                    }
                }
            }
            let sh_a = if paper_a < 0.995 {
                let (ssx, ssy, _) = unmap(dx - sh_dx, dy - sh_dy);
                (shadow.sample(ssx, ssy) * sh_opacity).clamp(0., sh_opacity)
            } else {
                0.
            };
            let out_a = paper_a + sh_a * (1. - paper_a);
            if out_a <= 1e-4 {
                continue;
            }
            let k = paper_a / out_a;
            out.put_pixel(
                ox,
                oy,
                Rgba([
                    (rgb[2] * k).round().clamp(0., 255.) as u8,
                    (rgb[1] * k).round().clamp(0., 255.) as u8,
                    (rgb[0] * k).round().clamp(0., 255.) as u8,
                    (out_a * 255.).round().clamp(0., 255.) as u8,
                ]),
            );
        }
    }
    out
}

fn frames_to_render_image(images: Vec<RgbaImage>) -> Arc<gpui::RenderImage> {
    let frames: smallvec::SmallVec<[image::Frame; 1]> =
        images.into_iter().map(image::Frame::new).collect();
    Arc::new(gpui::RenderImage::new(frames))
}

/// Render the actual ticket artwork for this screening and build multi-frame
/// GPU sprites for both halves tailored to `style` (hinge rotation, 3D cardstock
/// peel/curl, counter-snap twist, or classic glint), ready for 60/120 fps playback.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_rip_halves(
    serial: usize,
    cinema: bool,
    cinema_number: u8,
    seat: &str,
    quality: &str,
    style: TicketRipStyle,
    art: Option<&artwork::Artwork>,
    stamps: &[StampKind],
    stamp_seed: u64,
    display_scale: f32,
) -> RipHalves {
    let mut raw = render(cinema, art);
    apply_stub_stamps(&mut raw, stamps, stamp_seed);
    engrave_stub_labels(&mut raw, cinema, cinema_number, seat, quality);

    let main_shadow = SoftShadow::build(&raw, serial, true);
    let stub_shadow = SoftShadow::build(&raw, serial, false);
    let fiber_ink = if cinema {
        [232f32, 214., 180.]
    } else {
        [218f32, 224., 232.]
    };

    let scale = display_scale.max(0.1);
    let main_w = (RIP_MAIN_W * scale).round().max(1.) as u32;
    let main_h = (RIP_MAIN_H * scale).round().max(1.) as u32;
    let stub_w = (RIP_STUB_W * scale).round().max(1.) as u32;
    let stub_h = (RIP_STUB_H * scale).round().max(1.) as u32;

    let mut main_imgs = Vec::with_capacity(RIP_MAIN_FRAMES);
    for idx in 0..RIP_MAIN_FRAMES {
        let u = idx as f32 / (RIP_MAIN_FRAMES - 1) as f32;
        let deg = RIP_MAIN_MIN_DEG + (RIP_MAIN_MAX_DEG - RIP_MAIN_MIN_DEG) * u;
        main_imgs.push(raster_rigid_frame(
            &raw,
            &main_shadow,
            serial,
            true,
            fiber_ink,
            RIP_MAIN_LEFT,
            RIP_MAIN_TOP,
            main_w,
            main_h,
            scale,
            RIP_MAIN_PIVOT,
            deg,
            1.,
            0.,
            0.,
            2.5,
            5.0,
            0.46,
        ));
    }

    let pivot = rip_stub_pivot(style);
    let stub_imgs: Vec<RgbaImage> = match style {
        TicketRipStyle::HingeTear => (0..22usize)
            .map(|idx| {
                let u = idx as f32 / 21.;
                let deg = 32.0 * u;
                raster_rigid_frame(
                    &raw,
                    &stub_shadow,
                    serial,
                    false,
                    fiber_ink,
                    RIP_STUB_LEFT,
                    RIP_STUB_TOP,
                    stub_w,
                    stub_h,
                    scale,
                    pivot,
                    deg,
                    1.,
                    0.,
                    0.,
                    2.5 + 4.5 * u,
                    5.0 + 10.0 * u,
                    0.46 * (1. - 0.35 * u),
                )
            })
            .collect(),
        TicketRipStyle::CounterSnap => (0..21usize)
            .map(|idx| {
                let u = idx as f32 / 20.;
                let deg = -2.0 + 40.0 * u;
                raster_rigid_frame(
                    &raw,
                    &stub_shadow,
                    serial,
                    false,
                    fiber_ink,
                    RIP_STUB_LEFT,
                    RIP_STUB_TOP,
                    stub_w,
                    stub_h,
                    scale,
                    pivot,
                    deg,
                    1.,
                    0.,
                    0.,
                    2.5 + 5.0 * u,
                    5.0 + 11.0 * u,
                    0.46 * (1. - 0.4 * u),
                )
            })
            .collect(),
        TicketRipStyle::ClassicGlint => (0..13usize)
            .map(|idx| {
                let u = idx as f32 / 12.;
                let deg = 12.0 * u;
                raster_rigid_frame(
                    &raw,
                    &stub_shadow,
                    serial,
                    false,
                    fiber_ink,
                    RIP_STUB_LEFT,
                    RIP_STUB_TOP,
                    stub_w,
                    stub_h,
                    scale,
                    pivot,
                    deg,
                    1.,
                    0.,
                    0.,
                    2.5 + 3.0 * u,
                    5.0 + 7.0 * u,
                    0.46 * (1. - 0.25 * u),
                )
            })
            .collect(),
        TicketRipStyle::PeelAndCurl => (0..24usize)
            .map(|idx| {
                let u = idx as f32 / 23.;
                if idx == 0 {
                    raster_rigid_frame(
                        &raw,
                        &stub_shadow,
                        serial,
                        false,
                        fiber_ink,
                        RIP_STUB_LEFT,
                        RIP_STUB_TOP,
                        stub_w,
                        stub_h,
                        scale,
                        pivot,
                        0.,
                        1.,
                        0.,
                        0.,
                        2.5,
                        5.0,
                        0.46,
                    )
                } else if u <= 0.60 {
                    let (progress, curl, open_deg) = if u <= 0.08 {
                        let pre = u / 0.08;
                        (0.01, 0.16 * pre, 1.5 * pre)
                    } else {
                        let rip = (u - 0.08) / 0.52;
                        let curl =
                            (0.16 + 0.84 * (rip * std::f32::consts::PI * 0.72).sin()).clamp(0., 1.);
                        (rip.max(0.01), curl, 14. * rip + 1.5)
                    };
                    raster_curled_stub_frame(
                        &raw,
                        &stub_shadow,
                        serial,
                        fiber_ink,
                        stub_w,
                        stub_h,
                        scale,
                        progress,
                        curl,
                        open_deg,
                    )
                } else {
                    let u_free = (u - 0.60) / 0.40;
                    let free_t = u_free * 0.82;
                    let sway = (free_t * 9.0).sin() * (-free_t * 2.2).exp();
                    let uncurl = (-free_t * 4.2).exp() * 0.62;
                    let deg = 12. + 12. * u_free + sway * 13.;
                    raster_rigid_frame(
                        &raw,
                        &stub_shadow,
                        serial,
                        false,
                        fiber_ink,
                        RIP_STUB_LEFT,
                        RIP_STUB_TOP,
                        stub_w,
                        stub_h,
                        scale,
                        pivot,
                        deg,
                        1. - uncurl * 0.14,
                        uncurl * 0.08,
                        uncurl,
                        4.0 + 5.0 * u_free,
                        9.0 + 10.0 * u_free,
                        0.42 * (1. - 0.45 * u_free),
                    )
                }
            })
            .collect(),
    };

    let main_frames = main_imgs.len();
    let stub_frames = stub_imgs.len();
    RipHalves {
        main: frames_to_render_image(main_imgs),
        stub: frames_to_render_image(stub_imgs),
        main_frames,
        stub_frames,
    }
}

// A single GPU sample can miss an entire engraved line at book size. Filter
// the finished plate (including stamps and torn edges) in premultiplied alpha
// so transparent pixels don't leave dark fringes on light paper.
fn display_image(mut pixels: RgbaImage, width: u32) -> Arc<gpui::RenderImage> {
    let width = width.clamp(1, pixels.width());
    if width < pixels.width() {
        let height = (pixels.height() as f32 * width as f32 / pixels.width() as f32)
            .round()
            .max(1.) as u32;
        for Rgba([r, g, b, a]) in pixels.pixels_mut() {
            if *a < 255 {
                for channel in [r, g, b] {
                    *channel = ((u16::from(*channel) * u16::from(*a) + 127) / 255) as u8;
                }
            }
        }
        pixels = image::imageops::resize(
            &pixels,
            width,
            height,
            image::imageops::FilterType::Lanczos3,
        );
        for Rgba([r, g, b, a]) in pixels.pixels_mut() {
            if (1..255).contains(a) {
                let alpha = u16::from(*a);
                for channel in [r, g, b] {
                    *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
    }
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(pixels)
    ]))
}

pub(super) fn load(
    path: Option<&Path>,
    serial: usize,
    cinema: bool,
    torn: Option<(&[StampKind], u64)>,
    width: u32,
) -> Arc<gpui::RenderImage> {
    let mut raw = load_raw(path, cinema);
    if let Some((stamps, seed)) = torn {
        apply_stub_stamps(&mut raw, stamps, seed);
        raw = compose_torn(&raw, serial, cinema);
    }
    display_image(raw, width)
}

pub(super) fn path(dir: &Path, serial: usize) -> PathBuf {
    dir.join(format!("stub-{serial}.png"))
}
pub(super) fn save(
    dir: &Path,
    serial: usize,
    cinema: bool,
    art: Option<&artwork::Artwork>,
) -> io::Result<()> {
    let temp = tempfile::NamedTempFile::new_in(dir)?;
    render(cinema, art)
        .save_with_format(temp.path(), image::ImageFormat::Png)
        .map_err(io::Error::other)?;
    temp.as_file().sync_all()?;
    temp.persist(path(dir, serial)).map_err(|err| err.error)?;
    Ok(())
}

#[test]
fn thumbnail_filters_fine_ink_without_transparent_fringes() {
    // A one-pixel line every four pixels should survive even when no
    // destination pixel lands directly on the ink.
    let lines = RgbaImage::from_fn(128, 32, |x, _| {
        if x % 4 == 0 {
            Rgba([220, 180, 100, 255])
        } else {
            Rgba([0; 4])
        }
    });
    let image = display_image(lines, 32);
    assert_eq!(image.size(0).width.0, 32);
    assert_eq!(image.size(0).height.0, 8);
    let row = &image.as_bytes(0).unwrap()[4 * 32 * 4..5 * 32 * 4];
    for pixel in row.as_chunks::<4>().0.iter().skip(4).take(24) {
        for (&actual, expected) in pixel.iter().zip([100, 180, 220, 64]) {
            assert!(actual.abs_diff(expected) <= 4, "{pixel:?}");
        }
    }
}

#[test]
fn printable_plates_preserve_perforations_and_edition() {
    for cinema in [false, true] {
        let image = render(cinema, None);
        assert_eq!(image.get_pixel(1080, 3)[3], 0);
        assert_eq!(image.get_pixel(6, 240)[3], 0);
        assert_eq!(image.get_pixel(600, 240)[3], 255);
        assert_eq!(image.get_pixel(400, 28)[0] > 140, cinema);
        if !cinema {
            // Standard barcode is rendered natively in GPUI rather than baked into the rotated plate.
            assert_eq!(image.get_pixel(1260, 324).0, [11, 23, 38, 255]);
        }
    }
}

#[test]
fn legacy_cached_barcode_is_stripped_without_affecting_other_stub_pixels() {
    let mut image = RgbaImage::from_pixel(1440, 480, Rgba([11, 23, 38, 255]));
    image.put_pixel(1146, 320, Rgba([246, 243, 234, 255]));
    image.put_pixel(1370, 360, Rgba([246, 243, 234, 255]));
    image.put_pixel(1200, 420, Rgba([90, 40, 24, 255]));
    strip_legacy_barcode(&mut image);
    assert_eq!(image.get_pixel(1146, 320).0, [11, 23, 38, 255]);
    assert_eq!(image.get_pixel(1370, 360).0, [11, 23, 38, 255]);
    assert_eq!(image.get_pixel(1200, 420).0, [90, 40, 24, 255]);
}

#[test]
fn standard_plate_fades_to_paper_even_at_the_darkened_bottom() {
    let bytes = [240, 235, 230, 255];
    let poster = Poster {
        bytes: &bytes,
        width: 1,
        height: 1,
        scale: 1.,
        offset: (0., 0.),
    };
    for x in [149.5, 150., 150.5, 539.5, 540.] {
        let edge = colour(x, 220., Some(&poster), false);
        for (actual, expected) in edge.into_iter().zip([11, 23, 38]) {
            assert!(actual.abs_diff(expected) <= 1);
        }
    }
    assert!(colour(445., 220., Some(&poster), false)[0] > 120);
}

#[test]
fn legacy_shading_is_softened_without_touching_the_stub() {
    let mut image = RgbaImage::from_pixel(1440, 480, Rgba([90, 40, 24, 255]));
    soften_legacy(&mut image);
    assert_eq!(image.get_pixel(300, 420).0, [11, 23, 38, 255]);
    assert_eq!(image.get_pixel(1200, 420).0, [90, 40, 24, 255]);
}
