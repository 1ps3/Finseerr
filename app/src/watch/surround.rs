use super::*;
use ambient::{Edges, ZONES};
use gpui::{Bounds, Hsla, Pixels, canvas, fill, point, size};

type Rect = Bounds<Pixels>;
const SHELL_EDGE_OPACITY: f32 = 0.32;

// GPUI's overflow clip is rectangular. Finish the composed player with four
// small canvas-coloured paths so every layer follows the same squircle.
pub(super) struct PlayerCorners {
    bounds: Rect,
    paths: [gpui::Path; 4],
}

impl PlayerCorners {
    fn new(bounds: Rect) -> Self {
        let r = px(24.)
            .min(bounds.size.width * 0.5)
            .min(bounds.size.height * 0.5);
        // Match the midpoint of a fourth-power superellipse with a cubic
        // tangent to both edges. Stay inside the clip to avoid painting the shell glow twice.
        let handle = r * 0.090_943;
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
        Self { bounds, paths }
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

// Each pair of edges shares one corner colour, including the exposed
// squircle. Narrow bands approximate a two-axis gradient with native quads.
fn illuminate(w: &mut Window, outer: Rect, inner: Rect, colors: Edges, shell: bool) {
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
    let mut paint = |rect: Rect, angle: f32, a: Hsla, b: Hsla| {
        if rect.size.width > px(0.) && rect.size.height > px(0.) {
            w.paint_quad(fill(
                rect,
                linear_gradient(angle, linear_color_stop(a, 0.), linear_color_stop(b, 1.)),
            ));
        }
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

impl Playback {
    pub(super) fn corner_mask(&self, background: Hsla) -> impl IntoElement + use<> {
        let cache = self.corners.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                    return;
                }
                let mut cached = cache.borrow_mut();
                if cached.as_ref().is_none_or(|c| c.bounds != bounds) {
                    *cached = Some(PlayerCorners::new(bounds));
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
    pub(super) fn letterbox(&self) -> impl IntoElement + use<> {
        self.frame_glow(
            self.state.aspect as f32,
            self.active_aspect,
            self.light.edges(),
        )
    }
    pub(super) fn frame_glow(
        &self,
        frame: f32,
        aspect: f32,
        colors: Edges,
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
                );
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
    pub(crate) fn window_glow(&self) -> impl IntoElement + use<> {
        let surface = self.surface.clone();
        let corners = self.corners.clone();
        let colors = self
            .screening
            .preview_light()
            .unwrap_or_else(|| self.light.edges());
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                if let Some(video) = surface.get() {
                    illuminate(w, bounds, video, colors, true);
                    // Continue the shell lighting into the four exposed corners.
                    if let Some(edge) = corners.borrow().as_ref().filter(|c| c.bounds == video) {
                        for (path, color) in edge.paths.iter().zip(corner_colors(colors)) {
                            w.paint_path(path.clone(), color.opacity(SHELL_EDGE_OPACITY));
                        }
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
            assert_eq!(cache.borrow().as_ref().unwrap().bounds, player);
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
