//! Shared rounded-canvas backdrop renderer for Discovery and movie details.
//!
//! GPUI's `overflow_hidden()` installs a rectangular content mask, so full-bleed
//! artwork and contrast scrims must paint against the live clip bounds with
//! concentric corner radii matching `hi-canvas-wrap`.
use super::cover_bounds;
use gpui::{
    Background, Bounds, ContentMask, Corners, Div, Hsla, Pixels, RenderImage, Window, canvas, div,
    fill, linear_color_stop, linear_gradient, point, prelude::*, px,
};
use hik_gpui::{layout::ShellLayout, tokens::HikTheme};
use std::sync::Arc;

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

    fn stops(
        self,
        source: Bounds<Pixels>,
        paint: Bounds<Pixels>,
    ) -> Option<(f32, Hsla, f32, Hsla, f32)> {
        match self {
            Self::Horizontal { from, to } => {
                let width = f32::from(paint.size.width);
                if width <= 0. {
                    return None;
                }
                let origin = f32::from(paint.left());
                let start = (f32::from(source.left()) - origin) / width;
                let end = (f32::from(source.right()) - origin) / width;
                Some((90., from, start, to, end))
            }
            Self::BottomUp { from, to } => {
                let height = f32::from(paint.size.height);
                if height <= 0. {
                    return None;
                }
                let bottom = f32::from(paint.bottom());
                let start = (bottom - f32::from(source.bottom())) / height;
                let end = (bottom - f32::from(source.top())) / height;
                Some((0., from, start, to, end))
            }
            Self::TopDown { from, to } => {
                let height = f32::from(paint.size.height);
                if height <= 0. {
                    return None;
                }
                let top = f32::from(paint.top());
                let start = (f32::from(source.top()) - top) / height;
                let end = (f32::from(source.bottom()) - top) / height;
                Some((180., from, start, to, end))
            }
            Self::PosterFade { offset, from, to } => {
                let paint_height = f32::from(paint.size.height);
                if paint_height <= 0. {
                    return None;
                }
                let band_bottom = f32::from(source.bottom());
                let band_top = f32::from(source.top()) + offset;
                if band_top >= f32::from(paint.bottom()) && to.a <= 0. {
                    return None;
                }
                let bottom = f32::from(paint.bottom());
                let start = (bottom - band_bottom) / paint_height;
                let end = (bottom - band_top) / paint_height;
                Some((0., from, start, to, end))
            }
        }
    }

    fn background(self, source: Bounds<Pixels>, paint: Bounds<Pixels>) -> Option<Background> {
        let (angle, from, start, to, end) = self.stops(source, paint)?;
        Some(linear_gradient(
            angle,
            linear_color_stop(from, start),
            linear_color_stop(to, end),
        ))
    }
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
                    move |bounds, _, w, _| {
                        let Some((visible, paint, corners)) =
                            clipped_surface(w.content_mask().bounds, bounds, radius)
                        else {
                            return;
                        };
                        let frame = cover_frame(w.content_mask().bounds, bounds);
                        w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                            if let Some(art) = &photo {
                                paint_cover(
                                    w,
                                    frame,
                                    paint,
                                    photo_corners(corners, paint.size),
                                    art,
                                );
                            } else {
                                w.paint_quad(fill(paint, fill_color).corner_radii(corners));
                            }
                            paint_scrims(w, bounds, paint, corners, &scrims);
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        }

        let incoming = image.expect("crossfading requires an incoming image");
        let base = canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let Some((visible, paint, corners)) =
                    clipped_surface(w.content_mask().bounds, bounds, radius)
                else {
                    return;
                };
                let frame = cover_frame(w.content_mask().bounds, bounds);
                w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                    if let Some(art) = &previous {
                        paint_cover(w, frame, paint, photo_corners(corners, paint.size), art);
                    } else {
                        w.paint_quad(fill(paint, fill_color).corner_radii(corners));
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        let top = div().absolute().inset_0().opacity(opacity).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let Some((visible, paint, corners)) =
                        clipped_surface(w.content_mask().bounds, bounds, radius)
                    else {
                        return;
                    };
                    let frame = cover_frame(w.content_mask().bounds, bounds);
                    w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                        paint_cover(
                            w,
                            frame,
                            paint,
                            photo_corners(corners, paint.size),
                            &incoming,
                        );
                    });
                },
            )
            .absolute()
            .inset_0(),
        );
        div()
            .absolute()
            .inset_0()
            .child(base)
            .child(top)
            .when(!scrims.is_empty(), |el| {
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, w, _| {
                            let Some((visible, paint, corners)) =
                                clipped_surface(w.content_mask().bounds, bounds, radius)
                            else {
                                return;
                            };
                            w.with_content_mask(Some(ContentMask { bounds: visible }), |w| {
                                paint_scrims(w, bounds, paint, corners, &scrims);
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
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

/// Pull rounded backdrop photo corners slightly inward so every anti-aliased
/// pixel of the un-scrimmed artwork stays fully covered by the outer scrims
/// instead of leaking bright colour along the canvas corner arc.
fn photo_corners(corners: Corners<Pixels>, size: gpui::Size<Pixels>) -> Corners<Pixels> {
    let bump = |r: Pixels| if r > px(0.) { r + px(1.5) } else { r };
    Corners {
        top_left: bump(corners.top_left),
        top_right: bump(corners.top_right),
        bottom_right: bump(corners.bottom_right),
        bottom_left: bump(corners.bottom_left),
    }
    .clamp_radii_for_quad_size(size)
}

fn paint_cover(
    window: &mut Window,
    source: Bounds<Pixels>,
    paint: Bounds<Pixels>,
    corners: Corners<Pixels>,
    image: &Arc<RenderImage>,
) {
    let fitted = enclose(cover_bounds(source, image.size(0), 0.5, 1.), paint);
    let _ = window.paint_image(paint, fitted, corners, image.clone(), 0, false);
}

fn paint_scrims(
    window: &mut Window,
    source: Bounds<Pixels>,
    paint: Bounds<Pixels>,
    corners: Corners<Pixels>,
    scrims: &[Scrim],
) {
    for &scrim in scrims {
        if let Some(bg) = scrim.background(source, paint) {
            window.paint_quad(fill(paint, bg).corner_radii(corners));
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

fn backdrop_corners(clip: Bounds<Pixels>, visible: Bounds<Pixels>, radius: f32) -> Corners<Pixels> {
    if radius <= 0. {
        return Corners::all(px(0.));
    }
    let left = (f32::from(visible.left()) - f32::from(clip.left())).max(0.);
    let right = (f32::from(clip.right()) - f32::from(visible.right())).max(0.);
    let top = (f32::from(visible.top()) - f32::from(clip.top())).max(0.);
    let bottom = (f32::from(clip.bottom()) - f32::from(visible.bottom())).max(0.);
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
    let corners = backdrop_corners(clip, visible, radius);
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
    fn remapped_scrim_stops_stay_invariant_under_clipping_and_short_strip_extension() {
        let hero = rect(176., -357., 996., 410.);
        let paint = rect(224., 45., 900., 24.);
        let (angle, _, start, _, end) =
            Scrim::poster_fade(354., gpui::black(), gpui::black().opacity(0.))
                .stops(hero, paint)
                .unwrap();
        // hero.bottom() = 53, paint.bottom() = 69, paint.height = 24
        // stop 0 at y = 53 -> (69 - 53) / 24 = 16 / 24
        // stop 1 at y = -3 -> (69 - (-3)) / 24 = 72 / 24 = 3.0
        assert_eq!(angle, 0.);
        assert!((start - (16. / 24.)).abs() < 1e-5);
        assert!((end - 3.).abs() < 1e-5);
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
