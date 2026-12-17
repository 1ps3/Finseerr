//! FinSeerr's eight-second ident. The screening owns the clock, so a still
//! curtain during intermission never schedules a frame or an audio worker.
use gpui::{
    App, Background, Bounds, Div, FontWeight, Hsla, ObjectFit, PathBuilder, Pixels, Point,
    TextAlign, TextRun, Window, canvas, div, linear_color_stop, linear_gradient, point, prelude::*,
    px, relative, rgb,
};
use hik_gpui::motion::Curve;

mod sound;
pub(crate) use sound::Sound;

struct Cue {
    light: f32,
    logo: f32,
    caption: f32,
    open: f32,
}

impl Cue {
    fn at(progress: f32, branding: bool) -> Self {
        let seconds = if progress.is_finite() {
            progress.clamp(0., 1.) * 8.
        } else {
            0.
        };
        let fade = |from, to| Curve::MaterialInOut.eval((seconds - from) / (to - from));
        Self {
            light: fade(0., 2.) * (1. - 0.5 * fade(6., 8.)),
            logo: if branding {
                fade(1.65, 2.6) * (1. - fade(3.45, 4.05))
            } else {
                0.
            },
            caption: fade(if branding { 3.82 } else { 2. }, 4.65) * (1. - fade(5.58, 6.18)),
            open: fade(6., 8.),
        }
    }
}

/// The last frame is fully transparent. Paint the prepared movie underneath.
pub(crate) fn stage(progress: f32, branding: bool) -> Div {
    render_stage(Cue::at(progress, branding))
}

/// Part the velvet curtains smoothly without the pre-show logo or caption.
/// `open` runs `0.0` (closed) to `1.0` (fully parted and transparent).
pub(crate) fn reopen(open: f32, light: f32) -> Div {
    let open = if open.is_finite() {
        open.clamp(0., 1.)
    } else {
        0.
    };
    let light = if light.is_finite() {
        light.clamp(0., 1.)
    } else {
        0.
    };
    render_stage(Cue {
        light,
        logo: 0.,
        caption: 0.,
        open,
    })
}

fn render_stage(cue: Cue) -> Div {
    let stage = div().absolute().inset_0().overflow_hidden();
    if cue.open >= 1. {
        return stage;
    }
    let logo = cue.logo;
    stage
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, cx| {
                    if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                        return;
                    }
                    // One completely opaque backing under the seam while closed.
                    if cue.open == 0. {
                        w.paint_quad(gpui::fill(bounds, rgb(0x080315)));
                    }
                    for right in [false, true] {
                        Drape {
                            bounds,
                            right,
                            cue: &cue,
                        }
                        .paint(w);
                    }
                    if cue.caption > 0. {
                        caption(bounds, cue.caption, w, cx);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .when(logo > 0., |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(logo)
                    .child(
                        crate::logo::mark(288.)
                            .w(relative(0.35))
                            .h(relative(0.34))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
        })
}

fn caption(bounds: Bounds<Pixels>, opacity: f32, w: &mut Window, cx: &mut App) {
    let label = "F E A T U R E    P R E S E N T A T I O N";
    let size = (bounds.size.width * 0.029)
        .min(bounds.size.height * 0.084)
        .min(px(68.));
    let mut font = w.text_style().font();
    font.weight = FontWeight::MEDIUM;
    let run = TextRun {
        len: label.len(),
        font,
        color: gpui::Hsla::from(rgb(0xf9f1ff)).opacity(opacity),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let text = w.text_system().shape_line(label.into(), size, &[run], None);
    let origin = bounds.center() - point(text.width * 0.5, size);
    let _ = text.paint(origin, size * 2., TextAlign::Left, None, w, cx);
    for side in [-1., 1.] {
        let x = bounds.center().x + (text.width * 0.5 + size * 0.65) * side;
        let length = size * 1.65;
        let bounds = Bounds::new(
            point(if side < 0. { x - length } else { x }, bounds.center().y),
            gpui::size(length, px(1.)),
        );
        let color = Hsla::from(rgb(0xe5ceff));
        w.paint_quad(gpui::fill(
            bounds,
            gradient(
                if side < 0. { 90. } else { 270. },
                color.opacity(0.),
                color.opacity(opacity),
            ),
        ));
    }
}

fn gradient(angle: f32, lo: Hsla, hi: Hsla) -> Background {
    linear_gradient(angle, linear_color_stop(lo, 0.), linear_color_stop(hi, 1.))
}

// A suspended cloth section runs from the rail (first control point) to the
// floor. The leading edge is pulled at the top. The hem trails as folds gather.
// Each adjoining band shares its neighbour's edge at every aspect ratio.
struct Drape<'a> {
    bounds: Bounds<Pixels>,
    right: bool,
    cue: &'a Cue,
}

impl Drape<'_> {
    fn edge(&self, u: f32) -> [Point<Pixels>; 4] {
        let width = self.bounds.size.width * 0.5;
        let height = self.bounds.size.height;
        let side = if self.right { -1. } else { 1. };
        let x = if self.right {
            self.bounds.right()
        } else {
            self.bounds.left()
        };
        let t = self.cue.open;
        let slack = t * (1. - t);
        // The rail moves first, while the hem lags gently behind.
        let sway = (u * 26. + side).sin() * 0.035 * u * (1. - u);
        let edge = |fraction: f32, curvature: f32, lag: f32| {
            let local = (u + sway * curvature) * (1. - t + slack * lag);
            point(
                x + width * (local * side),
                self.bounds.top() + height * fraction,
            )
        };
        [
            edge(0., 0., -0.22),
            edge(0.34, 1., -0.1),
            edge(0.66, -1., 0.31),
            edge(1., 0.55, 0.15),
        ]
    }

    fn band(&self, w: &mut Window, a: f32, b: f32, fill: impl Into<Background>) {
        let [p, q, r, s] = self.edge(a);
        let [z, y, x, t] = self.edge(b);
        let mut path = PathBuilder::fill();
        path.move_to(p);
        path.cubic_bezier_to(s, q, r);
        path.line_to(t);
        path.cubic_bezier_to(z, x, y);
        path.close();
        if let Ok(path) = path.build() {
            w.paint_path(path, fill);
        }
    }

    fn paint(&self, w: &mut Window) {
        let direction = if self.right { 270. } else { 90. };
        let night = Hsla::from(rgb(0x080315));
        self.band(w, 0., 1., night);
        let folds = 10;
        for i in 0..folds {
            let along = i as f32 / folds as f32;
            let edge = |part: f32| along + part / folds as f32;
            let phase = i as f32 * 2.37 + if self.right { 0.8 } else { 0. };
            let peak = 0.47 + 0.12 * phase.sin();
            let intensity = (0.72 + 0.18 * phase.cos()) * (0.54 + 0.46 * self.cue.light);
            let violet = Hsla::from(rgb(0x753bcf)).opacity(intensity);
            let pile = Hsla::from(rgb(0x351563)).opacity(intensity);
            self.band(w, edge(0.), edge(peak), gradient(direction, night, pile));
            self.band(
                w,
                edge(peak * 0.42),
                edge(peak),
                gradient(direction, violet.opacity(0.), violet),
            );
            self.band(w, edge(peak), edge(1.), gradient(direction, violet, night));
            // Cyan light catches only the raised fibre on the inside folds.
            let glint = Hsla::from(rgb(if self.right { 0xae74ff } else { 0x50d8ff }));
            let glow = glint.opacity(self.cue.light * (0.06 + 0.33 * along) * intensity);
            self.band(
                w,
                edge(peak - 0.08),
                edge(peak),
                gradient(direction, glint.opacity(0.), glow),
            );
            self.band(
                w,
                edge(peak),
                edge(peak + 0.21),
                gradient(direction, glow, glint.opacity(0.)),
            );
        }
        // Top and bottom falloff preserve a pool of light around the mark.
        self.band(
            w,
            0.,
            1.,
            linear_gradient(
                180.,
                linear_color_stop(night.opacity(0.88), 0.),
                linear_color_stop(night.opacity(0.), 0.42),
            ),
        );
        self.band(
            w,
            0.,
            1.,
            linear_gradient(
                0.,
                linear_color_stop(night.opacity(0.95), 0.),
                linear_color_stop(night.opacity(0.), 0.46),
            ),
        );
        self.band(
            w,
            0.,
            1.,
            gradient(direction, night.opacity(0.7), night.opacity(0.)),
        );
        self.band(w, 0.993, 1., gradient(direction, night.opacity(0.), night));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn stage_tracks_the_player_across_each_cue(cx: &mut gpui::TestAppContext) {
        struct Theatre(f32);
        impl gpui::Render for Theatre {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .relative()
                    .size_full()
                    .child(stage(self.0, true).debug_selector(|| "curtain".into()))
            }
        }
        let (view, cx) = cx.add_window_view(|_, _| Theatre(0.));
        for (width, height) in [(480., 270.), (1240., 760.), (1920., 804.)] {
            let screen = gpui::size(px(width), px(height));
            cx.simulate_resize(screen);
            for progress in [0., 0.36, 0.62, 0.85, 1.] {
                cx.update(|w, app| {
                    view.update(app, |v, cx| {
                        v.0 = progress;
                        cx.notify();
                    });
                    w.draw(app).clear(app);
                });
                assert_eq!(cx.debug_bounds("curtain").unwrap().size, screen);
            }
        }
    }

    #[test]
    fn curtain_sequence_respects_branding_and_reveals_the_entire_frame() {
        let still = Cue::at(0., false);
        assert_eq!((still.logo, still.caption, still.open), (0., 0., 0.));
        assert_eq!(Cue::at(3. / 8., true).logo, 1.);
        assert_eq!(Cue::at(3. / 8., false).logo, 0.);
        for branding in [true, false] {
            assert_eq!(Cue::at(5. / 8., branding).caption, 1.);
            assert_eq!(Cue::at(6. / 8., branding).open, 0.);
            assert_eq!(Cue::at(1., branding).open, 1.);
        }
    }

    #[test]
    fn fabric_closes_the_seam_and_never_reverses() {
        let bounds = Bounds::new(point(px(4.), px(5.)), gpui::size(px(480.), px(270.)));
        for right in [false, true] {
            let mut old = [bounds.center(); 4];
            for i in 0..=100 {
                let cue = Cue::at(i as f32 / 100., true);
                let next = Drape {
                    bounds,
                    right,
                    cue: &cue,
                }
                .edge(1.);
                for (new, prev) in next.iter().zip(old) {
                    if right {
                        assert!(new.x >= prev.x);
                    } else {
                        assert!(new.x <= prev.x);
                    }
                }
                if i == 100 {
                    assert_eq!(
                        next[0].x,
                        if right { bounds.right() } else { bounds.left() }
                    );
                }
                old = next;
            }
        }
    }
}
