//! Gold foil, starlight and reflected light on the printed ticket.
use super::{
    TicketFace, piece_at,
    plate::{self, Piece},
};
use gpui::{
    Bounds, Hsla, PathBuilder, RenderImage, Window, fill, linear_color_stop, linear_gradient,
    point, px, rgb, size,
};
use std::{
    f32::consts::TAU,
    sync::{Arc, OnceLock},
};

const SOURCE: &[u8] = include_bytes!("../../../artwork/tickets/starlight.png");
const LEVELS: usize = 16;
static ART: OnceLock<[Arc<RenderImage>; 4]> = OnceLock::new();

#[derive(Clone, Copy)]
enum Sprite {
    Glint,
    Dust,
    Flare,
    Cluster,
}

/// Called on the ticket artwork worker. Convert the four black-backed Nano Banana
/// textures to straight-alpha BGRA once. GPUI can reuse the same opacity frames
/// on every ticket without decoding, filtering or uploading a new image each tick.
pub(super) fn prepare() {
    ART.get_or_init(|| {
        let sheet = image::load_from_memory(SOURCE)
            .expect("bundled starlight sheet")
            .into_rgb8();
        let side = sheet.width() / 2;
        std::array::from_fn(|index| {
            let x = (index % 2) as u32 * side;
            let y = (index / 2) as u32 * side;
            let tile = image::imageops::crop_imm(&sheet, x, y, side, side);
            let pixels =
                image::imageops::resize(&*tile, 96, 96, image::imageops::FilterType::Lanczos3);
            let dust = index == Sprite::Dust as usize;
            let mut ink = image::RgbaImage::new(96, 96);
            for (to, from) in ink.pixels_mut().zip(pixels.pixels()) {
                let [r, g, b] = from.0;
                let peak = r.max(g).max(b);
                if peak <= 4 {
                    continue;
                }
                // Lift the fine rays and soften their amber cast where the
                // black background becomes transparent on dark poster art.
                let component = |v: u8| 255 - (u16::from(peak - v) * 180 / u16::from(peak)) as u8;
                let alpha = (peak - 4).saturating_mul(if dust { 5 } else { 3 });
                *to = image::Rgba([component(b), component(g), component(r), alpha]);
            }
            let frames: Vec<_> = (1..=LEVELS)
                .map(|step| {
                    let mut frame = ink.clone();
                    for p in frame.pixels_mut() {
                        p[3] = (usize::from(p[3]) * step / LEVELS) as u8;
                    }
                    image::Frame::new(frame)
                })
                .collect();
            Arc::new(RenderImage::new(frames))
        })
    });
}

fn bell(distance: f32, width: f32) -> f32 {
    (-0.5 * (distance / width).powi(2)).exp()
}

const SLOPE: f32 = 0.34;
const PERIOD: f32 = 5.5;

#[derive(Clone, Copy)]
pub(super) struct Starlight {
    time: f32,
    sweep: Option<f32>,
}

impl Starlight {
    pub(super) fn new(serial: usize, elapsed: f32) -> Self {
        // A stationary print keeps its foil and a few glints without a frozen beam.
        let moving = elapsed.is_finite() && elapsed > 0.;
        let time = if moving {
            elapsed + (serial % 9) as f32 * 0.73
        } else {
            0.
        };
        Self {
            time,
            sweep: moving.then(|| (time / PERIOD).fract() * 1010. - 138.),
        }
    }

    fn reflection(self, x: f32, y: f32, width: f32) -> f32 {
        self.sweep
            .map_or(0., |line| bell(x + SLOPE * (y - 45.) - line, width))
    }

    pub(super) fn foil(self, x: f32) -> Hsla {
        // Sample the warm and pale bands at the printed position. Only the ink
        // on GOLDEN EDITION picks up the sharp white reflection.
        let band = (0.5 + 0.5 * ((x - 178.) * 0.105).cos()).powi(2);
        let glint = self.reflection(x, 45., 13.);
        let green = 0.73 + 0.20 * band;
        let blue = 0.24 + 0.38 * band;
        gpui::Rgba {
            r: 1.,
            g: green + (1. - green) * glint,
            b: blue + (0.94 - blue) * glint,
            a: 1.,
        }
        .into()
    }

    pub(super) fn paint(self, face: TicketFace, only: Option<Piece>, w: &mut Window) {
        // Stagger the highlights around the perimeter, clear of the title and date.
        // Each entry is the centre, peak radius and position in the twinkle cycle.
        const SITES: [(f32, f32, f32, f32); 9] = [
            (88., 64., 24., 0.),
            (447., 163., 25., 4.),
            (473., 47., 16., 6.),
            (51., 171., 18., 2.),
            (683., 75., 16., 1.),
            (567., 182., 14., 7.),
            (377., 34., 12., 3.),
            (103., 207., 13., 8.),
            (493., 116., 12., 5.),
        ];
        for (i, (x, y, r, order)) in SITES.into_iter().enumerate() {
            let piece = piece_at(x);
            if only.is_some_and(|p| p != piece) {
                continue;
            }
            let phase = i as f32 * 0.383 + self.time / (4.3 + 1.1 * plate::hash01(31, i as u32));
            let beat = |delay: f32| {
                let distance = (self.time / 0.86 - order - delay + 4.5).rem_euclid(9.) - 4.5;
                bell(distance, 0.48)
            };
            let hit = self.reflection(x, y, 50.);
            let power = (0.96 * beat(0.) + 0.52 * wave(phase) + 0.32 * hit).min(1.32);
            let stub = piece == Piece::Stub;
            let center = face.at(piece, x, y);
            let sprite = if i < 4 {
                Sprite::Cluster
            } else if stub {
                Sprite::Flare
            } else {
                Sprite::Glint
            };
            let radius = r * (0.42 + 0.67 * power) * face.scale;
            paint_sprite(
                w,
                Sprite::Dust,
                center,
                face.scale * (if stub { 24. } else { 44.0_f32 }).min(y.min(240. - y) - 3.),
                0.40 + 0.45 * power + 0.23 * hit,
            );
            paint_sprite(w, sprite, center, radius * 1.55, 0.12 + power);
            let companion = face.at(piece, x + if stub { -11. } else { 14. }, y - 10.);
            paint_sprite(
                w,
                Sprite::Glint,
                companion,
                r * 0.72 * face.scale,
                0.8 * beat(0.3),
            );
            // Tiny stationary flecks sparkle independently of the large highlights.
            for j in 0..17 {
                let seed = (i * 17 + j) as u32;
                let dx = (plate::hash01(seed, 1) - 0.5) * 68.;
                let dy = -dx * 0.49 + (plate::hash01(seed, 2) + plate::hash01(seed, 3) - 1.) * 27.;
                let (u, v) = (x + dx, y + dy);
                if !(19. ..=220.).contains(&v)
                    || !(34. ..=695.).contains(&u)
                    || (518. ..565.).contains(&u)
                    || (585. ..675.).contains(&u)
                    || ((112. ..430.).contains(&u) && v > 174.)
                    || ((144. ..397.).contains(&u) && v < 65.)
                {
                    continue;
                }
                let pulse = wave(phase * 1.67 + plate::hash01(seed, 5));
                let alpha = (0.14 + 0.25 * power + 0.66 * pulse + 0.23 * hit).min(0.95);
                let d = px(((1.1 + 1.8 * pulse) * face.scale).max(1. / w.scale_factor()));
                let origin = face.at(piece, u, v) - point(d * 0.5, d * 0.5);
                let color = if j % 3 == 0 {
                    gpui::white()
                } else {
                    rgb(0xffdb83).into()
                };
                w.paint_quad(
                    fill(Bounds::new(origin, size(d, d)), color.opacity(alpha))
                        .corner_radii(d * 0.5),
                );
            }
        }
        if let Some(line) = self.sweep {
            for piece in [Piece::Main, Piece::Stub] {
                if only.is_none_or(|p| p == piece) {
                    paint_sweep(w, face, piece, line);
                }
            }
            for (x, y) in [
                (28., 27.),
                (73., 219.),
                (190., 14.),
                (145., 45.),
                (271., 226.),
                (401., 45.),
                (474., 214.),
                (510., 25.),
                (567., 27.),
                (620., 226.),
                (693., 47.),
            ] {
                let piece = piece_at(x);
                if only.is_some_and(|p| p != piece) {
                    continue;
                }
                let light = self.reflection(x, y, 34.);
                paint_sprite(
                    w,
                    Sprite::Flare,
                    face.at(piece, x, y),
                    (13. + 18. * light) * face.scale,
                    0.93 * light,
                );
            }
        }
    }
}

fn wave(phase: f32) -> f32 {
    (0.5 + 0.5 * (TAU * phase).cos()).powi(5)
}

#[test]
fn foil_catches_the_sweep_and_still_gold_has_no_moving_beam() {
    let still = Starlight::new(9, 0.);
    let at_title = Starlight::new(9, PERIOD * (270. + 138.) / 1010.);
    let at_stub = Starlight::new(9, PERIOD * (628. + 138.) / 1010.);
    assert!(still.sweep.is_none());
    assert_ne!(still.foil(178.), still.foil(208.));
    assert!(at_title.foil(270.).l > still.foil(270.).l);
    assert!(at_title.reflection(270., 45., 34.) > 0.99);
    assert!(at_title.reflection(628., 45., 34.) < 0.01);
    assert!(at_stub.reflection(628., 45., 34.) > 0.99);
    assert!(at_title.reflection(270., 226., 34.) < 0.25);
}

#[test]
fn generated_textures_have_clear_edges_and_fade_without_black_boxes() {
    prepare();
    for tile in ART.get().unwrap() {
        let dim = tile.as_bytes(0).unwrap();
        let bright = tile.as_bytes(LEVELS - 1).unwrap();
        let width = tile.size(0).width.0 as usize;
        let mut peak = 0;
        for (i, pixel) in bright.as_chunks::<4>().0.iter().enumerate() {
            if i % width == 0 || i % width == width - 1 || i < width || i >= width * (width - 1) {
                assert_eq!(pixel[3], 0);
            }
            peak = peak.max(pixel[3]);
            assert!(dim[4 * i + 3] <= pixel[3] / LEVELS as u8);
        }
        assert!(peak > 100);
    }
}

fn paint_sprite(
    w: &mut Window,
    sprite: Sprite,
    center: gpui::Point<gpui::Pixels>,
    radius: f32,
    alpha: f32,
) {
    let level = (alpha.clamp(0., 1.) * LEVELS as f32).round() as usize;
    if level == 0 {
        return;
    }
    let Some(art) = ART.get() else {
        return;
    };
    let r = px(radius);
    let bounds = Bounds::new(center - point(r, r), size(r * 2., r * 2.));
    let _ = w.paint_image(
        bounds,
        bounds,
        Default::default(),
        art[sprite as usize].clone(),
        level - 1,
        false,
    );
    // A very small sprite can be sampled on either side of its white centre.
    // Keep that point of light visible at low DPI and on the narrow rail.
    if !matches!(sprite, Sprite::Dust) && alpha > 0.30 {
        let d = px((radius * 0.086).max(1. / w.scale_factor()));
        let origin = center - point(d * 0.5, d * 0.5);
        w.paint_quad(
            fill(
                Bounds::new(origin, size(d, d)),
                gpui::white().opacity(alpha.min(1.)),
            )
            .corner_radii(d * 0.5),
        );
    }
}

/// The same diagonal crosses the two independently angled pieces. Split the
/// inner frame at the reflection so each half needs just one two-stop gradient.
fn paint_sweep(w: &mut Window, face: TicketFace, piece: Piece, line: f32) {
    let outline: &[(f32, f32)] = match piece {
        Piece::Main => &[
            (16., 14.),
            (524., 14.),
            (524., 87.),
            (508., 120.),
            (524., 153.),
            (524., 226.),
            (16., 226.),
            (16., 154.),
            (32., 120.),
            (16., 87.),
        ],
        Piece::Stub => &[
            (575., 14.),
            (685., 14.),
            (702., 32.),
            (702., 92.),
            (687., 120.),
            (702., 146.),
            (702., 208.),
            (685., 226.),
            (575., 226.),
            (556., 208.),
            (556., 32.),
        ],
    };
    let distance = |(x, y)| x + (y - 45.) * SLOPE - line;
    let angle = SLOPE.atan() + face.pose.map_or(0., |p| p.angle(piece));
    let (sin, cos) = angle.sin_cos();
    let center = face.at(piece, line, 45.);
    let tint = Hsla::from(rgb(0xffdf91));
    for sign in [-1., 1.] {
        let mut path = PathBuilder::fill();
        let mut points = smallvec::SmallVec::<[_; 16]>::new();
        let mut prev = outline[outline.len() - 1];
        for &next in outline {
            let a = sign * distance(prev);
            let b = sign * distance(next);
            if (a < 0.) != (b < 0.) {
                let t = a / (a - b);
                points.push(face.at(
                    piece,
                    prev.0 + t * (next.0 - prev.0),
                    prev.1 + t * (next.1 - prev.1),
                ));
            }
            if b >= 0. {
                points.push(face.at(piece, next.0, next.1));
            }
            prev = next;
        }
        if points.len() < 3 {
            continue;
        }
        let mut lo = points[0];
        let mut hi = lo;
        path.move_to(lo);
        for &p in &points[1..] {
            lo.x = lo.x.min(p.x);
            lo.y = lo.y.min(p.y);
            hi.x = hi.x.max(p.x);
            hi.y = hi.y.max(p.y);
            path.line_to(p);
        }
        path.close();
        // GPUI measures gradient stops across the path's projected bounding box.
        let extent = cos.abs() * (hi.x - lo.x).as_f32() + sin.abs() * (hi.y - lo.y).as_f32();
        if extent < 0.1 {
            continue;
        }
        let delta = center - (lo + hi) * 0.5;
        let peak = 0.5 + sign * (delta.x.as_f32() * cos + delta.y.as_f32() * sin) / extent;
        let end = peak + 105. * face.scale / extent;
        if end > 0.
            && let Ok(path) = path.build()
        {
            w.paint_path(
                path,
                linear_gradient(
                    90. + angle.to_degrees() + if sign < 0. { 180. } else { 0. },
                    linear_color_stop(tint.opacity(0.21), peak),
                    linear_color_stop(tint.opacity(0.), end),
                ),
            );
        }
    }
    let (left, right) = if piece == Piece::Main {
        (19., 520.)
    } else {
        (578., 684.)
    };
    for y in [14., 226.] {
        let x = line - (y - 45.) * SLOPE;
        if x >= left && x <= right {
            for end in [left.max(x - 78.), right.min(x + 78.)] {
                if (x - end).abs() < 1. {
                    continue;
                }
                let mut edge = PathBuilder::stroke(px((1.8 * face.scale).max(1.)));
                edge.move_to(face.at(piece, x, y));
                edge.line_to(face.at(piece, end, y));
                if let Ok(path) = edge.build() {
                    w.paint_path(
                        path,
                        linear_gradient(
                            if end < x { 270. } else { 90. },
                            linear_color_stop(Hsla::from(rgb(0xfff5bb)).opacity(0.9), 0.),
                            linear_color_stop(tint.opacity(0.), 1.),
                        ),
                    );
                }
            }
            paint_sprite(
                w,
                Sprite::Glint,
                face.at(piece, x, y),
                face.scale * 15.,
                0.98,
            );
        }
    }
}
