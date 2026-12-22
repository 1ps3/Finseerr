//! HIK upgrade smoke test. Keep separate coverage for the product's actual workflow.
#![cfg(debug_assertions)]

use gpui::{
    Context, IntoElement, MouseButton, Render, TestAppContext, Window, div, point, prelude::*, px,
};
use hik_gpui::{
    HikConfig, HikUiState,
    tokens::ThemeId,
    widgets::{ButtonVariant, HikButton},
};

#[derive(Default)]
struct Actions(usize);

impl Render for Actions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .child(HikButton::new("hik-upgrade-back", "Back").on_click(|_, _, _| {}))
            .child(
                HikButton::new("hik-upgrade-add", "Add")
                    .variant(ButtonVariant::PrimaryCta)
                    .on_click(cx.listener(|view, _, _, _| view.0 += 1)),
            )
    }
}

#[gpui::test]
fn hik_inline_actions_match_and_commit_only_on_release(cx: &mut TestAppContext) {
    cx.update(|app| {
        hik_gpui::init(
            app,
            HikConfig {
                reduced_motion: true,
                ..Default::default()
            },
        )
    });
    let (view, cx) = cx.add_window_view(|_, _| Actions::default());
    cx.simulate_accessibility_activation();
    let mut reference = None;
    for theme in ThemeId::ALL.into_iter().chain([
        ThemeId::GlassLight,
        ThemeId::GlassDark,
        ThemeId::LiquidGlass,
    ]) {
        cx.update(|window, app| {
            HikUiState::set_theme(app, theme);
            window.draw(app).clear(app);
            let tree = window.last_a11y_tree_update().unwrap();
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.role() == gpui::Role::Button
                        && node.label() == Some("Add")
                        && node.supports_action(gpui::AccessibleAction::Click))
            );
        });
        let add = cx.debug_bounds("hik-upgrade-add").unwrap();
        let back = cx.debug_bounds("hik-upgrade-back").unwrap();
        assert_eq!(back.top(), add.top());
        assert_eq!(back.bottom(), add.bottom());
        assert!(back.right() <= add.left());
        assert_eq!(
            *reference.get_or_insert((add, back)),
            (add, back),
            "{theme:?}"
        );
        let (height, radius) = (24., 6.);
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            for target in [add, back] {
                assert_eq!(target.size.height, px(height));
                assert!(quads.iter().any(|q| {
                    q.bounds == target.scale(scale)
                        && !q.background.is_transparent()
                        && q.corner_radii == gpui::Corners::all(px(radius)).scale(scale)
                }));
            }
        });
        let before = view.read_with(cx, |v, _| v.0);
        let away = add.center() + point(px(0.), add.size.height * 2.);
        cx.simulate_mouse_down(add.center(), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(away, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(away, MouseButton::Left, Default::default());
        view.read_with(cx, |v, _| assert_eq!(v.0, before));
        cx.simulate_click(add.center(), Default::default());
        view.read_with(cx, |v, _| assert_eq!(v.0, before + 1));
    }
}
