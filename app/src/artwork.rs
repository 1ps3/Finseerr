//! Composable HIK media artwork helpers. HIK owns borderless Lift presentation,
//! hover zoom, bottom-30% tint sampling, focus rings and card sizing.
mod backdrop;
pub(crate) mod cache;

pub(crate) use backdrop::{
    Backdrop, Scrim, canvas_inner_radius, rail_scrimmed_image, rounded_subrect_corners,
};

use super::*;
use gpui::{DevicePixels, Div, Hsla, ObjectFit, RenderImage, Rgba, Size, SvgRenderer};

pub(crate) const POSTER_HOVER_SCALE: f32 = 1.022;

#[derive(Clone)]
pub(crate) struct Artwork {
    pub image: Arc<RenderImage>,
    pub accent: Option<Hsla>,
    pub bottom_light: bool,
}

impl Artwork {
    pub fn release(&self, cx: &mut App) {
        cx.drop_image(self.image.clone(), None);
    }

    /// Run only on the existing background artwork workers.
    pub fn decode(bytes: Vec<u8>, renderer: SvgRenderer) -> Option<Self> {
        let image = Self::decode_image(bytes, renderer)?;
        let size = image.size(0);
        let bytes = image.as_bytes(0)?;
        let accent = average(bytes);
        let bottom_light = is_bottom_light(bytes, size.width.0 as usize, size.height.0 as usize);
        Some(Self {
            image,
            accent,
            bottom_light,
        })
    }

    /// Skip full-frame color averaging for large backdrops that never tint cards.
    pub fn decode_backdrop(bytes: Vec<u8>, renderer: SvgRenderer) -> Option<Self> {
        Some(Self {
            image: Self::decode_image(bytes, renderer)?,
            accent: None,
            bottom_light: false,
        })
    }

    /// Generate a spoiler-blurred GPU image from decoded BGRA pixels on a worker thread.
    pub fn blurred(&self) -> Option<Arc<RenderImage>> {
        let size = self.image.size(0);
        let w = u32::try_from(size.width.0).ok()?;
        let h = u32::try_from(size.height.0).ok()?;
        let raw = self.image.as_bytes(0)?;
        let pic = image::RgbaImage::from_raw(w, h, raw.to_vec())?;
        let small = image::imageops::thumbnail(&pic, 112, 68);
        let mut blurred = image::imageops::blur(&small, 4.4);
        for px in blurred.pixels_mut() {
            // Subtle dim so the centered eye reveal button and white title pop cleanly.
            px.0[0] = ((u16::from(px.0[0]) * 212) / 255) as u8;
            px.0[1] = ((u16::from(px.0[1]) * 212) / 255) as u8;
            px.0[2] = ((u16::from(px.0[2]) * 212) / 255) as u8;
        }
        Some(Arc::new(RenderImage::new(smallvec::smallvec![
            image::Frame::new(blurred)
        ])))
    }

    /// Generate a subtle gallery monochrome print (88% desaturated, gently toned)
    /// for recessed defeated cards behind the Showdown champion.
    pub fn monochrome(&self) -> Option<Arc<RenderImage>> {
        let size = self.image.size(0);
        let w = u32::try_from(size.width.0).ok()?;
        let h = u32::try_from(size.height.0).ok()?;
        let raw = self.image.as_bytes(0)?;
        if w == 0 || h == 0 || raw.len() != (w as usize) * (h as usize) * 4 {
            return None;
        }
        let mut out = Vec::with_capacity(raw.len());
        for &[b, g, r, a] in raw.as_chunks::<4>().0 {
            let luma =
                (29_u32 * u32::from(b) + 150_u32 * u32::from(g) + 77_u32 * u32::from(r)) >> 8;
            let tone = |c: u8| -> u8 {
                let desat = (u32::from(c) * 12 + luma * 88) / 100;
                ((desat * 78) / 100).min(255) as u8
            };
            out.push(tone(b));
            out.push(tone(g));
            out.push(tone(r));
            out.push(a);
        }
        let pic = image::RgbaImage::from_raw(w, h, out)?;
        Some(Arc::new(RenderImage::new(smallvec::smallvec![
            image::Frame::new(pic)
        ])))
    }

    fn decode_image(bytes: Vec<u8>, _renderer: SvgRenderer) -> Option<Arc<RenderImage>> {
        // Decode a single static frame with strict dimension and allocation limits so
        // untrusted artwork endpoints cannot trigger animated-WebP or decompression OOMs.
        const MAX_ARTWORK_DIMENSION: u32 = 4096;
        const MAX_ARTWORK_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let format = reader.format()?;
        if !matches!(
            format,
            image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP
        ) {
            return None;
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_ARTWORK_DIMENSION);
        limits.max_image_height = Some(MAX_ARTWORK_DIMENSION);
        limits.max_alloc = Some(MAX_ARTWORK_ALLOC_BYTES);
        reader.limits(limits);
        let decoded = reader.decode().ok()?;
        if decoded.width() == 0 || decoded.height() == 0 {
            return None;
        }
        let mut pixels = decoded.to_rgba8();
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(Arc::new(RenderImage::new(smallvec::smallvec![
            image::Frame::new(pixels)
        ])))
    }

    /// Use the transparent network wordmark as a mask in HIK's button ink.
    /// Trims outer padding and Lanczos3-resamples the high-res alpha mask to
    /// 2x HiDPI target pixels so thin strokes stay crisp without GPU mipmaps.
    pub(crate) fn tinted_mark(mut self, color: u32, max_w: u32, max_h: u32) -> Option<Self> {
        let [r, g, b, a] = color.to_be_bytes();
        let size = self.image.size(0);
        let src_w = u32::try_from(size.width.0).ok()?;
        let src_h = u32::try_from(size.height.0).ok()?;
        let raw = self.image.as_bytes(0)?;
        if src_w == 0 || src_h == 0 {
            return None;
        }
        // Extract alpha mask and trim transparent margins so optical sizing reflects real ink.
        let mut min_x = src_w;
        let mut min_y = src_h;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        for y in 0..src_h {
            for x in 0..src_w {
                let alpha = raw[((y * src_w + x) * 4 + 3) as usize];
                if alpha > 2 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        let (crop_x, crop_y, crop_w, crop_h) = if min_x <= max_x && min_y <= max_y {
            (min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)
        } else {
            (0, 0, src_w, src_h)
        };
        let mut mask = image::GrayImage::new(crop_w, crop_h);
        for y in 0..crop_h {
            for x in 0..crop_w {
                let alpha = raw[(((crop_y + y) * src_w + (crop_x + x)) * 4 + 3) as usize];
                mask.put_pixel(x, y, image::Luma([alpha]));
            }
        }
        let scale = (max_w as f32 / crop_w as f32)
            .min(max_h as f32 / crop_h as f32)
            .min(1.0);
        let out_w = ((crop_w as f32 * scale).round() as u32).max(1);
        let out_h = ((crop_h as f32 * scale).round() as u32).max(1);
        let sampled = if out_w != crop_w || out_h != crop_h {
            image::imageops::resize(&mask, out_w, out_h, image::imageops::FilterType::Lanczos3)
        } else {
            mask
        };
        let mut pixels = image::RgbaImage::new(out_w, out_h);
        for (x, y, luma) in sampled.enumerate_pixels() {
            // GPUI stores decoded image channels in BGRA order.
            let alpha = ((u16::from(luma.0[0]) * u16::from(a)) / 255) as u8;
            pixels.put_pixel(x, y, image::Rgba([b, g, r, alpha]));
        }
        self.image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            pixels
        )]));
        Some(self)
    }

    pub fn media(&self, choices: &crate::preferences::Choices) -> CardMedia {
        let media = CardMedia::image(self.image.clone())
            .fit(ObjectFit::Cover)
            .position(0.5, 0.5)
            .radius(px(10.))
            .hover_zoom(POSTER_HOVER_SCALE);
        if choices.hide_wash {
            media.blend_strength(0.)
        } else {
            media.blend(CardBlend::ProgressiveBlur)
        }
    }

    pub fn cast_media(&self) -> CardMedia {
        CardMedia::image(self.image.clone())
            .fit(ObjectFit::Cover)
            .position(0.5, 0.24)
            .radius(px(10.))
            .hover_zoom(POSTER_HOVER_SCALE)
            .blend(CardBlend::Fade)
            .fade(0.10)
    }

    /// Fit the frame to the visible poster, including non-standard ratios.
    pub fn portrait(&self, width: f32, height: f32, contain: bool, _t: &HikTheme) -> Div {
        let (w, h) = if contain {
            contained_size(self.image.size(0), width, height)
        } else {
            (width, height)
        };
        let radius = px(12.);
        let panel = div()
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(radius)
            .overflow_hidden()
            .child(
                img(self.image.clone())
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Cover),
            );
        div()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
    }
}

pub(super) fn cover_bounds(
    bounds: gpui::Bounds<gpui::Pixels>,
    image_size: Size<DevicePixels>,
    anchor: f32,
    scale: f32,
) -> gpui::Bounds<gpui::Pixels> {
    let ratio = image_size.width.0.max(1) as f32 / image_size.height.0.max(1) as f32;
    let scale = scale.max(1.);
    let width = bounds.size.width.max(bounds.size.height * ratio) * scale;
    let height = width / ratio;
    let origin = bounds.origin
        + gpui::point(
            (bounds.size.width - width) * 0.5,
            (bounds.size.height - height) * anchor,
        );
    gpui::Bounds::new(origin, gpui::size(width, height))
}

pub(crate) fn contained_size(
    image_size: Size<DevicePixels>,
    width: f32,
    height: f32,
) -> (f32, f32) {
    let ratio = image_size.width.0.max(1) as f32 / image_size.height.0.max(1) as f32;
    (
        width.min(height * ratio),
        height.min(width / ratio.max(f32::EPSILON)),
    )
}

/// RenderImage stores straight-alpha BGRA. Keep the hue of the whole poster
/// while lifting near-black means enough for the rim to remain visible.
fn average(bytes: &[u8]) -> Option<Hsla> {
    let mut sum = [0_u64; 3];
    let mut alpha = 0_u64;
    for &[b, g, r, a] in bytes.as_chunks::<4>().0 {
        let weight = u64::from(a);
        sum[0] += u64::from(r) * weight;
        sum[1] += u64::from(g) * weight;
        sum[2] += u64::from(b) * weight;
        alpha += weight;
    }
    if alpha == 0 {
        return None;
    }
    let [r, g, b] = sum.map(|value| value as f32 / (alpha * 255) as f32);
    let mut color = Hsla::from(Rgba { r, g, b, a: 1. });
    color.l = color.l.clamp(0.4, 0.72);
    Some(color)
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// True when the poster's bottom edge is light enough that dark ink provides
/// much better legibility than white ink over an un-darkened blurred footer.
fn is_bottom_light(bytes: &[u8], width: usize, height: usize) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let rows = (height / 16).max(1);
    let start = (height - rows).saturating_mul(width).saturating_mul(4);
    let Some(strip) = bytes.get(start..) else {
        return false;
    };
    let mut lum_sum = 0.0_f64;
    let mut alpha_sum = 0.0_f64;
    for &[b, g, r, a] in strip.as_chunks::<4>().0 {
        if a == 0 {
            continue;
        }
        let w = f64::from(a) / 255.0;
        let lum = 0.2126 * f64::from(srgb_to_linear(f32::from(r) / 255.0))
            + 0.7152 * f64::from(srgb_to_linear(f32::from(g) / 255.0))
            + 0.0722 * f64::from(srgb_to_linear(f32::from(b) / 255.0));
        lum_sum += lum * w;
        alpha_sum += w;
    }
    alpha_sum > 0.0 && (lum_sum / alpha_sum) >= 0.34
}

pub(crate) fn progress(position: f64, duration: f64) -> Option<f64> {
    (duration.is_finite() && position > 0. && position < duration)
        .then_some(100. * (position / duration))
}

#[derive(Clone, Copy)]
pub(crate) struct CaptionColors {
    pub title: Hsla,
    pub meta: Hsla,
    pub light_surface: bool,
}

pub(crate) fn caption_colors(
    choices: &crate::preferences::Choices,
    art: Option<&Artwork>,
    t: &HikTheme,
) -> CaptionColors {
    if let Some(art) = art.filter(|_| !choices.hide_wash) {
        if art.bottom_light {
            CaptionColors {
                title: gpui::rgba(0x111216f0).into(),
                meta: gpui::rgba(0x111216b8).into(),
                light_surface: true,
            }
        } else {
            CaptionColors {
                title: gpui::white(),
                meta: gpui::white().opacity(0.84),
                light_surface: false,
            }
        }
    } else {
        CaptionColors {
            title: t.text_primary,
            meta: t.text_secondary,
            light_surface: t.id.is_light(),
        }
    }
}

/// Finish a full-frame borderless media card with HIK's native weighted colour
/// sampling, optional hover glow accent and watch progress pill.
pub(crate) fn finish_card(
    choices: &crate::preferences::Choices,
    mut card: HikInteractiveCard,
    art: Option<&Artwork>,
    id: &str,
    mut label: String,
    percent: Option<f64>,
) -> HikInteractiveCard {
    if let Some(color) = art.and_then(|a| a.accent) {
        card = card.glow_accent(color);
    }
    if let Some(percent) = percent.filter(|_| !choices.hide_progress) {
        let pill = HikProgressBar::new(format!("{id}-progress"), format!("{label} progress"))
            .value(percent)
            .active(false);
        label = format!("{label} · {percent:.0}% watched");
        card = card.overlay(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                .bottom(px(7.))
                .child(pill),
        );
    }
    card.border(false)
        .tint(if choices.hide_wash {
            CardTint::Off
        } else {
            CardTint::Auto
        })
        .sampling(CardSampling::Weighted)
        .aria_label(label)
}

/// Finish a borderless actor/cast card using the selected theme's card surface
/// and accent glow rather than photo-sampled tinting.
pub(crate) fn finish_actor_card(
    card: HikInteractiveCard,
    label: String,
    t: &HikTheme,
) -> HikInteractiveCard {
    card.border(false)
        .tint(CardTint::Off)
        .glow_accent(t.slider_accent)
        .aria_label(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn poster_accent_uses_the_whole_visible_bgra_frame() {
        let color = average(&[0, 0, 255, 255, 255, 0, 0, 255, 0, 255, 0, 0]).unwrap();
        let rgb = color.to_rgb();
        assert!((rgb.r - rgb.b).abs() < 0.001 && rgb.g < 0.001);
        assert!(average(&[255, 255, 255, 0]).is_none());
        assert!(average(&[0, 0, 255, 255]).unwrap().to_rgb().r > 0.99);
    }

    #[test]
    fn only_partial_playback_has_a_progress_pill() {
        assert_eq!(progress(20., 80.), Some(25.));
        for (position, duration) in [(0., 60.), (60., 60.), (10., 0.), (1., f64::INFINITY)] {
            assert_eq!(progress(position, duration), None);
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn borderless_media_card_uses_hik_layout_and_preserves_target_bounds(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Poster(Artwork, crate::preferences::Choices);
        impl Render for Poster {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let layout = CardMediaLayout::new(160. / 240.).footer_space(px(56.));
                let card = HikInteractiveCard::new("sample-card", px(160.))
                    .media_with_layout(self.0.media(&self.1), layout)
                    .footer(div().child("Sample"))
                    .on_click(|_, _, _| {});
                div().size_full().child(finish_card(
                    &self.1,
                    card,
                    Some(&self.0),
                    "sample-card",
                    "Sample".into(),
                    Some(40.),
                ))
            }
        }
        cx.update(|app| {
            hik_gpui::init(app, Default::default());
            HikUiState::set_reduced_motion(app, false);
            app.global_mut::<HikUiState>().os_reduced_motion = false;
        });
        let (_, cx) = cx.add_window_view(|_, _| {
            Poster(
                Artwork {
                    image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                        image::RgbaImage::new(160, 240)
                    )])),
                    accent: None,
                    bottom_light: false,
                },
                crate::preferences::Choices::default(),
            )
        });
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.update(|w, app| w.draw(app).clear(app));
        let bounds = cx.debug_bounds("sample-card").unwrap();
        assert_eq!(bounds.size.width, px(160.));
        assert_eq!(bounds.size.height, px(296.));
    }

    #[test]
    fn contained_size_preserves_poster_ratio_inside_stage() {
        let (poster_w, poster_h) =
            contained_size(size(DevicePixels(400), DevicePixels(600)), 162., 232.);
        assert!(poster_w > 150. && (poster_h - 232.).abs() < 1e-3);
    }

    #[test]
    fn bottom_luminance_picks_dark_ink_on_bright_posters_and_white_on_dark() {
        let solid = |b: u8, g: u8, r: u8, a: u8| {
            let mut buf = Vec::with_capacity(16 * 16 * 4);
            for _ in 0..(16 * 16) {
                buf.extend_from_slice(&[b, g, r, a]);
            }
            buf
        };
        assert!(is_bottom_light(&solid(255, 255, 255, 255), 16, 16));
        assert!(is_bottom_light(&solid(185, 205, 215, 255), 16, 16));
        assert!(!is_bottom_light(&solid(54, 62, 70, 255), 16, 16));
        assert!(!is_bottom_light(&solid(0, 0, 0, 255), 16, 16));
        assert!(!is_bottom_light(&solid(255, 255, 255, 0), 16, 16));

        // Dark top with a pure white bottom strip must still read as light-bottomed.
        let mut split = solid(10, 10, 10, 255);
        for px in split[15 * 16 * 4..].as_chunks_mut::<4>().0 {
            *px = [255, 255, 255, 255];
        }
        assert!(is_bottom_light(&split, 16, 16));

        let theme = hik_gpui::tokens::theme_tokens(hik_gpui::tokens::ThemeId::Obsidian);
        let choices = crate::preferences::Choices::default();
        let make_art = |bottom_light| Artwork {
            image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                image::RgbaImage::new(2, 2)
            )])),
            accent: None,
            bottom_light,
        };
        let light = caption_colors(&choices, Some(&make_art(true)), &theme);
        assert!(light.light_surface && light.title.l < 0.2);
        let dark = caption_colors(&choices, Some(&make_art(false)), &theme);
        assert!(!dark.light_surface && dark.title.l > 0.9);
        let mut plain_choices = choices;
        plain_choices.hide_wash = true;
        let plain = caption_colors(&plain_choices, Some(&make_art(true)), &theme);
        assert_eq!(plain.light_surface, theme.id.is_light());
        assert_eq!(plain.title, theme.text_primary);
    }

    #[test]
    fn monochrome_desaturates_and_preserves_bgra_layout() {
        // Pure red in BGRA is [0, 0, 255, 255].
        let raw = image::RgbaImage::from_raw(2, 2, [0, 0, 255, 255].repeat(4)).unwrap();
        let art = Artwork {
            image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                raw
            )])),
            accent: None,
            bottom_light: false,
        };
        let mono = art.monochrome().unwrap();
        let px = mono.as_bytes(0).unwrap();
        let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
        assert_eq!(a, 255);
        // Almost neutral gray (small red tint remaining from 12% color preservation) and toned down.
        assert!(r > b && (r - b) <= 28);
        assert_eq!(b, g);
        assert!(r < 90);
    }
}
