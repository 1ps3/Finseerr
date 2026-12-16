//! One cached background per issued ticket. Text remains native GPUI text
//! so that it stays sharp as the book is resized.
use super::*;
use image::{Rgba, RgbaImage};

const INK: [u8; 3] = [9, 30, 32];
const GOLD: [u8; 3] = [225, 189, 120];
const STRENGTH: f32 = 0.40;
const SCALE: f32 = 2.;
type Colour = [u8; 3];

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

fn render(serial: usize, cinema: bool, art: Option<&artwork::Artwork>) -> RgbaImage {
    let poster = art.and_then(|a| Poster::new(a, cinema));
    let mut image = Plate(RgbaImage::from_fn(1440, 480, |i, j| {
        let x = i as f32 / SCALE;
        let y = j as f32 / SCALE;
        let dx = x.min(720. - x);
        let dy = y.min(240. - y);
        let hole = dx * dx + (y - 120.).powi(2) < 169.
            || (x - 540.).powi(2) + dy * dy < 121.
            || (12. - dx).max(0.).powi(2) + (12. - dy).max(0.).powi(2) > 144.;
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
        for i in 0..29 {
            let x = 573. + 4. * i as f32;
            let wide = (serial.rotate_left(i) % 7) < 3;
            image.line(
                (x, 144.),
                (x, 180.),
                if wide { 2.8 } else { 1. },
                [246, 243, 234],
            );
        }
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

pub(super) fn load(path: &Path, serial: usize, cinema: bool) -> Arc<gpui::RenderImage> {
    let mut pixels = image::open(path)
        .ok()
        .filter(|i| i.width() == 1440 && i.height() == 480)
        .map(|i| i.into_rgba8())
        .unwrap_or_else(|| render(serial, cinema, None));
    if !cinema {
        soften_legacy(&mut pixels);
    }
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(pixels)
    ]))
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
    let temp = dir.join("plate.tmp");
    render(serial, cinema, art)
        .save_with_format(&temp, image::ImageFormat::Png)
        .map_err(io::Error::other)?;
    fs::rename(temp, path(dir, serial))
}

#[test]
fn printable_plates_preserve_perforations_and_edition() {
    for cinema in [false, true] {
        let image = render(427, cinema, None);
        assert_eq!(image.get_pixel(1080, 3)[3], 0);
        assert_eq!(image.get_pixel(6, 240)[3], 0);
        assert_eq!(image.get_pixel(600, 240)[3], 255);
        assert_eq!(image.get_pixel(400, 28)[0] > 140, cinema);
    }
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
