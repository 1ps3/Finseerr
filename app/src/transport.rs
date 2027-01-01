//! Button faces for playback over video. Keep the hit targets stationary.
use gpui::{FontWeight, px, rgba};
use hik_gpui::{
    design::{Shadow, TextFace},
    widgets::{ButtonFace, Color, HikButton, HikTooltip, Radius},
};

fn round(height: f32) -> ButtonFace {
    ButtonFace::new()
        .height(px(height))
        .radius(Radius::Full)
        .border_width(px(0.))
        .shadow(Shadow::NONE)
        .text_color(Color::Hex(0xffffff))
}

pub(super) fn icon(id: &'static str, label: &'static str, icon: &'static [u8]) -> HikButton {
    // HIK claims clicks. Let wheel events reach the player's volume handler.
    crate::buttons::icon_button(id, label, icon).face(
        round(32.)
            .icon_size(px(18.))
            .fill(Color::CLEAR)
            .hover_fill(Color::Theme(|_| rgba(0xffffff36).into())),
    )
}

pub(super) fn primary(compact: bool) -> ButtonFace {
    round(if compact { 46. } else { 62. })
        .icon_size(px(if compact { 22. } else { 28. }))
        .fill(Color::Theme(|_| rgba(0xfffffff2).into()))
        .hover_fill(Color::Hex(0xffffff))
        .text_color(Color::Hex(0x101014))
}

pub(super) fn media(active: bool) -> ButtonFace {
    // The player gradient stays dark even in a light window.
    if active {
        ButtonFace::new().text_color(Color::Theme(|t| {
            let mut accent = t.slider_accent;
            accent.l = accent.l.max(0.68);
            accent
        }))
    } else {
        ButtonFace::new()
    }
}

pub(super) fn pill(id: &'static str, label: &'static str) -> HikButton {
    skip(id, label, label)
}

pub(super) fn skip(id: &'static str, label: &'static str, text: &'static str) -> HikButton {
    let len = text.chars().count();
    let width = if len > 3 {
        (26. + len as f32 * 7.).max(72.)
    } else {
        40.
    };
    HikButton::new(id, text)
        .aria_label(label)
        .tooltip(HikTooltip::new(label))
        .width(px(width))
        .face(
            round(40.)
                .padding(px(0.))
                .text(
                    TextFace::new()
                        .weight(FontWeight::SEMIBOLD)
                        .size(px(12.))
                        .line_height(px(16.)),
                )
                .fill(Color::Theme(|_| rgba(0x090b128c).into()))
                .hover_fill(Color::Theme(|_| rgba(0x292b34bc).into()))
                .border_width(px(1.))
                .border_color(Color::Theme(|_| rgba(0xffffff30).into())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, FocusHandle, IntoElement, KeyUpEvent, Keystroke, Render, TestAppContext, Window,
        point,
    };

    struct TestControls {
        focus: FocusHandle,
        presses: usize,
    }

    impl Render for TestControls {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            skip("skip", "Skip forward 30 seconds", "+30")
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
