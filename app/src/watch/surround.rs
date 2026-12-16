use super::*;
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
        // tangent to both edges. Extend the outside past the clip for AA.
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
            path.line_to(at(-px(1.), r));
            path.line_to(at(-px(1.), -px(1.)));
            path.line_to(at(r, -px(1.)));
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

// Draw only outside the inner rectangle. No hit targets, image copies or timers.
fn illuminate(w: &mut Window, outer: Rect, inner: Rect, colors: [Hsla; 4], shell: bool) {
    let x = outer.left();
    let y = outer.top();
    let width = outer.size.width;
    let (near, far) = if shell {
        (SHELL_EDGE_OPACITY, 0.13)
    } else {
        (0.93, 0.42)
    };
    for ((left, top, width, height, angle), color) in [
        (x, y, width, inner.top() - y, 0.),
        (
            inner.right(),
            inner.top(),
            outer.right() - inner.right(),
            inner.size.height,
            90.,
        ),
        (
            x,
            inner.bottom(),
            width,
            outer.bottom() - inner.bottom(),
            180.,
        ),
        (x, inner.top(), inner.left() - x, inner.size.height, 270.),
    ]
    .into_iter()
    .zip(colors)
    {
        if width <= px(0.) || height <= px(0.) {
            continue;
        }
        let gradient = linear_gradient(
            angle,
            linear_color_stop(color.opacity(near), 0.),
            linear_color_stop(color.opacity(far), 1.),
        );
        w.paint_quad(fill(
            Bounds::new(point(left, top), size(width, height)),
            gradient,
        ));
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
        colors: [Hsla; 4],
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
                        for (i, path) in edge.paths.iter().enumerate() {
                            let a = colors[(i + 3) % 4];
                            let b = colors[i];
                            w.paint_path(
                                path.clone(),
                                linear_gradient(
                                    90. * i as f32 + 45.,
                                    linear_color_stop(a.opacity(SHELL_EDGE_OPACITY), 0.),
                                    linear_color_stop(b.opacity(SHELL_EDGE_OPACITY), 1.),
                                ),
                            );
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
