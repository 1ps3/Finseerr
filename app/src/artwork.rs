//! One texture per poster, independent of the current window size. HIK Lift
//! owns the card, focus ring, hover animation and footer.
mod backdrop;

pub(crate) use backdrop::{Backdrop, Scrim, canvas_inner_radius};

use super::*;
use gpui::{
    Bounds, BoxShadow, DevicePixels, Div, Hsla, Pixels, RenderImage, Rgba, Size, SvgRenderer,
};
use hik_gpui::motion::{MotionFrame, MotionSpec, Tween};
use std::time::Instant;

const POSTER_ZOOM_KEY: &str = "finseerr-poster-zoom";
const POSTER_HOVER_SCALE: f32 = 1.045;
const SIDEBAR_HALO_KEY: &str = "finseerr-sidebar-halo";
const SIDEBAR_STAGE_HEIGHT: f32 = 254.;
const SIDEBAR_PAD_TOP: f32 = 14.;
const SIDEBAR_PAD_BOTTOM: f32 = 8.;
const SIDEBAR_POSTER_WIDTH: f32 = 162.;
const SIDEBAR_POSTER_HEIGHT: f32 = 232.;
const SIDEBAR_INNER_BLUR: f32 = 3.5;
const SIDEBAR_INNER_SPREAD: f32 = 1.;
const SIDEBAR_OUTER_OFFSET_Y: f32 = 2.;
const SIDEBAR_OUTER_BLUR: f32 = 6.;
const SIDEBAR_OUTER_SPREAD: f32 = 0.5;

#[derive(Clone)]
pub(crate) struct Artwork {
    pub image: Arc<RenderImage>,
    pub accent: Option<Hsla>,
    lower: Option<Hsla>,
}

impl Artwork {
    pub fn release(&self, cx: &mut App) {
        cx.drop_image(self.image.clone(), None);
    }

    /// Run only on the existing background artwork workers.
    pub fn decode(bytes: Vec<u8>, renderer: SvgRenderer) -> Option<Self> {
        let kind = match image::guess_format(&bytes).ok()? {
            image::ImageFormat::Jpeg => ImageFormat::Jpeg,
            image::ImageFormat::Png => ImageFormat::Png,
            image::ImageFormat::WebP => ImageFormat::Webp,
            _ => return None,
        };
        let image = Image::from_bytes(kind, bytes)
            .to_image_data(renderer)
            .ok()?;
        let bytes = image.as_bytes(0)?;
        let accent = average(bytes);
        let size = image.size(0);
        let row = (size.height.0 as usize * 7 / 10) * size.width.0 as usize * 4;
        let lower = average(&bytes[row..]);
        Some(Self {
            image,
            accent,
            lower,
        })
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

    pub fn media(&self) -> CardMedia {
        self.fitted(0.5)
    }

    pub fn cast_media(&self) -> CardMedia {
        self.fitted(0.24)
    }

    fn fitted(&self, anchor: f32) -> CardMedia {
        // HIK's pre-fitted image cache is keyed by the target dimensions.
        // Paint the same decoded texture into its media slot during a resize,
        // applying slight hover zoom driven by HIK's `media_zoom` motion token.
        CardMedia::element(ZoomPoster {
            image: self.image.clone(),
            anchor,
            radius: px(9.),
        })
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
            .child(ZoomPoster {
                image: self.image.clone(),
                anchor: 0.5,
                radius,
            });
        div()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
    }

    pub fn sidebar(&self, t: &HikTheme) -> Div {
        div()
            .w_full()
            .h(px(SIDEBAR_STAGE_HEIGHT))
            .flex_none()
            .pt(px(SIDEBAR_PAD_TOP))
            .pb(px(SIDEBAR_PAD_BOTTOM))
            .flex()
            .justify_center()
            .child(SidebarPoster {
                image: self.image.clone(),
                accent: self.accent,
                width: SIDEBAR_POSTER_WIDTH,
                height: SIDEBAR_POSTER_HEIGHT,
                light: t.id.is_light(),
            })
    }
}

struct HoverMotion {
    hovered: bool,
    progress: Tween<f32>,
}

impl HoverMotion {
    fn new(spec: MotionSpec) -> Self {
        Self {
            hovered: false,
            progress: Tween::settled_spec(0., spec),
        }
    }

    fn set_hovered(&mut self, hovered: bool) -> bool {
        if self.hovered == hovered {
            return false;
        }
        self.hovered = hovered;
        true
    }

    fn cancel(&mut self) {
        self.hovered = false;
    }

    fn sample(&mut self, spec: MotionSpec, reduced_motion: bool, now: Instant) -> (f32, bool) {
        let target = if self.hovered { 1. } else { 0. };
        self.progress
            .retarget_spec(target, spec, reduced_motion, now);
        let value = self.progress.sample(now).clamp(0., 1.);
        let running = !reduced_motion && self.progress.is_running(now);
        (value, running)
    }

    fn zoom_scale(&mut self, spec: MotionSpec, reduced_motion: bool, now: Instant) -> (f32, bool) {
        if reduced_motion {
            self.progress.snap(0.);
            return (1., false);
        }
        let (t, running) = self.sample(spec, false, now);
        (1. + (POSTER_HOVER_SCALE - 1.) * t, running)
    }
}

// Keep the observer and image in one keyed subtree. HIK can mount the
// media and overlay under different element paths.
#[derive(gpui::IntoElement)]
struct ZoomPoster {
    image: Arc<RenderImage>,
    anchor: f32,
    radius: Pixels,
}
impl RenderOnce for ZoomPoster {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let ui = HikUiState::snapshot(cx);
        let spec = ui.motion.media_zoom;
        let state = window.use_keyed_state(POSTER_ZOOM_KEY, cx, |_, _| HoverMotion::new(spec));
        let active = window.is_window_active();
        let (scale, running) = state.update(cx, |s, _| {
            if !active {
                s.cancel();
            }
            s.zoom_scale(spec, ui.reduced_motion, Instant::now())
        });
        div()
            .id("finseerr-poster-hover")
            .size_full()
            .when(cfg!(test) && scale > 1., |el| {
                el.debug_selector(|| "poster-zoomed".into())
            })
            .on_hover(move |hovered, w, cx| {
                if state.update(cx, |s, _| s.set_hovered(*hovered)) {
                    w.refresh();
                }
            })
            .child(
                gpui::canvas(
                    move |bounds, w, _| {
                        let mut frame = MotionFrame::new();
                        frame.track(
                            running && !bounds.intersect(&w.content_mask().bounds).is_empty(),
                        );
                        frame.finish(w);
                    },
                    move |bounds, _, w, _| {
                        let fitted = cover_bounds(bounds, self.image.size(0), self.anchor, scale);
                        let _ = w.paint_image(
                            bounds,
                            fitted,
                            gpui::Corners::all(self.radius),
                            self.image,
                            0,
                            false,
                        );
                    },
                )
                .size_full(),
            )
    }
}

#[derive(gpui::IntoElement)]
struct SidebarPoster {
    image: Arc<RenderImage>,
    accent: Option<Hsla>,
    width: f32,
    height: f32,
    light: bool,
}

impl RenderOnce for SidebarPoster {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let ui = HikUiState::snapshot(cx);
        let spec = ui.motion.card_shadow;
        let state = window.use_keyed_state(SIDEBAR_HALO_KEY, cx, |_, _| HoverMotion::new(spec));
        let active = window.is_window_active();
        let now = Instant::now();
        let (hover_t, running) = state.update(cx, |s, _| {
            if !active {
                s.cancel();
            }
            s.sample(spec, ui.reduced_motion, now)
        });
        let mut frame = MotionFrame::new();
        frame.track(running);
        frame.finish(window);

        let (w, h) = contained_size(self.image.size(0), self.width, self.height);
        let radius = px(12.);
        let panel = div()
            .id("sidebar-edge")
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(radius)
            .on_hover(move |hovered, _, cx| {
                state.update(cx, |s, cx| {
                    if s.set_hovered(*hovered) {
                        cx.notify();
                    }
                });
            })
            .when_some(self.accent, |el, tone| {
                el.shadow(sidebar_halo_shadows(tone, self.light, hover_t))
            })
            .child(ZoomPoster {
                image: self.image,
                anchor: 0.5,
                radius,
            })
            .when_some(self.accent, |el, tone| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(radius)
                        .border_1()
                        .border_color(sidebar_rim_color(tone, self.light, hover_t)),
                )
            });
        div()
            .w(px(self.width))
            .h(px(self.height))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
    }
}

pub(super) fn cover_bounds(
    bounds: Bounds<Pixels>,
    image_size: Size<DevicePixels>,
    anchor: f32,
    scale: f32,
) -> Bounds<Pixels> {
    let ratio = image_size.width.0.max(1) as f32 / image_size.height.0.max(1) as f32;
    let scale = scale.max(1.);
    let width = bounds.size.width.max(bounds.size.height * ratio) * scale;
    let height = width / ratio;
    let origin = bounds.origin
        + gpui::point(
            (bounds.size.width - width) * 0.5,
            (bounds.size.height - height) * anchor,
        );
    Bounds::new(origin, gpui::size(width, height))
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

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0., 1.)
}

fn sidebar_halo_shadows(tone: Hsla, light: bool, hover_t: f32) -> Vec<BoxShadow> {
    let (inner_alpha, outer_alpha) = if light {
        (lerp(0.22, 0.38, hover_t), lerp(0.16, 0.28, hover_t))
    } else {
        (lerp(0.30, 0.52, hover_t), lerp(0.24, 0.40, hover_t))
    };
    vec![
        BoxShadow::new(px(0.), px(0.), tone.opacity(inner_alpha))
            .blur_radius(px(SIDEBAR_INNER_BLUR))
            .spread_radius(px(SIDEBAR_INNER_SPREAD)),
        BoxShadow::new(
            px(0.),
            px(SIDEBAR_OUTER_OFFSET_Y),
            tone.opacity(outer_alpha),
        )
        .blur_radius(px(SIDEBAR_OUTER_BLUR))
        .spread_radius(px(SIDEBAR_OUTER_SPREAD)),
    ]
}

fn sidebar_rim_color(tone: Hsla, light: bool, hover_t: f32) -> Hsla {
    let alpha = if light {
        lerp(0.22, 0.38, hover_t)
    } else {
        lerp(0.26, 0.46, hover_t)
    };
    tone.opacity(alpha)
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
        .then(|| 100. * (position / duration))
}

/// Keep the progress pill on the moving Lift face without changing card
/// heights as progress updates. Present its value in the card name too.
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
    // Automatic tint also colours the idle rim. A separate inner wash keeps
    // that rim neutral until Lift receives pointer or keyboard interaction.
    if let Some(color) = art.and_then(|a| a.lower).filter(|_| !choices.hide_wash) {
        card = card.content(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(gpui::relative(0.47))
                .rounded_b(px(13.))
                .bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(color.opacity(0.), 0.),
                    gpui::linear_color_stop(color.opacity(0.34), 1.),
                )),
        );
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
    card.tint(CardTint::Off).aria_label(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};
    use hik_gpui::{layout::ShellLayout, motion::MotionTokens, tokens::ThemeId};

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
    fn hovering_a_mounted_lift_poster_zooms_its_media(cx: &mut gpui::TestAppContext) {
        struct Poster(Artwork);
        impl Render for Poster {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    HikInteractiveCard::new("sample-card", px(160.))
                        .height(px(296.))
                        .media(self.0.media().height(px(240.)))
                        .footer(div().child("Sample")),
                )
            }
        }
        cx.update(|app| hik_gpui::init(app, Default::default()));
        let (_, cx) = cx.add_window_view(|_, _| {
            Poster(Artwork {
                image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                    image::RgbaImage::new(160, 240)
                )])),
                accent: None,
                lower: None,
            })
        });
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        draw(cx);
        assert!(cx.debug_bounds("poster-zoomed").is_none());
        cx.simulate_mouse_move(point(px(80.), px(110.)), None, Default::default());
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("poster-zoomed").is_some());
    }

    #[test]
    fn poster_hover_zoom_eases_reverses_settles_and_respects_reduced_motion() {
        let spec = MotionTokens::DEFAULT.media_zoom;
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);

        let mut motion = HoverMotion::new(spec);
        assert_eq!(motion.zoom_scale(spec, false, t0), (1., false));

        assert!(motion.set_hovered(true));
        let (start, running) = motion.zoom_scale(spec, false, t0);
        assert!((start - 1.).abs() < 1e-5 && running);

        let (mid, running) = motion.zoom_scale(spec, false, at(120));
        assert!(mid > 1.01 && mid < POSTER_HOVER_SCALE && running);

        // Interrupt mid-flight: reversal starts seamlessly from the live scale.
        assert!(motion.set_hovered(false));
        let (rev_start, running) = motion.zoom_scale(spec, false, at(120));
        assert!((rev_start - mid).abs() < 1e-4 && running);

        let (settled, running) = motion.zoom_scale(spec, false, at(500));
        assert!((settled - 1.).abs() < 1e-5 && !running);

        // Reduced motion keeps scale at 1.0 with zero animation frames.
        assert!(motion.set_hovered(true));
        assert_eq!(motion.zoom_scale(spec, true, at(600)), (1., false));
    }

    #[test]
    fn cover_bounds_zoom_preserves_aspect_anchor_and_full_coverage() {
        let slot = Bounds::new(point(px(10.), px(20.)), size(px(160.), px(240.)));
        let poster = size(DevicePixels(400), DevicePixels(600));

        let centered = cover_bounds(slot, poster, 0.5, POSTER_HOVER_SCALE);
        assert!((f32::from(centered.size.width) - 160. * POSTER_HOVER_SCALE).abs() < 1e-3);
        assert!((f32::from(centered.size.height) - 240. * POSTER_HOVER_SCALE).abs() < 1e-3);
        assert!(centered.left() < slot.left() && centered.right() > slot.right());
        assert!(centered.top() < slot.top() && centered.bottom() > slot.bottom());
        let top_bleed = f32::from(slot.top() - centered.top());
        let bottom_bleed = f32::from(centered.bottom() - slot.bottom());
        assert!((top_bleed - bottom_bleed).abs() < 1e-3);

        // Cast anchor (0.24) crops less from the top edge to keep portraits framed.
        let cast = cover_bounds(slot, poster, 0.24, POSTER_HOVER_SCALE);
        let cast_top_bleed = f32::from(slot.top() - cast.top());
        let cast_bottom_bleed = f32::from(cast.bottom() - slot.bottom());
        assert!(cast_top_bleed < cast_bottom_bleed);
        assert!(cast.top() < slot.top() && cast.bottom() > slot.bottom());
    }

    #[test]
    fn sidebar_halo_fits_within_shell_rail_clip_bounds_without_clipping() {
        assert_eq!(
            SIDEBAR_PAD_TOP + SIDEBAR_POSTER_HEIGHT + SIDEBAR_PAD_BOTTOM,
            SIDEBAR_STAGE_HEIGHT
        );
        // Standard 2:3 poster stays wider than rail.rs's 150 px badge overlay.
        let (poster_w, poster_h) = contained_size(
            size(DevicePixels(400), DevicePixels(600)),
            SIDEBAR_POSTER_WIDTH,
            SIDEBAR_POSTER_HEIGHT,
        );
        assert!(poster_w > 150. && (poster_h - SIDEBAR_POSTER_HEIGHT).abs() < 1e-3);

        let shadows = sidebar_halo_shadows(gpui::hsla(0.6, 0.7, 0.55, 1.), false, 1.);
        assert_eq!(shadows.len(), 2);
        // GPUI expands each drop-shadow quad by `spread + 3 * blur` around `offset`.
        let max_top = shadows
            .iter()
            .map(|s| {
                f32::from(s.spread_radius) + 3. * f32::from(s.blur_radius) - f32::from(s.offset.y)
            })
            .fold(0_f32, f32::max);
        let max_side = shadows
            .iter()
            .map(|s| {
                f32::from(s.spread_radius)
                    + 3. * f32::from(s.blur_radius)
                    + f32::from(s.offset.x).abs()
            })
            .fold(0_f32, f32::max);

        // HIK Rail padding from kit/src/app/chrome.rs: top = 4, non-glass left/right = 6/13,
        // glass left/right = 12/12. Check worst-case full-width poster (SIDEBAR_POSTER_WIDTH).
        for (theme, pad_left, pad_right) in
            [(ThemeId::Obsidian, 6., 13.), (ThemeId::GlassDark, 12., 12.)]
        {
            let layout = ShellLayout::for_theme(theme);
            let content_w = layout.sidebar - pad_left - pad_right;
            let side_inset = (content_w - SIDEBAR_POSTER_WIDTH) * 0.5;
            let top_clearance = 4. + SIDEBAR_PAD_TOP;
            let left_clearance = pad_left + side_inset;
            let right_clearance = pad_right + side_inset;
            assert!(max_top <= top_clearance, "top halo clips in {theme:?}");
            assert!(max_side <= left_clearance, "left halo clips in {theme:?}");
            assert!(max_side <= right_clearance, "right halo clips in {theme:?}");
        }
    }
}
