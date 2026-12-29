//! Shared transport actions for the movie surface and Compact.
use gpui::{
    AccessibleAction, App, Context, FocusHandle, FontWeight, Hsla, IntoElement, MouseButton,
    RenderOnce, Role, Window, canvas, div, prelude::*, px, rgba, svg,
};
use hik_gpui::{
    HikUiState,
    motion::MotionFrame,
    widgets::{
        ButtonClick, HikTooltip, InteractionMotion, capture_left_press_release, paint_focus_ring,
    },
};
use std::{rc::Rc, time::Instant};

type Activate = Rc<dyn Fn(&ButtonClick, &mut Window, &mut App)>;

#[derive(Clone, Copy)]
enum Position {
    Footer,
    Centre { compact: bool },
    Skip(&'static str),
}

struct State {
    motion: InteractionMotion,
    focus: FocusHandle,
}

impl State {
    fn release(&mut self, cx: &mut Context<Self>) {
        if self.motion.cancel_press() {
            cx.notify();
        }
    }
    fn press(&mut self, cx: &mut Context<Self>) {
        if self.motion.set_pressed(true) {
            cx.notify();
        }
    }
}

#[derive(IntoElement)]
pub struct Transport {
    id: &'static str,
    label: &'static str,
    icon: &'static [u8],
    position: Position,
    focus: Option<FocusHandle>,
    anchor: Option<Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>>,
    active: bool,
    disabled: bool,
    action: Option<Activate>,
}

impl Transport {
    pub fn pill(id: &'static str, label: &'static str) -> Self {
        Self::new(id, label, b"").skip(label)
    }
    pub fn new(id: &'static str, label: &'static str, icon: &'static [u8]) -> Self {
        Self {
            id,
            label,
            icon,
            position: Position::Footer,
            focus: None,
            anchor: None,
            active: false,
            disabled: false,
            action: None,
        }
    }

    pub fn primary(mut self, compact: bool) -> Self {
        self.position = Position::Centre { compact };
        self
    }

    pub fn skip(mut self, text: &'static str) -> Self {
        self.position = Position::Skip(text);
        self
    }

    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn popup(
        mut self,
        anchor: Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
        active: bool,
    ) -> Self {
        self.anchor = Some(anchor);
        self.active = active;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ButtonClick, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.action = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Transport {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Preserve neutral ink on video except for active options. The footer sits on
        // the player's gradient, while central controls need their own fill.
        let (diameter, mark, rest, hover, ink) = match self.position {
            Position::Centre { compact } => (
                if compact { 46. } else { 62. },
                if compact { 22. } else { 28. },
                0xfffffff2,
                0xffffffff,
                0x101014ff,
            ),
            Position::Skip(_) => (40., 0., 0x090b128c, 0x292b34bc, 0xffffffff),
            Position::Footer => (32., 18., 0xffffff00, 0xffffff36, 0xffffffff),
        };
        let ui = HikUiState::snapshot(cx);
        let state = window.use_keyed_state(self.id, cx, |_, cx| State {
            motion: InteractionMotion::new(ui.motion.control_hover, ui.motion),
            focus: self
                .focus
                .unwrap_or_else(|| cx.focus_handle().tab_stop(true)),
        });
        let focus = state.read(cx).focus.clone();
        let disabled = self.disabled || self.action.is_none();
        let focused = !disabled && ui.shows_focus_ring(&focus, window);
        let clear: Hsla = rgba(0x00000000).into();
        let edge = if matches!(self.position, Position::Skip(_)) {
            rgba(0xffffff30).into()
        } else {
            clear
        };
        let ink = if self.active {
            // Light themes can supply dark ink, but the player gradient is always dark.
            let mut accent = ui.theme.slider_accent;
            accent.l = accent.l.max(0.68);
            accent
        } else {
            rgba(ink).into()
        };
        let (appearance, pressed) = state.update(cx, |s, _| {
            let sample = s.motion.sample(
                rgba(rest).into(),
                rgba(hover).into(),
                edge,
                edge,
                ink,
                ink,
                disabled,
                &ui,
                Instant::now(),
            );
            (sample, s.motion.pressed)
        });
        let mut motion = MotionFrame::new();
        motion.track(appearance.running);
        motion.finish(window);

        let radius = px(diameter / 2.);
        let glyph = match self.position {
            Position::Skip(text) => div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .line_height(px(16.))
                .child(text)
                .into_any_element(),
            _ => svg()
                .data(self.icon)
                .size(px(mark))
                .text_color(appearance.fg)
                .into_any_element(),
        };
        let face = div()
            .size_full()
            .relative()
            .top(px(appearance.offset_y))
            .rounded(radius)
            .border_1()
            .border_color(if focused {
                ui.theme.slider_accent
            } else {
                appearance.border
            })
            .bg(appearance.bg)
            .text_color(appearance.fg)
            .flex()
            .items_center()
            .justify_center()
            .child(glyph);
        let mut button = div()
            .id(self.id)
            .debug_selector(move || self.id.into())
            .accessibility_id(self.id)
            .role(Role::Button)
            .aria_label(self.label)
            .aria_disabled(disabled)
            .h(px(diameter))
            .w(px(match self.position {
                Position::Skip(text) if text.chars().count() > 3 => {
                    (26. + text.chars().count() as f32 * 7.).max(72.)
                }
                _ => diameter,
            }))
            .flex_none()
            .relative()
            .block_mouse_except_scroll()
            .child(face)
            .when_some(self.anchor, |el, anchor| {
                el.child(
                    canvas(move |b, _, _| anchor.set(b), |_, _, _, _| ())
                        .absolute()
                        .inset_0()
                        .size_full(),
                )
            });

        if disabled {
            return button.opacity(0.45);
        }
        if focused || pressed {
            let weak = state.downgrade();
            let ring = ui.theme.slider_accent;
            button = button.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if pressed {
                            capture_left_press_release(window, weak, State::release);
                        }
                        if focused {
                            paint_focus_ring(window, bounds, radius, ring);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        }
        let hover = state.clone();
        let down = state.clone();
        let key = state.clone();
        let click = state.clone();
        let action = self.action.expect("enabled transport");
        let a11y = action.clone();
        // GPUI maps Space and Enter to one click on release, including
        // cancellation on focus changes. The key listeners only drive motion.
        button = button
            .track_focus(&focus)
            .cursor_pointer()
            .on_hover(move |inside, _, cx| {
                hover.update(cx, |s, cx| {
                    if s.motion.set_hovered(*inside) {
                        cx.notify();
                    }
                })
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                down.update(cx, State::press)
            })
            .on_key_down(move |event, _, cx| {
                if !event.keystroke.modifiers.modified()
                    && matches!(event.keystroke.key.as_str(), "space" | "enter")
                {
                    key.update(cx, State::press);
                }
            })
            .on_key_up(move |_, _, cx| state.update(cx, State::release))
            .on_click(move |_, w, cx| {
                click.update(cx, State::release);
                action(&ButtonClick, w, cx);
            })
            .on_a11y_action(AccessibleAction::Click, move |_, w, cx| {
                a11y(&ButtonClick, w, cx)
            });
        HikTooltip::new(self.label).attach(button)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{KeyUpEvent, Keystroke, Render, TestAppContext, point};

    struct TestControls {
        focus: FocusHandle,
        presses: usize,
    }

    impl Render for TestControls {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            Transport::new("skip", "Skip forward 30 seconds", b"")
                .skip("+30")
                .track_focus(&self.focus)
                .disabled(self.presses >= 3)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.presses += 1;
                    cx.notify();
                }))
        }
    }

    #[gpui::test]
    fn one_activation_per_key_or_click_and_none_when_disabled(cx: &mut TestAppContext) {
        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (view, cx) = cx.add_window_view(|window, cx: &mut Context<TestControls>| {
            let focus = cx.focus_handle().tab_stop(true);
            window.focus(&focus, cx);
            TestControls { focus, presses: 0 }
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, app| {
            window.draw(app).clear(app);
            assert!(
                window
                    .debug_a11y_tree_json()
                    .unwrap()
                    .contains("Skip forward 30 seconds")
            );
        });
        for key in ["space", "enter"] {
            cx.simulate_keystrokes(key);
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            });
        }
        view.read_with(cx, |view, _| assert_eq!(view.presses, 2));
        for _ in 0..2 {
            cx.simulate_click(point(px(20.), px(20.)), Default::default());
            cx.update(|window, app| window.draw(app).clear(app));
        }
        view.read_with(cx, |view, _| assert_eq!(view.presses, 3));
    }
}
