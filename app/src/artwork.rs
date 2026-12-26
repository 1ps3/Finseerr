//! Composable HIK media artwork helpers. HIK owns borderless Lift presentation,
//! hover zoom, bottom-30% tint sampling, focus rings and card sizing.
mod backdrop;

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
}

impl Artwork {
    pub fn release(&self, cx: &mut App) {
        cx.drop_image(self.image.clone(), None);
    }

    /// Run only on the existing background artwork workers.
    pub fn decode(bytes: Vec<u8>, renderer: SvgRenderer) -> Option<Self> {
        let image = Self::decode_image(bytes, renderer)?;
        let bytes = image.as_bytes(0)?;
        let accent = average(bytes);
        Some(Self { image, accent })
    }

    /// Skip full-frame color averaging for large backdrops that never tint cards.
    pub fn decode_backdrop(bytes: Vec<u8>, renderer: SvgRenderer) -> Option<Self> {
        Some(Self {
            image: Self::decode_image(bytes, renderer)?,
            accent: None,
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
    pub(crate) fn tinted_mark(mut self, color: u32) -> Option<Self> {
        let [r, g, b, a] = color.to_be_bytes();
        let size = self.image.size(0);
        let mut pixels = image::RgbaImage::from_raw(
            size.width.0 as u32,
            size.height.0 as u32,
            self.image.as_bytes(0)?.to_vec(),
        )?;
        for pixel in pixels.pixels_mut() {
            // GPUI stores decoded image channels in BGRA order.
            pixel.0 = [
                b,
                g,
                r,
                ((u16::from(pixel.0[3]) * u16::from(a)) / 255) as u8,
            ];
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

pub(crate) fn progress(position: f64, duration: f64) -> Option<f64> {
    (duration.is_finite() && position > 0. && position < duration)
        .then_some(100. * (position / duration))
}

pub(crate) fn blur_caption(choices: &crate::preferences::Choices, art: Option<&Artwork>) -> bool {
    art.is_some() && !choices.hide_wash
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
}
