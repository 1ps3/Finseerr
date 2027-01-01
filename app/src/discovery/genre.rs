//! Reusable multi-state genre filter chip for Discovery.
use gpui::{
    AccessibleAction, App, Context, FocusHandle, FontWeight, Hsla, IntoElement, KeyDownEvent,
    MouseButton, RenderOnce, Role, SharedString, Toggled, Window, canvas, div, prelude::*, px, svg,
};
use hik_gpui::{
    HikUiState,
    motion::MotionFrame,
    tokens::{HikTheme, mix_srgb, with_alpha},
    widgets::{InteractionMotion, capture_left_press_release, paint_focus_ring},
};
use std::{rc::Rc, time::Instant};

macro_rules! icon {
    ($name:literal) => {
        include_bytes!(concat!("../../../artwork/phosphor/", $name, ".svg")) as &'static [u8]
    };
}

const SVG_CHECK: &[u8] = icon!("check-circle");
const SVG_STAR: &[u8] = icon!("star");
const SVG_X: &[u8] = icon!("x");

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Choice {
    #[default]
    Off,
    Can,
    Must,
    Exclude,
}

impl Choice {
    pub(super) fn badge(self) -> Option<&'static [u8]> {
        match self {
            Self::Can => Some(SVG_CHECK),
            Self::Must => Some(SVG_STAR),
            Self::Exclude => Some(SVG_X),
            Self::Off => None,
        }
    }

    fn cycle(self) -> Self {
        match self {
            Self::Off => Self::Can,
            Self::Can => Self::Must,
            Self::Must | Self::Exclude => Self::Off,
        }
    }

    pub fn assign(self, mode: Self) -> Self {
        if self == mode { Self::Off } else { mode }
    }

    fn toggle_exclude(self) -> Self {
        match self {
            Self::Exclude => Self::Off,
            Self::Off | Self::Can | Self::Must => Self::Exclude,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Can => "Any of",
            Self::Must => "Must have",
            Self::Exclude => "Excluded",
        }
    }

    fn toggled(self) -> Toggled {
        match self {
            Self::Off => Toggled::False,
            Self::Must => Toggled::True,
            Self::Can | Self::Exclude => Toggled::Mixed,
        }
    }
}

pub const GENRES: &[&str] = &[
    "Action",
    "Adventure",
    "Animation",
    "Comedy",
    "Crime",
    "Documentary",
    "Drama",
    "Family",
    "Fantasy",
    "History",
    "Horror",
    "Music",
    "Mystery",
    "Romance",
    "Sci-Fi",
    "Thriller",
    "War",
    "Western",
    "TV Movie",
    "Kids",
    "News",
    "Reality",
    "Soap",
    "Talk",
];

const ICONS: &[&[u8]] = &[
    icon!("lightning"),
    icon!("compass"),
    icon!("paint-brush"),
    icon!("smiley"),
    icon!("detective"),
    icon!("video-camera"),
    icon!("mask-sad"),
    icon!("users-three"),
    icon!("magic-wand"),
    icon!("scroll"),
    icon!("ghost"),
    icon!("music-notes"),
    icon!("magnifying-glass"),
    icon!("heart"),
    icon!("planet"),
    icon!("pulse"),
    icon!("sword"),
    icon!("cactus"),
    icon!("television"),
    icon!("balloon"),
    icon!("newspaper"),
    icon!("broadcast"),
    icon!("heart-break"),
    icon!("chats"),
];

const _: () = assert!(GENRES.len() == ICONS.len());

type ChangeHandler = Rc<dyn Fn(&Choice, &mut Window, &mut App)>;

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

struct Palette {
    bg: Hsla,
    hover_bg: Hsla,
    border: Hsla,
    hover_border: Hsla,
    fg: Hsla,
    hover_fg: Hsla,
    icon: Option<Hsla>,
}

fn palette(choice: Choice, t: &HikTheme) -> Palette {
    let light = t.is_light_surface();
    let base = if light { t.bg_card } else { t.bg_panel };
    let base_hover = if light { t.ctrl_bg } else { t.bg_hover };
    match choice {
        Choice::Off => Palette {
            bg: base,
            hover_bg: base_hover,
            border: t.border,
            hover_border: t.border_strong,
            fg: t.text_secondary,
            hover_fg: t.text_primary,
            icon: None,
        },
        Choice::Can => {
            let accent = mix_srgb(t.glow_teal, t.glow_cyan, 0.5);
            Palette {
                bg: mix_srgb(accent, base, if light { 0.14 } else { 0.18 }),
                hover_bg: mix_srgb(accent, base_hover, if light { 0.20 } else { 0.26 }),
                border: with_alpha(accent, if light { 0.42 } else { 0.48 }),
                hover_border: with_alpha(accent, if light { 0.62 } else { 0.68 }),
                fg: t.text_primary,
                hover_fg: t.text_primary,
                icon: Some(mix_srgb(
                    accent,
                    t.text_primary,
                    if light { 0.72 } else { 0.82 },
                )),
            }
        }
        Choice::Must => {
            let accent = t.accent_warn;
            Palette {
                bg: mix_srgb(accent, base, if light { 0.14 } else { 0.20 }),
                hover_bg: mix_srgb(accent, base_hover, if light { 0.20 } else { 0.28 }),
                border: with_alpha(accent, if light { 0.46 } else { 0.52 }),
                hover_border: with_alpha(accent, if light { 0.68 } else { 0.72 }),
                fg: t.text_primary,
                hover_fg: t.text_primary,
                icon: Some(mix_srgb(
                    accent,
                    t.text_primary,
                    if light { 0.78 } else { 0.88 },
                )),
            }
        }
        Choice::Exclude => {
            let border_accent = if light { t.accent_danger } else { t.glow_red };
            let fg = mix_srgb(
                t.accent_danger_soft_fg,
                t.text_primary,
                if light { 0.65 } else { 0.55 },
            );
            Palette {
                bg: mix_srgb(t.accent_danger, base, if light { 0.13 } else { 0.22 }),
                hover_bg: mix_srgb(t.accent_danger, base_hover, if light { 0.20 } else { 0.30 }),
                border: with_alpha(border_accent, if light { 0.44 } else { 0.48 }),
                hover_border: with_alpha(border_accent, if light { 0.64 } else { 0.68 }),
                fg,
                hover_fg: fg,
                icon: Some(mix_srgb(
                    t.accent_danger_soft_fg,
                    t.text_primary,
                    if light { 0.82 } else { 0.85 },
                )),
            }
        }
    }
}

#[derive(IntoElement)]
struct GenreChip {
    id: SharedString,
    label: &'static str,
    tag: Option<&'static str>,
    icon: &'static [u8],
    choice: Choice,
    mode: Option<Choice>,
    focus: Option<FocusHandle>,
    theme: HikTheme,
    on_change: ChangeHandler,
}

impl RenderOnce for GenreChip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let ui = HikUiState::window_snapshot(window, cx);
        let t = self.theme;
        let supplied_focus = self.focus;
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| State {
            motion: InteractionMotion::new(ui.motion.control_hover, ui.motion),
            focus: supplied_focus
                .clone()
                .unwrap_or_else(|| cx.focus_handle().tab_stop(true)),
        });
        let focus = supplied_focus.unwrap_or_else(|| state.read(cx).focus.clone());
        let focused = ui.shows_focus_ring(&focus, window);
        let colors = palette(self.choice, &t);
        let (sample, pressed) = state.update(cx, |s, _| {
            let sample = s.motion.sample(
                colors.bg,
                colors.hover_bg,
                colors.border,
                colors.hover_border,
                colors.fg,
                colors.hover_fg,
                false,
                &ui,
                Instant::now(),
            );
            (sample, s.motion.pressed)
        });
        let mut motion = MotionFrame::new();
        motion.track(sample.running);
        motion.finish(window);

        let radius = px(14.);
        let icon_color = colors.icon.unwrap_or(sample.fg);
        let badge = self.choice.badge();
        let face = div()
            .relative()
            .top(px(sample.offset_y))
            .h_full()
            .px(px(10.))
            .rounded(radius)
            .bg(sample.bg)
            .border_1()
            .border_color(if focused {
                t.slider_accent
            } else {
                sample.border
            })
            .text_color(sample.fg)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .flex()
            .items_center()
            .gap(px(5.5))
            .child(
                svg()
                    .data(self.icon)
                    .size(px(14.))
                    .flex_none()
                    .text_color(icon_color),
            )
            .child(self.label)
            .when_some(self.tag, |el, tag| {
                el.child(
                    div()
                        .font_family("Geist Mono")
                        .text_size(px(9.5))
                        .text_color(sample.fg.opacity(0.62))
                        .child(tag),
                )
            })
            .when_some(badge, |el, glyph| {
                el.child(
                    svg()
                        .data(glyph)
                        .size(px(12.))
                        .flex_none()
                        .text_color(icon_color),
                )
            });

        let mut root = div()
            .id(self.id.clone())
            .debug_selector(|| self.id.to_string())
            .accessibility_id(self.id)
            .role(Role::Button)
            .aria_label(format!("{}, {}", self.label, self.choice.label()))
            .aria_description(if self.mode.is_some() {
                "Click to assign the selected genre role, or click again to clear. Right-click, Shift+Space, or Delete to toggle Exclude."
            } else {
                "Click to cycle Off, Any of, and Must have. Right-click, Shift+Space, or Delete to toggle Exclude."
            })
            .aria_keyshortcuts("Shift+Space Delete")
            .aria_toggled(self.choice.toggled())
            .track_focus(&focus)
            .relative()
            .flex_shrink_0()
            .h(px(28.))
            .cursor_pointer()
            .child(face);

        if focused || pressed {
            let weak = state.downgrade();
            let ring = t.slider_accent;
            root = root.child(
                div().absolute().inset_0().child(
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
                    .size_full(),
                ),
            );
        }

        let hover = state.clone();
        let down = state.clone();
        let key_down = state.clone();
        let key_up = state.clone();
        let click_state = state;
        let on_click = self.on_change.clone();
        let on_right = self.on_change.clone();
        let on_key = self.on_change.clone();
        let on_a11y = self.on_change;
        let choice = self.choice;
        let next_on_activate = self
            .mode
            .map_or_else(|| choice.cycle(), |m| choice.assign(m));

        root.on_hover(move |inside, _, cx| {
            hover.update(cx, |s, cx| {
                if s.motion.set_hovered(*inside) {
                    cx.notify();
                }
            });
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            down.update(cx, State::press);
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            cx.stop_propagation();
            on_right(&choice.toggle_exclude(), window, cx);
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let ks = &event.keystroke;
            let m = ks.modifiers;
            let no_cmd_alt_ctrl = !m.control && !m.alt && !m.platform;
            let toggle_exclude = no_cmd_alt_ctrl
                && ((ks.key == "space" && m.shift && !m.function)
                    || (ks.key == "delete" && !m.shift)
                    || (ks.key == "backspace" && !m.shift && !m.function));
            if toggle_exclude {
                cx.stop_propagation();
                window.prevent_default();
                if !event.is_held {
                    on_key(&choice.toggle_exclude(), window, cx);
                }
            } else if !m.modified() && matches!(ks.key.as_str(), "space" | "enter") {
                key_down.update(cx, State::press);
            }
        })
        .on_key_up(move |_, _, cx| key_up.update(cx, State::release))
        .on_click(move |_, window, cx| {
            click_state.update(cx, State::release);
            on_click(&next_on_activate, window, cx);
        })
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            on_a11y(&next_on_activate, window, cx);
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn button(
    index: usize,
    choice: Choice,
    mode: Choice,
    display_label: Option<&'static str>,
    tag: Option<&'static str>,
    focus: Option<FocusHandle>,
    t: &HikTheme,
    cx: &Context<crate::Session>,
) -> impl IntoElement + use<> {
    let on_change: ChangeHandler = Rc::new(cx.listener(move |v, next: &Choice, w, cx| {
        v.set_genre(index, *next, w, cx);
    }));
    GenreChip {
        id: SharedString::from(format!("genre-{index}")),
        label: display_label
            .or_else(|| GENRES.get(index).copied())
            .unwrap_or("Genre"),
        tag,
        icon: ICONS.get(index).copied().unwrap_or(SVG_STAR),
        choice,
        mode: Some(mode),
        focus,
        theme: *t,
        on_change,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{KeyUpEvent, Keystroke, Render, TestAppContext, VisualTestContext, point};
    use hik_gpui::tokens::{ThemeId, contrast_ratio, theme_tokens};

    #[test]
    fn choice_transitions_cover_cycle_and_exclude() {
        assert_eq!(Choice::default(), Choice::Off);
        assert_eq!(Choice::Off.cycle(), Choice::Can);
        assert_eq!(Choice::Can.cycle(), Choice::Must);
        assert_eq!(Choice::Must.cycle(), Choice::Off);
        assert_eq!(Choice::Exclude.cycle(), Choice::Off);

        assert_eq!(Choice::Off.toggle_exclude(), Choice::Exclude);
        assert_eq!(Choice::Can.toggle_exclude(), Choice::Exclude);
        assert_eq!(Choice::Must.toggle_exclude(), Choice::Exclude);
        assert_eq!(Choice::Exclude.toggle_exclude(), Choice::Off);
    }

    #[test]
    fn genres_and_icons_match_contract() {
        assert_eq!(GENRES.len(), 24);
        assert_eq!(ICONS.len(), 24);
        assert_eq!(GENRES[0], "Action");
        assert_eq!(GENRES[23], "Talk");
        for glyph in ICONS.iter().copied().chain([SVG_CHECK, SVG_STAR, SVG_X]) {
            assert!(glyph.starts_with(b"<svg "));
            assert!(glyph.ends_with(b"</svg>"));
        }
    }

    #[test]
    fn palette_meets_wcag_contrast_across_all_themes() {
        for id in ThemeId::ALL
            .into_iter()
            .chain([ThemeId::GlassLight, ThemeId::GlassDark])
        {
            let t = theme_tokens(id);
            for choice in [Choice::Off, Choice::Can, Choice::Must, Choice::Exclude] {
                let p = palette(choice, &t);
                assert!(
                    contrast_ratio(p.fg, p.bg) >= 4.5,
                    "{id:?} {choice:?} rest text"
                );
                assert!(
                    contrast_ratio(p.hover_fg, p.hover_bg) >= 4.5,
                    "{id:?} {choice:?} hover text"
                );
                if let Some(icon) = p.icon {
                    assert!(
                        contrast_ratio(icon, p.bg) >= 3.0,
                        "{id:?} {choice:?} rest icon"
                    );
                    assert!(
                        contrast_ratio(icon, p.hover_bg) >= 3.0,
                        "{id:?} {choice:?} hover icon"
                    );
                }
            }
        }
    }

    struct TestChip {
        choice: Choice,
    }

    impl Render for TestChip {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = HikUiState::snapshot(cx).theme;
            let on_change: ChangeHandler = Rc::new(cx.listener(|v, next: &Choice, _, cx| {
                v.choice = *next;
                cx.notify();
            }));
            div().flex().items_start().child(GenreChip {
                id: "genre-0".into(),
                label: GENRES[0],
                tag: None,
                icon: ICONS[0],
                choice: self.choice,
                mode: None,
                focus: None,
                theme: t,
                on_change,
            })
        }
    }

    #[gpui::test]
    fn chip_cycles_excludes_and_supports_keyboard_accessibility(cx: &mut TestAppContext) {
        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (view, cx) = cx.add_window_view(|_, _| TestChip {
            choice: Choice::Off,
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_accessibility_activation();
        draw(cx);
        cx.update(|w, _| {
            assert!(w.debug_a11y_tree_json().unwrap().contains("Action, Off"));
        });

        let pos = point(px(24.), px(14.));
        for expected in [Choice::Can, Choice::Must, Choice::Off] {
            cx.simulate_click(pos, Default::default());
            draw(cx);
            view.read_with(cx, |v, _| assert_eq!(v.choice, expected));
        }

        cx.simulate_mouse_down(pos, MouseButton::Right, Default::default());
        draw(cx);
        view.read_with(cx, |v, _| assert_eq!(v.choice, Choice::Exclude));
        cx.update(|w, _| {
            assert!(
                w.debug_a11y_tree_json()
                    .unwrap()
                    .contains("Action, Excluded")
            );
        });

        cx.simulate_click(pos, Default::default());
        draw(cx);
        view.read_with(cx, |v, _| assert_eq!(v.choice, Choice::Off));

        cx.simulate_mouse_down(pos, MouseButton::Right, Default::default());
        draw(cx);
        view.read_with(cx, |v, _| assert_eq!(v.choice, Choice::Exclude));
        cx.simulate_mouse_down(pos, MouseButton::Right, Default::default());
        draw(cx);
        view.read_with(cx, |v, _| assert_eq!(v.choice, Choice::Off));

        cx.update(|w, app| {
            w.focus_next(app);
            w.draw(app).clear(app);
        });
        for key in ["shift-space", "shift-space", "delete", "delete"] {
            let expected = if view.read_with(cx, |v, _| v.choice) == Choice::Exclude {
                Choice::Off
            } else {
                Choice::Exclude
            };
            cx.simulate_keystrokes(key);
            draw(cx);
            view.read_with(cx, |v, _| assert_eq!(v.choice, expected));
        }

        for (key, expected) in [("space", Choice::Can), ("enter", Choice::Must)] {
            cx.simulate_keystrokes(key);
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            });
            draw(cx);
            view.read_with(cx, |v, _| assert_eq!(v.choice, expected));
        }
    }
}
