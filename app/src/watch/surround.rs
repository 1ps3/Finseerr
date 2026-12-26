use super::*;
use ambient::{Edges, ZONES};
use gpui::{Bounds, ContentMask, Corners, Hsla, Pixels, canvas, fill, point, size};

type Rect = Bounds<Pixels>;
const SHELL_EDGE_OPACITY: f32 = 0.32;
// Standard cubic Bezier approximation for a circular 90-degree arc (matches GPUI's quad_sdf).
const CIRCLE_K: f32 = 0.552_284_8;

// Circular outer corner triangles matching GPUI's rounded quad arc.
// Used strictly outside the canvas border for `window_glow`, and at the canvas
// inner radius only for full-bleed vector/particle screening layers (curtains, breaks).
pub(super) struct PlayerCorners {
    bounds: Rect,
    radius_bits: u32,
    paths: [gpui::Path; 4],
}

impl PlayerCorners {
    fn new(bounds: Rect, radius: f32) -> Self {
        let r = px(radius.max(0.))
            .min(bounds.size.width * 0.5)
            .min(bounds.size.height * 0.5);
        let handle = r * (1. - CIRCLE_K);
        let paths = [
            (bounds.origin, 1., 1.),
            (bounds.top_right(), -1., 1.),
            (bounds.bottom_right(), -1., -1.),
            (bounds.bottom_left(), 1., -1.),
        ]
        .map(|(origin, dx, dy)| {
            let at = |x: Pixels, y: Pixels| point(origin.x + x * dx, origin.y + y * dy);
            let mut path = gpui::PathBuilder::fill();
            path.move_to(at(r, px(0.)));
            path.cubic_bezier_to(at(px(0.), r), at(handle, px(0.)), at(px(0.), handle));
            path.line_to(at(px(0.), px(0.)));
            path.close();
            path.build().expect("finite player bounds")
        });
        Self {
            bounds,
            radius_bits: radius.to_bits(),
            paths,
        }
    }
}

fn picture(b: Rect, aspect: f32) -> Rect {
    if !aspect.is_finite() || aspect <= 0. {
        return b;
    }
    let width = b.size.width.min(b.size.height * aspect);
    let height = b.size.height.min(b.size.width / aspect);
    Bounds::new(
        point(
            b.left() + (b.size.width - width) * 0.5,
            b.top() + (b.size.height - height) * 0.5,
        ),
        size(width, height),
    )
}

/// Paint a contained video frame whose corners follow the player's concentric
/// canvas inner radius whenever the picture reaches within `radius` of a corner,
/// while keeping letterboxed frames sharp and never spilling past `radius`.
pub(super) fn contained_video(
    image: Arc<RenderImage>,
    radius: f32,
    opacity: f32,
) -> impl IntoElement + use<> {
    let r = radius.max(0.);
    let opacity = opacity.clamp(0., 1.);
    div().absolute().inset_0().opacity(opacity).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                    return;
                }
                let img_size = image.size(0);
                if img_size.width.0 <= 0 || img_size.height.0 <= 0 {
                    return;
                }
                let aspect = img_size.width.0 as f32 / img_size.height.0 as f32;
                let fitted = picture(bounds, aspect);
                let corners = artwork::rounded_subrect_corners(bounds, fitted, r)
                    .clamp_radii_for_quad_size(fitted.size);
                let _ = w.paint_image(bounds, fitted, corners, image.clone(), 0, false);
            },
        )
        .size_full(),
    )
}

fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    let a = a.to_rgb();
    let b = b.to_rgb();
    let channel = |x: f32, y: f32| x + (y - x) * amount;
    gpui::Rgba {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
        a: channel(a.a, b.a),
    }
    .into()
}

fn corner_colors([top, right, bottom, left]: Edges) -> [Hsla; 4] {
    let last = ZONES - 1;
    [
        mix(left[0], top[0], 0.5),
        mix(top[last], right[0], 0.5),
        mix(right[last], bottom[last], 0.5),
        mix(bottom[0], left[last], 0.5),
    ]
}

fn remapped_stops(outer: Rect, rect: Rect, angle: f32) -> Option<(f32, f32)> {
    let w = f32::from(outer.size.width);
    let h = f32::from(outer.size.height);
    if angle == 90. {
        (w > 0.).then(|| {
            (
                (f32::from(rect.left()) - f32::from(outer.left())) / w,
                (f32::from(rect.right()) - f32::from(outer.left())) / w,
            )
        })
    } else if angle == 270. {
        (w > 0.).then(|| {
            (
                (f32::from(outer.right()) - f32::from(rect.right())) / w,
                (f32::from(outer.right()) - f32::from(rect.left())) / w,
            )
        })
    } else if angle == 180. {
        (h > 0.).then(|| {
            (
                (f32::from(rect.top()) - f32::from(outer.top())) / h,
                (f32::from(rect.bottom()) - f32::from(outer.top())) / h,
            )
        })
    } else {
        (h > 0.).then(|| {
            (
                (f32::from(outer.bottom()) - f32::from(rect.bottom())) / h,
                (f32::from(outer.bottom()) - f32::from(rect.top())) / h,
            )
        })
    }
}

fn touches_rounded_corner(outer: Rect, rect: Rect, radius: f32) -> bool {
    if radius <= 0. {
        return false;
    }
    let c = artwork::rounded_subrect_corners(outer, rect, radius);
    c.top_left > px(0.) || c.top_right > px(0.) || c.bottom_right > px(0.) || c.bottom_left > px(0.)
}

// Each pair of edges shares one corner colour. Narrow bands approximate a
// two-axis gradient with native quads; bands touching a rounded player corner
// evaluate the exact outer rounded SDF clipped to the band's content mask.
fn illuminate(w: &mut Window, outer: Rect, inner: Rect, colors: Edges, shell: bool, radius: f32) {
    let (near, far) = if shell {
        (SHELL_EDGE_OPACITY, 0.13)
    } else {
        (0.93, 0.42)
    };
    let margins = [
        inner.top() - outer.top(),
        outer.right() - inner.right(),
        outer.bottom() - inner.bottom(),
        inner.left() - outer.left(),
    ];
    let corners = corner_colors(colors);
    let corner_radii = Corners::all(px(radius.max(0.)));
    let clip_radius = if shell { 0. } else { radius.max(0.) };
    let mut paint = |rect: Rect, angle: f32, a: Hsla, b: Hsla| {
        if rect.size.width <= px(0.) || rect.size.height <= px(0.) {
            return;
        }
        if clip_radius > 0. && touches_rounded_corner(outer, rect, clip_radius) {
            let clipped = rect.intersect(&w.content_mask().bounds);
            if clipped.is_empty() {
                return;
            }
            if let Some((start, end)) = remapped_stops(outer, rect, angle) {
                w.with_content_mask(Some(ContentMask { bounds: clipped }), |w| {
                    w.paint_quad(
                        fill(
                            outer,
                            linear_gradient(
                                angle,
                                linear_color_stop(a, start),
                                linear_color_stop(b, end),
                            ),
                        )
                        .corner_radii(corner_radii),
                    );
                });
                return;
            }
        }
        w.paint_quad(fill(
            rect,
            linear_gradient(angle, linear_color_stop(a, 0.), linear_color_stop(b, 1.)),
        ));
    };
    for i in 0..4 {
        let depth = margins[i];
        if depth <= px(0.) {
            continue;
        }
        let horizontal = i % 2 == 0;
        let length = if horizontal {
            inner.size.width
        } else {
            inner.size.height
        };
        let (start, end) = if i < 2 {
            (i, (i + 1) % 4)
        } else {
            ((i + 1) % 4, i)
        };
        // Interpolate between the centres of adjacent picture zones, with
        // a shared endpoint on each corner. Preserve the outward falloff.
        let stop = |j: usize| match j {
            0 => (px(0.), corners[start]),
            j if j > ZONES => (length, corners[end]),
            j => (length * ((j as f32 - 0.5) / ZONES as f32), colors[i][j - 1]),
        };
        let layers = (depth.as_f32().ceil() as usize).clamp(1, 12);
        for n in 0..layers {
            let a = depth * (n as f32 / layers as f32);
            let b = depth * ((n + 1) as f32 / layers as f32);
            let alpha = near + (far - near) * (n as f32 + 0.5) / layers as f32;
            for j in 0..=ZONES {
                let (u, first) = stop(j);
                let (v, last) = stop(j + 1);
                let rect = match i {
                    0 => Bounds::new(point(inner.left() + u, inner.top() - b), size(v - u, b - a)),
                    1 => Bounds::new(
                        point(inner.right() + a, inner.top() + u),
                        size(b - a, v - u),
                    ),
                    2 => Bounds::new(
                        point(inner.left() + u, inner.bottom() + a),
                        size(v - u, b - a),
                    ),
                    _ => Bounds::new(point(inner.left() - b, inner.top() + u), size(b - a, v - u)),
                };
                paint(
                    rect,
                    if horizontal { 90. } else { 180. },
                    first.opacity(alpha),
                    last.opacity(alpha),
                );
            }
        }
        if !horizontal {
            continue;
        }
        // Match both edge falloffs at the outer corners. The outermost
        // point receives less light than either straight edge.
        for (side, corner) in [(3, start), (1, end)] {
            let width = margins[side];
            if width <= px(0.) {
                continue;
            }
            let top = if i == 0 { outer.top() } else { inner.bottom() };
            for n in 0..12 {
                let u = width * (n as f32 / 12.);
                let v = width * ((n + 1) as f32 / 12.);
                let left = if side == 3 {
                    inner.left() - v
                } else {
                    inner.right() + u
                };
                let fade = 1. - (1. - far / near) * (n as f32 + 0.5) / 12.;
                paint(
                    Bounds::new(point(left, top), size(v - u, depth)),
                    90. * i as f32,
                    corners[corner].opacity(near * fade),
                    corners[corner].opacity(far * fade),
                );
            }
        }
    }
}

fn canvas_outer_bounds(video: Rect, window_bounds: Rect, outer_radius: f32) -> Rect {
    if outer_radius <= 0. {
        return video;
    }
    // `cinema-player` sits inside `hi-canvas-wrap`'s 1 px border on opaque themes.
    Bounds::from_corners(
        point(
            (video.left() - px(1.)).max(window_bounds.left()),
            (video.top() - px(1.)).max(window_bounds.top()),
        ),
        point(
            (video.right() + px(1.)).min(window_bounds.right()),
            (video.bottom() + px(1.)).min(window_bounds.bottom()),
        ),
    )
}

impl Playback {
    /// Trim full-bleed vector/particle screening scenes (curtains, intermission)
    /// to the canvas inner circle so stray paths never spill past the 1 px border.
    pub(super) fn corner_mask(&self, background: Hsla, radius: f32) -> impl IntoElement + use<> {
        let cache = self.mask_corners.clone();
        let radius = radius.max(0.);
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                if radius <= 0. || bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                    return;
                }
                let bits = radius.to_bits();
                let mut cached = cache.borrow_mut();
                if cached
                    .as_ref()
                    .is_none_or(|c| c.bounds != bounds || c.radius_bits != bits)
                {
                    *cached = Some(PlayerCorners::new(bounds, radius));
                }
                if let Some(corners) = cached.as_ref() {
                    for path in &corners.paths {
                        w.paint_path(path.clone(), background);
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
    pub(super) fn letterbox(&self, radius: f32) -> impl IntoElement + use<> {
        self.frame_glow(
            self.state.aspect as f32,
            self.active_aspect,
            self.light.edges(),
            radius,
        )
    }
    pub(super) fn frame_glow(
        &self,
        frame: f32,
        aspect: f32,
        colors: Edges,
        radius: f32,
    ) -> impl IntoElement + use<> {
        let surface = self.surface.clone();
        let bars = self.glow == Glow::Heavy;
        canvas(
            move |bounds, _, _| surface.set(Some(bounds)),
            move |bounds, _, w, _| {
                if !bars {
                    return;
                }
                illuminate(
                    w,
                    bounds,
                    picture(picture(bounds, frame), aspect),
                    colors,
                    false,
                    radius,
                );
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
    pub(crate) fn window_glow(&self, outer_radius: f32) -> impl IntoElement + use<> {
        let surface = self.surface.clone();
        let corners = self.corners.clone();
        let colors = self
            .screening
            .preview_light()
            .unwrap_or_else(|| self.light.edges());
        let outer_radius = outer_radius.max(0.);
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                if let Some(video) = surface.get() {
                    let frame = canvas_outer_bounds(video, bounds, outer_radius);
                    illuminate(w, bounds, frame, colors, true, 0.);
                    if outer_radius > 0. {
                        let bits = outer_radius.to_bits();
                        let mut cached = corners.borrow_mut();
                        if cached
                            .as_ref()
                            .is_none_or(|c| c.bounds != frame || c.radius_bits != bits)
                        {
                            *cached = Some(PlayerCorners::new(frame, outer_radius));
                        }
                        // Continue shell lighting strictly in the four outer corner triangles
                        // outside `hi-canvas-wrap`'s rounded border, never crossing inside.
                        if let Some(edge) = cached.as_ref() {
                            for (path, color) in edge.paths.iter().zip(corner_colors(colors)) {
                                w.paint_path(path.clone(), color.opacity(SHELL_EDGE_OPACITY));
                            }
                        }
                    } else {
                        corners.borrow_mut().take();
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn windowed_corners_follow_resize_and_leave_fullscreen_and_compact_clear(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let draw = |vcx: &mut gpui::VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
        let cache = vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(RenderImage::new(smallvec::SmallVec::from_elem(
                    image::Frame::new(image::RgbaImage::new(16, 9)),
                    1,
                ))));
                v.watch.state.paused = true;
                v.watch.set_glow(Glow::Heavy);
                cx.notify();
                v.watch.corners.clone()
            })
        });
        for dimensions in [WindowSpec::DESKTOP_SIZE, size(px(1040.), px(690.))] {
            vcx.simulate_resize(dimensions);
            draw(vcx);
            let player = vcx.debug_bounds("cinema-player").unwrap();
            let window_bounds = Bounds::new(point(px(0.), px(0.)), dimensions);
            let expected_outer = canvas_outer_bounds(player, window_bounds, 10.);
            let cached = cache.borrow();
            let corners = cached.as_ref().unwrap();
            assert_eq!(corners.bounds, expected_outer);
            assert_eq!(f32::from_bits(corners.radius_bits), 10.);
        }
        cache.borrow_mut().take();
        vcx.update(|w, _| w.toggle_fullscreen());
        vcx.run_until_parked();
        draw(vcx);
        assert!(cache.borrow().is_none());
        vcx.update(|w, _| w.toggle_fullscreen());
        vcx.run_until_parked();
        draw(vcx);
        assert!(cache.borrow_mut().take().is_some());
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
            })
        });
        vcx.simulate_resize(COMPACT_SIZE);
        draw(vcx);
        assert!(cache.borrow().is_none());
    }

    #[test]
    fn contained_video_corners_round_full_bleed_and_leave_letterboxed_frames_sharp() {
        let player = Bounds::new(point(px(10.), px(30.)), size(px(800.), px(450.)));
        // Exact 16:9 match: rounds all four corners to canvas inner radius (9 px).
        let full = picture(player, 16. / 9.);
        assert_eq!(
            artwork::rounded_subrect_corners(player, full, 9.),
            Corners::all(px(9.))
        );
        // 2.39:1 letterboxed movie: stays clear of top/bottom corners -> sharp 0 px corners.
        let scope = picture(player, 2.39);
        assert_eq!(
            artwork::rounded_subrect_corners(player, scope, 9.),
            Corners::all(px(0.))
        );
        // 4:3 pillarboxed movie: stays clear of left/right corners -> sharp 0 px corners.
        let academy = picture(player, 4. / 3.);
        assert_eq!(
            artwork::rounded_subrect_corners(player, academy, 9.),
            Corners::all(px(0.))
        );
    }

    #[test]
    fn glow_leaves_the_contained_picture_clear() {
        let area = Bounds::new(point(px(10.), px(30.)), size(px(800.), px(400.)));
        assert_eq!(picture(area, 2.), area);
        assert_eq!(picture(area, f32::NAN), area);
        assert_eq!(
            picture(area, 4.),
            Bounds::new(point(px(10.), px(130.)), size(px(800.), px(200.)))
        );
        assert_eq!(
            picture(area, 1.),
            Bounds::new(point(px(210.), px(30.)), size(px(400.), px(400.)))
        );
    }
}

#[test]
fn adjacent_edges_share_the_same_corner_even_with_opposite_hues() {
    let top: Hsla = gpui::rgb(0x0000ff).into();
    let side: Hsla = gpui::rgb(0xff0000).into();
    let join = mix(top, side, 0.5).to_rgb();
    assert_eq!(join, mix(side, top, 0.5).to_rgb());
    assert!((join.r - 0.5).abs() < 0.001 && (join.b - 0.5).abs() < 0.001);
    assert!(join.g < 0.001);
}
