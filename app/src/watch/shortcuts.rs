//! Native playback and window keyboard shortcuts plus the HIK shortcut reference modal.
use super::*;
use crate::timeline::VOLUME_STEP;
use gpui::{KeyDownEvent, Keystroke, Role, ScrollHandle};
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShortcutEntry {
    label: &'static str,
    keys: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShortcutGroup {
    title: &'static str,
    entries: &'static [ShortcutEntry],
}

const PLAYBACK_WIN: &[ShortcutEntry] = &[
    ShortcutEntry {
        label: "Play or pause",
        keys: &["Space"],
    },
    ShortcutEntry {
        label: "Seek back / forward 10 s",
        keys: &["←", "→"],
    },
    ShortcutEntry {
        label: "Seek back / forward 30 s",
        keys: &["Shift+←", "Shift+→"],
    },
    ShortcutEntry {
        label: "Jump to 0%–90%",
        keys: &["0–9"],
    },
    ShortcutEntry {
        label: "Previous / next frame (paused)",
        keys: &[",", "."],
    },
    ShortcutEntry {
        label: "Slower / faster playback",
        keys: &["[", "]"],
    },
    ShortcutEntry {
        label: "Reset playback speed (1×)",
        keys: &["\\"],
    },
];

const PLAYBACK_MAC: &[ShortcutEntry] = &[
    ShortcutEntry {
        label: "Play or pause",
        keys: &["Space"],
    },
    ShortcutEntry {
        label: "Seek back / forward 10 s",
        keys: &["←", "→"],
    },
    ShortcutEntry {
        label: "Seek back / forward 30 s",
        keys: &["⇧←", "⇧→"],
    },
    ShortcutEntry {
        label: "Jump to 0%–90%",
        keys: &["0–9"],
    },
    ShortcutEntry {
        label: "Previous / next frame (paused)",
        keys: &[",", "."],
    },
    ShortcutEntry {
        label: "Slower / faster playback",
        keys: &["[", "]"],
    },
    ShortcutEntry {
        label: "Reset playback speed (1×)",
        keys: &["\\"],
    },
];

const AUDIO_AND_SUBTITLES: &[ShortcutEntry] = &[
    ShortcutEntry {
        label: "Volume up / down",
        keys: &["↑", "↓"],
    },
    ShortcutEntry {
        label: "Mute or unmute",
        keys: &["M"],
    },
    ShortcutEntry {
        label: "Cycle audio track",
        keys: &["A"],
    },
    ShortcutEntry {
        label: "Toggle subtitles",
        keys: &["C"],
    },
    ShortcutEntry {
        label: "Playback speed",
        keys: &["P"],
    },
];

const PLAYER_VIEW: &[ShortcutEntry] = &[
    ShortcutEntry {
        label: "Toggle fullscreen",
        keys: &["F"],
    },
    ShortcutEntry {
        label: "Stats for Nerds",
        keys: &["I"],
    },
    ShortcutEntry {
        label: "Exit fullscreen or leave player",
        keys: &["Esc"],
    },
];

const APP_AND_WINDOW_WIN: &[ShortcutEntry] = &[
    ShortcutEntry {
        label: "Quick search",
        keys: &["Ctrl+K"],
    },
    ShortcutEntry {
        label: "Reload current page",
        keys: &["Ctrl+R"],
    },
    ShortcutEntry {
        label: "Settings",
        keys: &["Ctrl+,"],
    },
    ShortcutEntry {
        label: "Toggle sidebar",
        keys: &["Ctrl+B"],
    },
    ShortcutEntry {
        label: "Toggle Compact mode",
        keys: &["Ctrl+Shift+C"],
    },
    ShortcutEntry {
        label: "Reveal Compact controls",
        keys: &["F6"],
    },
    ShortcutEntry {
        label: "Keyboard shortcuts",
        keys: &["?"],
    },
    ShortcutEntry {
        label: "Previous / next Discovery shelf",
        keys: &["PgUp", "PgDn"],
    },
    ShortcutEntry {
        label: "Pick a Showdown movie",
        keys: &["1", "2"],
    },
    ShortcutEntry {
        label: "Undo a Showdown choice",
        keys: &["Ctrl+Z"],
    },
];

const APP_AND_WINDOW_MAC: &[ShortcutEntry] = &[
    ShortcutEntry {
        label: "Quick search",
        keys: &["⌘K"],
    },
    ShortcutEntry {
        label: "Reload current page",
        keys: &["⌘R"],
    },
    ShortcutEntry {
        label: "Settings",
        keys: &["⌘,"],
    },
    ShortcutEntry {
        label: "Toggle sidebar",
        keys: &["⌘B"],
    },
    ShortcutEntry {
        label: "Toggle Compact mode",
        keys: &["⇧⌘C"],
    },
    ShortcutEntry {
        label: "Reveal Compact controls",
        keys: &["F6"],
    },
    ShortcutEntry {
        label: "Keyboard shortcuts",
        keys: &["?"],
    },
    ShortcutEntry {
        label: "Previous / next Discovery shelf",
        keys: &["PgUp", "PgDn"],
    },
    ShortcutEntry {
        label: "Pick a Showdown movie",
        keys: &["1", "2"],
    },
    ShortcutEntry {
        label: "Undo a Showdown choice",
        keys: &["⌘Z"],
    },
    ShortcutEntry {
        label: "Toggle fullscreen",
        keys: &["⌃⌘F"],
    },
    ShortcutEntry {
        label: "Minimise window",
        keys: &["⌘M"],
    },
    ShortcutEntry {
        label: "Close window",
        keys: &["⌘W"],
    },
    ShortcutEntry {
        label: "Hide FinSeerr / others",
        keys: &["⌘H", "⌥⌘H"],
    },
    ShortcutEntry {
        label: "Quit FinSeerr",
        keys: &["⌘Q"],
    },
];

fn shortcut_groups(mac: bool) -> [ShortcutGroup; 4] {
    [
        ShortcutGroup {
            title: "PLAYBACK",
            entries: if mac { PLAYBACK_MAC } else { PLAYBACK_WIN },
        },
        ShortcutGroup {
            title: "AUDIO & SUBTITLES",
            entries: AUDIO_AND_SUBTITLES,
        },
        ShortcutGroup {
            title: "PLAYER VIEW",
            entries: PLAYER_VIEW,
        },
        ShortcutGroup {
            title: "APP & WINDOW",
            entries: if mac {
                APP_AND_WINDOW_MAC
            } else {
                APP_AND_WINDOW_WIN
            },
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppShortcut {
    Palette,
    Settings,
    Compact,
    Sidebar,
    Fullscreen,
    ShortcutsHelp,
    Back,
    Forward,
    Refresh,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PlayerShortcut {
    Escape,
    TogglePlay,
    Mute,
    PlaybackOptions,
    ToggleCaptions,
    ToggleFullscreen,
    ToggleStats,
    SeekBy(f64),
    VolumeBy(f64),
    CycleAudio,
    StepSpeed(i8),
    ResetSpeed,
    FrameStep(bool),
    SeekTenth(u8),
}

fn primary_modifier(mods: gpui::Modifiers, mac: bool) -> bool {
    if mac {
        mods.platform && !mods.control
    } else {
        mods.control && !mods.platform
    }
}

fn text_input_focused(w: &Window) -> bool {
    w.context_stack()
        .iter()
        .any(|ctx| ctx.contains("HikTextInput"))
}

fn is_question_mark(key: &Keystroke) -> bool {
    let m = key.modifiers;
    if m.platform || (m.control && !m.alt) {
        return false;
    }
    if !m.control && !m.alt && (key.key == "?" || (key.key == "/" && m.shift)) {
        return true;
    }
    key.key_char.as_deref() == Some("?")
}

fn classify_app_shortcut(
    key: &Keystroke,
    is_held: bool,
    mac: bool,
    text_focused: bool,
) -> Option<AppShortcut> {
    if is_held {
        return None;
    }
    if primary_modifier(key.modifiers, mac) && !key.modifiers.alt {
        return match (key.key.as_str(), key.modifiers.shift) {
            ("k", false) => Some(AppShortcut::Palette),
            (",", false) => Some(AppShortcut::Settings),
            ("c", true) => Some(AppShortcut::Compact),
            ("r", false) => Some(AppShortcut::Refresh),
            ("[", false) if mac => Some(AppShortcut::Back),
            ("]", false) if mac => Some(AppShortcut::Forward),
            _ => None,
        };
    }
    if !mac
        && !text_focused
        && key.modifiers.alt
        && !key.modifiers.control
        && !key.modifiers.platform
        && !key.modifiers.shift
    {
        return match key.key.as_str() {
            "left" => Some(AppShortcut::Back),
            "right" => Some(AppShortcut::Forward),
            _ => None,
        };
    }
    if !text_focused && is_question_mark(key) {
        return Some(AppShortcut::ShortcutsHelp);
    }
    None
}

fn matches_symbol(key: &Keystroke, symbol: &str) -> bool {
    let m = key.modifiers;
    (key.key == symbol && !m.shift) || (m.shift && key.key_char.as_deref() == Some(symbol))
}

fn digit_key(key: &Keystroke) -> Option<u8> {
    let m = key.modifiers;
    if !m.shift && key.key.len() == 1 {
        let b = key.key.as_bytes()[0];
        if b.is_ascii_digit() {
            return Some(b - b'0');
        }
    }
    if m.shift
        && let Some(ch) = key.key_char.as_deref()
        && ch.len() == 1
    {
        let b = ch.as_bytes()[0];
        if b.is_ascii_digit() {
            return Some(b - b'0');
        }
    }
    None
}

fn classify_player_shortcut(
    key: &Keystroke,
    is_held: bool,
    range_focused: bool,
    allow_space: bool,
) -> Option<PlayerShortcut> {
    let m = key.modifiers;
    if m.platform || (m.control && !m.alt) {
        return None;
    }
    if m.alt {
        if is_held {
            return None;
        }
        return match key.key_char.as_deref() {
            Some("[") => Some(PlayerShortcut::StepSpeed(-1)),
            Some("]") => Some(PlayerShortcut::StepSpeed(1)),
            Some("\\") => Some(PlayerShortcut::ResetSpeed),
            _ => None,
        };
    }

    match key.key.as_str() {
        "left" if !range_focused => {
            return Some(PlayerShortcut::SeekBy(if m.shift { -30. } else { -10. }));
        }
        "right" if !range_focused => {
            return Some(PlayerShortcut::SeekBy(if m.shift { 30. } else { 10. }));
        }
        "up" if !range_focused && !m.shift => return Some(PlayerShortcut::VolumeBy(VOLUME_STEP)),
        "down" if !range_focused && !m.shift => {
            return Some(PlayerShortcut::VolumeBy(-VOLUME_STEP));
        }
        _ => {}
    }

    if matches_symbol(key, ",") {
        return Some(PlayerShortcut::FrameStep(false));
    }
    if matches_symbol(key, ".") {
        return Some(PlayerShortcut::FrameStep(true));
    }
    if !is_held {
        if matches_symbol(key, "[") {
            return Some(PlayerShortcut::StepSpeed(-1));
        }
        if matches_symbol(key, "]") {
            return Some(PlayerShortcut::StepSpeed(1));
        }
        if matches_symbol(key, "\\") {
            return Some(PlayerShortcut::ResetSpeed);
        }
        if let Some(digit) = digit_key(key) {
            return Some(PlayerShortcut::SeekTenth(digit));
        }
    }

    if m.shift {
        return None;
    }
    match key.key.as_str() {
        "escape" => Some(PlayerShortcut::Escape),
        // A focused transport button gets its own click from GPUI on key-up.
        "space" if !is_held && allow_space => Some(PlayerShortcut::TogglePlay),
        "m" if !is_held => Some(PlayerShortcut::Mute),
        "p" if !is_held => Some(PlayerShortcut::PlaybackOptions),
        "c" if !is_held => Some(PlayerShortcut::ToggleCaptions),
        "f" if !is_held => Some(PlayerShortcut::ToggleFullscreen),
        "i" if !is_held => Some(PlayerShortcut::ToggleStats),
        "a" if !is_held => Some(PlayerShortcut::CycleAudio),
        _ => None,
    }
}

fn next_speed_percent(current_speed: f64, delta: i8) -> u16 {
    let steps = super::media::SPEEDS;
    let current = if current_speed.is_finite() && current_speed > 0. {
        current_speed * 100.
    } else {
        100.
    };
    if delta < 0 {
        steps
            .iter()
            .rev()
            .copied()
            .find(|&step| f64::from(step) < current - 0.5)
            .unwrap_or(steps[0])
    } else {
        steps
            .iter()
            .copied()
            .find(|&step| f64::from(step) > current + 0.5)
            .unwrap_or(steps[steps.len() - 1])
    }
}

fn speed_toast_label(percent: u16) -> String {
    if percent == 100 {
        "Playback speed: Normal · 1×".into()
    } else {
        format!("Playback speed: {}×", f32::from(percent) / 100.)
    }
}

fn tenth_seek_target(digit: u8, duration: f64) -> Option<f64> {
    if digit > 9 || !duration.is_finite() || duration <= 0. {
        return None;
    }
    Some(duration * (f64::from(digit) / 10.))
}

fn next_audio_index(tracks: &[player::Track]) -> Option<usize> {
    if tracks.is_empty() {
        return None;
    }
    let current = tracks.iter().position(|t| t.selected);
    Some(match current {
        Some(index) => (index + 1) % tracks.len(),
        None => 0,
    })
}

impl Session {
    fn feature_active(&self) -> bool {
        self.showing_player()
            && !self.watch.screening.pre_show()
            && !self.watch.screening.in_break()
            && (self.watch.engine.is_some() || self.watch.image.is_some())
    }

    fn media_active(&self) -> bool {
        self.feature_active()
            || (self.showing_player() && self.watch.screening.preview_engine().is_some())
    }

    fn shortcut_toast(
        &mut self,
        key: &'static str,
        message: impl Into<gpui::SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.alerts.host.update(cx, |host, cx| {
            host.push_with_options(Some(key.into()), message, ToastTone::Neutral, 1800, cx);
        });
    }

    fn adjust_volume(&mut self, delta: f64, cx: &mut Context<Self>) {
        let current = self.watch.volume.read(cx).value();
        let next = (current + delta).round().clamp(0., 100.);
        self.watch
            .volume
            .update(cx, |s, cx| s.sync(next, 100., true, cx));
        self.watch.set_volume(next);
        let label = if next <= 0. {
            "Volume: Muted".into()
        } else {
            format!("Volume: {next:.0}%")
        };
        self.shortcut_toast("shortcut-volume", label, cx);
        cx.notify();
    }

    fn cycle_audio(&mut self, cx: &mut Context<Self>) {
        let Some(next_idx) = next_audio_index(&self.watch.active_tracks().audio) else {
            self.shortcut_toast("shortcut-audio", "No audio tracks available.", cx);
            self.watch.show();
            cx.notify();
            return;
        };
        let (target_id, label, already_only) = {
            let tracks = &mut Arc::make_mut(self.watch.active_tracks_mut()).audio;
            let target_id = tracks[next_idx].id;
            let label = tracks[next_idx].label.clone();
            let already_only = tracks.len() == 1 && tracks[0].selected;
            if !already_only {
                for (index, track) in tracks.iter_mut().enumerate() {
                    track.selected = index == next_idx;
                }
            }
            (target_id, label, already_only)
        };
        if !already_only && let Some(engine) = self.watch.active_engine() {
            engine.select_audio(target_id);
        }
        let message = if already_only {
            format!("Audio: {label} (only track)")
        } else {
            format!("Audio: {label}")
        };
        self.shortcut_toast("shortcut-audio", message, cx);
        self.watch.show();
        cx.notify();
    }

    pub(super) fn set_speed_percent(&mut self, percent: u16, cx: &mut Context<Self>) {
        self.apply_speed(percent, cx);
        self.shortcut_toast("shortcut-speed", speed_toast_label(percent), cx);
    }

    pub(super) fn apply_speed(&mut self, percent: u16, cx: &mut Context<Self>) {
        let speed = f64::from(percent) / 100.;
        if let Some(engine) = self.watch.active_engine() {
            engine.speed(speed);
        }
        if self.watch.screening.preview_engine().is_none() {
            self.watch.pending_switch_speed =
                if self.media.switching_quality || !self.watch.state.tracks.loaded {
                    Some(speed)
                } else {
                    None
                };
        }
        Arc::make_mut(self.watch.active_tracks_mut()).speed = speed;
        self.watch.show();
        cx.notify();
    }

    fn step_speed(&mut self, delta: i8, cx: &mut Context<Self>) {
        let percent = next_speed_percent(self.watch.active_tracks().speed, delta);
        self.set_speed_percent(percent, cx);
    }

    // Route reload before a focused child control can consume the keystroke.
    pub(crate) fn capture_refresh(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "r" && self.handle_app_shortcut(event, w, cx) {
            cx.stop_propagation();
        }
    }

    /// Handles window/app-level shortcuts (`?`, `Ctrl+Shift+C`/`Cmd+Shift+C`,
    /// and `Ctrl+K`/`Cmd+K` or `Ctrl+,`/`Cmd+,` where HIK's standard toolbar
    /// listener is absent, such as Compact and fullscreen player modes).
    pub(crate) fn handle_app_shortcut(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.quitting || self.waiting_for_auth_quit {
            return false;
        }
        let Some(action) = classify_app_shortcut(
            &event.keystroke,
            event.is_held,
            cfg!(target_os = "macos"),
            text_input_focused(w),
        ) else {
            return false;
        };
        self.run_app_shortcut(action, w, cx)
    }

    pub(crate) fn run_app_shortcut(
        &mut self,
        action: AppShortcut,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.quitting || self.waiting_for_auth_quit {
            return false;
        }
        let top = self.shell.overlays().top(cx);
        match action {
            AppShortcut::Palette => {
                if !self.shell.available(ShellAction::Palette, cx) {
                    return false;
                }
                if top == Some(OverlayKind::CommandPalette) {
                    self.shell.overlays().dismiss(w, cx);
                    cx.notify();
                    true
                } else if !self.shell.overlays().has_modal(cx) {
                    self.dispatch_shell_action(ShellAction::Palette, w, cx)
                } else {
                    false
                }
            }
            AppShortcut::Settings => {
                if !self.shell.available(ShellAction::Settings, cx) {
                    return false;
                }
                let dismiss = match top {
                    Some(OverlayKind::Dialog) => {
                        self.shell.overlays().is_open(self.settings.entity_id(), cx)
                    }
                    Some(kind) => kind.is_transient_popup(),
                    None => false,
                };
                if dismiss {
                    self.shell.overlays().dismiss(w, cx);
                    cx.notify();
                    true
                } else if !self.shell.overlays().has_modal(cx) {
                    self.dispatch_shell_action(ShellAction::Settings, w, cx)
                } else {
                    false
                }
            }
            AppShortcut::Compact => {
                if top.is_some()
                    // On macOS HIK leaves the Space and waits for AppKit to
                    // settle before saving the normal window size.
                    || (!cfg!(target_os = "macos") && crate::platform::fullscreen(w))
                    || !self.shell.available(ShellAction::Compact, cx)
                {
                    return false;
                }
                self.dispatch_shell_action(ShellAction::Compact, w, cx)
            }
            AppShortcut::Sidebar => {
                if top.is_some() || !self.shell.available(ShellAction::Sidebar, cx) {
                    return false;
                }
                self.dispatch_shell_action(ShellAction::Sidebar, w, cx)
            }
            AppShortcut::Fullscreen => {
                if self.shell.is_compact() || w.has_active_prompt() {
                    return false;
                }
                if self.showing_player() {
                    self.watch.show();
                }
                crate::platform::toggle_fullscreen(w);
                cx.notify();
                true
            }
            AppShortcut::ShortcutsHelp => {
                if top.is_some() {
                    return false;
                }
                self.open_shortcuts(w, cx);
                true
            }
            AppShortcut::Back => {
                if top.is_some() || !self.can_go_back() {
                    return false;
                }
                self.history_back(w, cx);
                true
            }
            AppShortcut::Forward => {
                if top.is_some() || !self.can_go_forward() {
                    return false;
                }
                self.history_forward(w, cx);
                true
            }
            AppShortcut::Refresh => {
                if top.is_some() || !self.refresh_button_state().1 {
                    return false;
                }
                self.refresh_active_page(w, cx);
                true
            }
        }
    }

    pub(crate) fn open_shortcuts(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting || self.shell.overlays().has_modal(cx) {
            return;
        }
        self.discovery.dismiss_filters();
        let done = cx.focus_handle().tab_stop(true);
        let scroll = ScrollHandle::new();
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, done.clone(), w.focused(cx)),
            w,
            cx,
            move |v, _, w, cx| v.shortcuts_panel(&done, &scroll, w, cx),
        );
    }

    fn shortcuts_panel(
        &self,
        done: &FocusHandle,
        scroll: &ScrollHandle,
        w: &Window,
        cx: &Context<Self>,
    ) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let groups = shortcut_groups(cfg!(target_os = "macos"));
        let mut body = div().flex().flex_col().w_full().gap(px(14.));
        let mut row_index = 0usize;
        for group in groups {
            let mut section = div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(4.))
                .child(div().pb(px(2.)).child(hik_eyebrow(group.title, t)));
            for entry in group.entries {
                let mut caps = div().flex().items_center().gap(px(4.)).flex_none();
                for &cap in entry.keys {
                    caps = caps.child(hik_kbd(cap, t));
                }
                section = section.child(
                    div()
                        .id(("shortcut-row", row_index))
                        .role(Role::Group)
                        .aria_label(format!("{}: {}", entry.label, entry.keys.join(" / ")))
                        .flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .py(px(3.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .text_color(t.text_primary)
                                .child(entry.label),
                        )
                        .child(caps),
                );
                row_index += 1;
            }
            body = body.child(section);
        }
        body = body.child(
            div()
                .pt(px(2.))
                .text_size(px(12.))
                .text_color(t.text_secondary)
                .child("Press ? or Esc to close."),
        );

        let card = div()
            .id("shortcuts-panel")
            .debug_selector(|| "shortcuts-panel".into())
            .accessibility_id("shortcuts-panel")
            .role(Role::Dialog)
            .aria_label("Keyboard shortcuts")
            .a11y_synthetic_children(|tree| tree.parent_node().set_modal())
            .w_full()
            .max_w(px(540.))
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(t.text_primary)
            .border_1()
            .border_color(t.border_strong)
            .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
            .shadow(t.float_shadows())
            .on_key_down(cx.listener(|v, event: &KeyDownEvent, w, cx| {
                if !event.is_held && is_question_mark(&event.keystroke) {
                    v.shell.overlays().dismiss(w, cx);
                    if v.showing_player() {
                        v.watch.show();
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px(px(16.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Keyboard shortcuts"),
                    )
                    .child(
                        HikButton::new("shortcuts-done", "Done")
                            .track_focus(done)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.shell.overlays().dismiss(w, cx);
                                if v.page == PageId::Player {
                                    v.watch.show();
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                HikScrollArea::new("shortcuts-scroll", scroll)
                    .max_height(px(
                        (w.viewport_size().height.as_f32() - 124.).clamp(120., 480.)
                    ))
                    .padding_trbl(px(14.), px(16.), px(16.), px(16.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .content(body),
            );
        Panel::new(card, FocusTrap::new([done.clone()]))
    }

    fn apply_player_shortcut(
        &mut self,
        action: PlayerShortcut,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            PlayerShortcut::Escape => {
                if crate::platform::fullscreen(w) {
                    self.watch.show();
                    crate::platform::toggle_fullscreen(w);
                    cx.notify();
                } else if self.shell.is_compact() {
                    self.dispatch_shell_action(ShellAction::Compact, w, cx);
                } else {
                    self.back_to_library(w, cx);
                }
            }
            PlayerShortcut::TogglePlay => self.toggle_movie(cx),
            PlayerShortcut::Mute => self.mute(cx),
            PlayerShortcut::PlaybackOptions => {
                self.watch.show();
                self.open_media(w, cx);
                cx.notify();
            }
            PlayerShortcut::ToggleCaptions => self.toggle_captions(cx),
            PlayerShortcut::ToggleFullscreen => {
                if self.shell.is_compact() {
                    return false;
                }
                self.watch.show();
                crate::platform::toggle_fullscreen(w);
                cx.notify();
            }
            PlayerShortcut::ToggleStats => {
                if self.shell.is_compact() || !self.feature_active() {
                    return false;
                }
                self.toggle_stats_overlay(cx);
            }
            PlayerShortcut::SeekBy(delta) => {
                if delta > 0. && self.watch.screening.dismiss_end_card_if_open() {
                    cx.notify();
                    return true;
                }
                self.skip(delta, cx);
            }
            PlayerShortcut::VolumeBy(delta) => self.adjust_volume(delta, cx),
            PlayerShortcut::CycleAudio => {
                if !self.media_active() {
                    return false;
                }
                self.cycle_audio(cx);
            }
            PlayerShortcut::StepSpeed(delta) => {
                if !self.media_active() || self.watch_together_controls_playback() {
                    return false;
                }
                self.step_speed(delta, cx);
            }
            PlayerShortcut::ResetSpeed => {
                if !self.media_active() || self.watch_together_controls_playback() {
                    return false;
                }
                self.set_speed_percent(100, cx);
            }
            PlayerShortcut::FrameStep(forward) => {
                let paused = self
                    .watch
                    .screening
                    .preview_paused()
                    .unwrap_or(self.watch.state.paused);
                if !self.media_active() || !paused || (!forward && !self.watch.can_seek()) {
                    return false;
                }
                if let Some(engine) = self.watch.active_engine() {
                    engine.frame_step(forward);
                }
                self.watch.show();
                cx.notify();
            }
            PlayerShortcut::SeekTenth(digit) => {
                let (_, duration) = self.watch.active_position_duration();
                let Some(target) = tenth_seek_target(digit, duration) else {
                    return false;
                };
                if !self.watch.can_seek() {
                    return false;
                }
                self.seek_player_or_trailer(target, cx);
                cx.notify();
            }
        }
        true
    }

    pub fn player_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if !self.showing_player() || self.quitting {
            return;
        }
        if self.handle_app_shortcut(event, w, cx) {
            cx.stop_propagation();
            return;
        }
        if self.shell.overlays().top(cx).is_some() || text_input_focused(w) {
            return;
        }
        if self.handle_recovery_key(event, w, cx) {
            return;
        }
        // HIK focuses the shell on a mode change. Once F6 moves focus to a
        // window action, its Escape and activation keys belong to the shell.
        let shell_focus = self.shell.focus_handle(cx).is_focused(w);
        if !shell_focus && !self.watch.area.contains_focused(w, cx) {
            return;
        }
        let range = self.watch.seek.focus_handle(cx).is_focused(w)
            || self.watch.volume.focus_handle(cx).is_focused(w);
        let allow_space = shell_focus || self.watch.area.is_focused(w) || range;
        let Some(action) =
            classify_player_shortcut(&event.keystroke, event.is_held, range, allow_space)
        else {
            return;
        };
        if action != PlayerShortcut::Escape
            && self.watch.engine.is_none()
            && self.watch.image.is_none()
        {
            return;
        }
        if !self.apply_player_shortcut(action, w, cx) {
            return;
        }
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(source: &'static str) -> Keystroke {
        Keystroke::parse(source).unwrap()
    }

    #[test]
    fn player_key_classification_covers_all_bindings_and_conflicts() {
        assert_eq!(
            classify_player_shortcut(&ks("left"), false, false, true),
            Some(PlayerShortcut::SeekBy(-10.))
        );
        assert_eq!(
            classify_player_shortcut(&ks("right"), false, false, true),
            Some(PlayerShortcut::SeekBy(10.))
        );
        assert_eq!(
            classify_player_shortcut(&ks("shift-left"), false, false, true),
            Some(PlayerShortcut::SeekBy(-30.))
        );
        assert_eq!(
            classify_player_shortcut(&ks("shift-right"), false, false, true),
            Some(PlayerShortcut::SeekBy(30.))
        );
        assert_eq!(
            classify_player_shortcut(&ks("up"), false, false, true),
            Some(PlayerShortcut::VolumeBy(VOLUME_STEP))
        );
        assert_eq!(
            classify_player_shortcut(&ks("down"), false, false, true),
            Some(PlayerShortcut::VolumeBy(-VOLUME_STEP))
        );
        assert_eq!(
            classify_player_shortcut(&ks("shift-up"), false, false, true),
            None
        );

        // Focused timeline or volume slider owns arrow keys.
        for arrow in ["left", "right", "shift-left", "shift-right", "up", "down"] {
            assert_eq!(
                classify_player_shortcut(&ks(arrow), false, true, true),
                None
            );
        }
        // Focused transport button owns Space; area/range focus allows Space.
        assert_eq!(
            classify_player_shortcut(&ks("space"), false, false, false),
            None
        );
        assert_eq!(
            classify_player_shortcut(&ks("space"), false, true, true),
            Some(PlayerShortcut::TogglePlay)
        );

        // Preserved and new single-key shortcuts.
        assert_eq!(
            classify_player_shortcut(&ks("a"), false, false, true),
            Some(PlayerShortcut::CycleAudio)
        );
        assert_eq!(
            classify_player_shortcut(&ks("["), false, false, true),
            Some(PlayerShortcut::StepSpeed(-1))
        );
        assert_eq!(
            classify_player_shortcut(&ks("]"), false, false, true),
            Some(PlayerShortcut::StepSpeed(1))
        );
        assert_eq!(
            classify_player_shortcut(&ks("\\"), false, false, true),
            Some(PlayerShortcut::ResetSpeed)
        );
        assert_eq!(
            classify_player_shortcut(&ks(","), false, false, true),
            Some(PlayerShortcut::FrameStep(false))
        );
        assert_eq!(
            classify_player_shortcut(&ks("."), false, false, true),
            Some(PlayerShortcut::FrameStep(true))
        );
        for (idx, digit) in ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                classify_player_shortcut(&ks(digit), false, false, true),
                Some(PlayerShortcut::SeekTenth(idx as u8))
            );
        }
        assert_eq!(
            classify_player_shortcut(&ks("m"), false, false, true),
            Some(PlayerShortcut::Mute)
        );
        assert_eq!(
            classify_player_shortcut(&ks("p"), false, false, true),
            Some(PlayerShortcut::PlaybackOptions)
        );
        assert_eq!(
            classify_player_shortcut(&ks("c"), false, false, true),
            Some(PlayerShortcut::ToggleCaptions)
        );
        assert_eq!(
            classify_player_shortcut(&ks("f"), false, false, true),
            Some(PlayerShortcut::ToggleFullscreen)
        );
        assert_eq!(
            classify_player_shortcut(&ks("i"), false, false, true),
            Some(PlayerShortcut::ToggleStats)
        );
        assert_eq!(
            classify_player_shortcut(&ks("escape"), false, false, true),
            Some(PlayerShortcut::Escape)
        );

        // Shifted punctuation and Ctrl/Cmd/Alt chords do not collide with playback keys.
        for ignored in [
            "shift-,",
            "shift-.",
            "shift-1",
            "shift-[",
            "shift-\\",
            "ctrl-c",
            "cmd-c",
            "ctrl-shift-c",
            "cmd-shift-c",
            "ctrl-,",
            "cmd-,",
            "alt-left",
        ] {
            assert_eq!(
                classify_player_shortcut(&ks(ignored), false, false, true),
                None,
                "unexpected match for {ignored}"
            );
        }

        // AltGr / international layout characters for speed brackets and backslash.
        let altgr_bracket = Keystroke {
            modifiers: gpui::Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
            key: "8".into(),
            key_char: Some("[".into()),
        };
        assert_eq!(
            classify_player_shortcut(&altgr_bracket, false, false, true),
            Some(PlayerShortcut::StepSpeed(-1))
        );

        // One-shot keys ignore held repeats; seek, volume and frame step allow repeats.
        assert_eq!(classify_player_shortcut(&ks("a"), true, false, true), None);
        assert_eq!(classify_player_shortcut(&ks("]"), true, false, true), None);
        assert_eq!(classify_player_shortcut(&ks("5"), true, false, true), None);
        assert_eq!(
            classify_player_shortcut(&ks("right"), true, false, true),
            Some(PlayerShortcut::SeekBy(10.))
        );
        assert_eq!(
            classify_player_shortcut(&ks("."), true, false, true),
            Some(PlayerShortcut::FrameStep(true))
        );
    }

    #[test]
    fn reload_uses_the_platform_modifier_and_ignores_repeats() {
        for (mac, key, other) in [(false, "ctrl-r", "cmd-r"), (true, "cmd-r", "ctrl-r")] {
            assert_eq!(
                classify_app_shortcut(&ks(key), false, mac, true),
                Some(AppShortcut::Refresh)
            );
            assert_eq!(classify_app_shortcut(&ks(key), true, mac, false), None);
            assert_eq!(classify_app_shortcut(&ks(other), false, mac, false), None);
        }
    }

    #[test]
    fn app_shortcut_classification_respects_platform_and_text_fields() {
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-k"), false, false, true),
            Some(AppShortcut::Palette)
        );
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-,"), false, false, true),
            Some(AppShortcut::Settings)
        );
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-shift-c"), false, false, false),
            Some(AppShortcut::Compact)
        );
        assert_eq!(
            classify_app_shortcut(&ks("cmd-k"), false, false, false),
            None
        );
        assert_eq!(
            classify_app_shortcut(&ks("cmd-,"), false, false, false),
            None
        );
        assert_eq!(
            classify_app_shortcut(&ks("cmd-shift-c"), false, false, false),
            None
        );

        assert_eq!(
            classify_app_shortcut(&ks("cmd-k"), false, true, true),
            Some(AppShortcut::Palette)
        );
        assert_eq!(
            classify_app_shortcut(&ks("cmd-,"), false, true, true),
            Some(AppShortcut::Settings)
        );
        assert_eq!(
            classify_app_shortcut(&ks("cmd-shift-c"), false, true, false),
            Some(AppShortcut::Compact)
        );
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-k"), false, true, false),
            None
        );
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-,"), false, true, false),
            None
        );
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-shift-c"), false, true, false),
            None
        );

        // Plain Copy shortcuts never trigger Compact.
        assert_eq!(
            classify_app_shortcut(&ks("ctrl-c"), false, false, false),
            None
        );
        assert_eq!(
            classify_app_shortcut(&ks("cmd-c"), false, true, false),
            None
        );

        // Question mark opens reference outside text fields only.
        for q in [ks("?"), ks("shift-/"), ks("shift-?")] {
            assert_eq!(
                classify_app_shortcut(&q, false, false, false),
                Some(AppShortcut::ShortcutsHelp)
            );
            assert_eq!(classify_app_shortcut(&q, false, false, true), None);
        }
        let intl_question = Keystroke {
            modifiers: gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
            key: "ß".into(),
            key_char: Some("?".into()),
        };
        assert_eq!(
            classify_app_shortcut(&intl_question, false, false, false),
            Some(AppShortcut::ShortcutsHelp)
        );
        assert_eq!(classify_app_shortcut(&ks("/"), false, false, false), None);
    }

    #[test]
    fn speed_steps_tenth_seek_and_audio_cycle_helpers_match_bounds() {
        assert_eq!(next_speed_percent(1.0, 1), 110);
        assert_eq!(next_speed_percent(1.1, 1), 125);
        assert_eq!(next_speed_percent(3.0, 1), 300);
        assert_eq!(next_speed_percent(1.0, -1), 90);
        assert_eq!(next_speed_percent(0.25, -1), 25);
        assert_eq!(next_speed_percent(1.33, -1), 125);
        assert_eq!(next_speed_percent(1.33, 1), 150);
        assert_eq!(next_speed_percent(f64::NAN, 1), 110);
        assert_eq!(speed_toast_label(100), "Playback speed: Normal · 1×");
        assert_eq!(speed_toast_label(125), "Playback speed: 1.25×");

        assert_eq!(tenth_seek_target(0, 200.), Some(0.));
        assert_eq!(tenth_seek_target(5, 200.), Some(100.));
        assert_eq!(tenth_seek_target(9, 200.), Some(180.));
        assert_eq!(tenth_seek_target(10, 200.), None);
        assert_eq!(tenth_seek_target(3, 0.), None);
        assert_eq!(tenth_seek_target(3, f64::NAN), None);

        let make = |id, selected| player::Track {
            id,
            language: "eng".into(),
            label: format!("Track {id}"),
            english: true,
            bitmap: false,
            selected,
        };
        assert_eq!(next_audio_index(&[]), None);
        assert_eq!(next_audio_index(&[make(1, true)]), Some(0));
        assert_eq!(next_audio_index(&[make(1, false), make(2, false)]), Some(0));
        assert_eq!(next_audio_index(&[make(1, true), make(2, false)]), Some(1));
        assert_eq!(next_audio_index(&[make(1, false), make(2, true)]), Some(0));
    }

    #[test]
    fn shortcut_reference_lists_platform_keycaps() {
        let win_caps: Vec<&str> = shortcut_groups(false)
            .into_iter()
            .flat_map(|g| g.entries.iter().flat_map(|e| e.keys.iter().copied()))
            .collect();
        for required in [
            "Space",
            "←",
            "→",
            "Shift+←",
            "Shift+→",
            "0–9",
            ",",
            ".",
            "[",
            "]",
            "\\",
            "↑",
            "↓",
            "M",
            "A",
            "C",
            "P",
            "F",
            "I",
            "Esc",
            "Ctrl+K",
            "Ctrl+R",
            "Ctrl+,",
            "Ctrl+B",
            "Ctrl+Shift+C",
            "F6",
            "?",
        ] {
            assert!(
                win_caps.contains(&required),
                "missing Windows keycap {required}"
            );
        }

        let mac_caps: Vec<&str> = shortcut_groups(true)
            .into_iter()
            .flat_map(|g| g.entries.iter().flat_map(|e| e.keys.iter().copied()))
            .collect();
        for required in [
            "⌘K", "⌘R", "⌘,", "⌘B", "⇧⌘C", "⌃⌘F", "⌘M", "⌘W", "⌘H", "⌥⌘H", "⌘Q", "⇧←", "⇧→", "?",
        ] {
            assert!(
                mac_caps.contains(&required),
                "missing macOS keycap {required}"
            );
        }
        for mac_only in ["⌃⌘F", "⌘M", "⌘W", "⌘H", "⌥⌘H", "⌘Q"] {
            assert!(
                !win_caps.contains(&mac_only),
                "unexpected macOS keycap {mac_only} in Windows list"
            );
        }
        assert!(mac_caps.iter().all(|cap| !cap.contains("Ctrl+")));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn player_shortcuts_adjust_volume_speed_audio_and_toggle_reference_modal(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(16, 9))
                ])));
                v.watch.state.paused = true;
                v.watch.state.duration = 200.;
                v.watch.state.position = 50.;
                v.watch.state.seekable = true;
                v.watch.state.tracks = Arc::new(player::Tracks {
                    audio: vec![
                        player::Track {
                            id: 1,
                            language: "eng".into(),
                            label: "English · AC-3 5.1".into(),
                            english: true,
                            bitmap: false,
                            selected: true,
                        },
                        player::Track {
                            id: 2,
                            language: "jpn".into(),
                            label: "Japanese · FLAC 2.0".into(),
                            english: false,
                            bitmap: false,
                            selected: false,
                        },
                    ],
                    ..Default::default()
                });
                w.focus(&v.watch.area, cx);
            });
        });
        draw(cx);

        let wheel = |cx: &mut gpui::VisualTestContext, id: &'static str, delta, expected| {
            let position = cx.debug_bounds(id).unwrap().center();
            cx.simulate_event(gpui::ScrollEvent {
                position,
                delta,
                ..Default::default()
            });
            draw(cx);
            assert_eq!(
                view.read_with(cx, |v, app| v.watch.volume.read(app).value()),
                expected
            );
        };
        use gpui::{
            ScrollDelta::{Lines, Pixels},
            point,
        };
        wheel(cx, "volume", Lines(point(0., -3.)), 95.);
        wheel(cx, "speaker", Lines(point(0., -1.)), 90.);
        wheel(cx, "volume", Lines(point(1., 0.)), 90.);
        wheel(cx, "cinema-player", Lines(point(0., -1.)), 85.);
        wheel(cx, "cinema-player", Lines(point(0., 1.)), 90.);
        wheel(cx, "volume", Pixels(point(px(0.), px(20.))), 90.);
        wheel(cx, "volume", Pixels(point(px(0.), px(20.))), 95.);
        wheel(cx, "volume", Lines(point(0., 1.)), 100.);
        wheel(cx, "volume", Lines(point(0., 1.)), 100.);

        cx.simulate_keystrokes("down");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, app| v.watch.volume.read(app).value()),
            95.
        );
        cx.simulate_keystrokes("up");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, app| v.watch.volume.read(app).value()),
            100.
        );

        cx.simulate_keystrokes("]");
        assert!((view.read_with(cx, |v, _| v.watch.state.tracks.speed) - 1.1).abs() < 1e-6);
        cx.simulate_keystrokes("]");
        assert!((view.read_with(cx, |v, _| v.watch.state.tracks.speed) - 1.25).abs() < 1e-6);
        cx.simulate_keystrokes("[");
        assert!((view.read_with(cx, |v, _| v.watch.state.tracks.speed) - 1.1).abs() < 1e-6);
        cx.simulate_keystrokes("\\");
        assert!((view.read_with(cx, |v, _| v.watch.state.tracks.speed) - 1.0).abs() < 1e-6);

        cx.simulate_keystrokes("a");
        view.read_with(cx, |v, _| {
            assert!(!v.watch.state.tracks.audio[0].selected);
            assert!(v.watch.state.tracks.audio[1].selected);
        });
        cx.simulate_keystrokes("a");
        view.read_with(cx, |v, _| {
            assert!(v.watch.state.tracks.audio[0].selected);
            assert!(!v.watch.state.tracks.audio[1].selected);
        });

        // Open reference modal via ?, verify modal blocks player keys, close via Escape.
        cx.simulate_keystrokes("shift-/");
        draw(cx);
        assert!(cx.debug_bounds("shortcuts-panel").is_some());
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Keyboard shortcuts"));
            assert!(tree.contains("Cycle audio track"));
        });
        cx.simulate_keystrokes("down ]");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, app| v.watch.volume.read(app).value()),
            100.
        );
        assert!((view.read_with(cx, |v, _| v.watch.state.tracks.speed) - 1.0).abs() < 1e-6);

        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("shortcuts-panel").is_none());
        assert!(view.read_with(cx, |v, _| v.page == PageId::Player));

        // Direct Spotlight entrypoint opens the modal and ? dismisses it.
        cx.update(|w, app| view.update(app, |v, cx| v.open_shortcuts(w, cx)));
        draw(cx);
        assert!(cx.debug_bounds("shortcuts-panel").is_some());
        cx.simulate_keystrokes("shift-/");
        draw(cx);
        assert!(cx.debug_bounds("shortcuts-panel").is_none());
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn text_input_focus_blocks_help_and_timeline_owns_arrows(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                w.focus(&v.library.search.focus_handle(cx), cx);
            });
        });
        draw(cx);
        cx.update(|w, app| {
            assert!(text_input_focused(w));
            let event = KeyDownEvent {
                keystroke: ks("shift-/"),
                is_held: false,
                prefer_character_input: false,
            };
            let handled = view.update(app, |v, cx| v.handle_app_shortcut(&event, w, cx));
            assert!(!handled);
            assert!(!view.read(app).shell.overlays().has_modal(app));
        });

        // Focused volume slider owns Up/Down (1% step) rather than player_key's 5% step.
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(16, 9))
                ])));
                v.watch.state.paused = true;
                v.watch.state.duration = 120.;
                v.watch.state.seekable = true;
            });
        });
        draw(cx);
        cx.update(|w, app| {
            let handle = view.read(app).watch.volume.focus_handle(app);
            w.focus(&handle, app);
        });
        draw(cx);
        cx.simulate_keystrokes("down");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, app| v.watch.volume.read(app).value()),
            99.
        );
    }

    #[cfg(all(debug_assertions, any(windows, target_os = "macos")))]
    #[gpui::test]
    fn compact_shortcut_and_compact_player_preserve_shell_shortcuts(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        let compact_key = if cfg!(target_os = "macos") {
            "cmd-shift-c"
        } else {
            "ctrl-shift-c"
        };
        let settings_key = if cfg!(target_os = "macos") {
            "cmd-,"
        } else {
            "ctrl-,"
        };
        let palette_key = if cfg!(target_os = "macos") {
            "cmd-k"
        } else {
            "ctrl-k"
        };
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.page = PageId::Player;
                v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(16, 9))
                ])));
                v.watch.state.paused = true;
                v.watch.state.duration = 120.;
                v.watch.state.seekable = true;
                w.focus(&v.watch.area, cx);
            });
        });
        draw(cx);

        cx.simulate_keystrokes(compact_key);
        cx.simulate_resize(COMPACT_SIZE);
        draw(cx);
        assert!(view.read_with(cx, |v, _| v.shell.is_compact()));

        // Compact player preserves platform Settings and Spotlight toggles.
        cx.simulate_keystrokes(settings_key);
        draw(cx);
        assert!(view.read_with(cx, |v, app| v.settings.read(app).is_open()));
        cx.simulate_keystrokes(settings_key);
        draw(cx);
        assert!(!view.read_with(cx, |v, app| v.settings.read(app).is_open()));

        cx.simulate_keystrokes(palette_key);
        draw(cx);
        assert!(view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));
        cx.simulate_keystrokes(palette_key);
        draw(cx);
        assert!(!view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));

        // Compact shortcut expands back to Normal.
        cx.simulate_keystrokes(compact_key);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        draw(cx);
        assert!(!view.read_with(cx, |v, _| v.shell.is_compact()));
    }
}
