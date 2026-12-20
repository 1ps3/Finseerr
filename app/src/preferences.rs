//! The main profile contains interface preferences and HIK's normal window placement.
//! Credentials and playback history do not belong in the portable settings payload.
use super::*;
use hik_gpui::{
    backend::settings::{PreferenceStore, Preferences},
    layout::should_autohide_sidebar,
    settings::{SettingsCategory, SettingsControl, SettingsPlan, SettingsRow},
    tokens::ThemeId,
};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};
mod tools;
pub(crate) use tools::Tools;

const KNOWN_THEMES: [ThemeId; 13] = [
    ThemeId::Obsidian,
    ThemeId::Mono,
    ThemeId::Prism,
    ThemeId::Audient,
    ThemeId::Vintage,
    ThemeId::Daylight,
    ThemeId::Alabaster,
    ThemeId::Brushed,
    ThemeId::Carbon,
    ThemeId::Powdercoat,
    ThemeId::LiquidGlass,
    ThemeId::GlassLight,
    ThemeId::GlassDark,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Glow {
    Off,
    Light,
    #[default]
    Heavy,
}

fn is_known_theme(id: &str) -> bool {
    KNOWN_THEMES.iter().any(|theme| theme.id_str() == id)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    #[default]
    AskOnce,
    Ask,
    Minimize,
    Quit,
}

impl CloseAction {
    pub const ALL: [Self; 4] = [Self::Ask, Self::Minimize, Self::Quit, Self::AskOnce];

    pub fn id(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AskOnce => "ask_once",
            Self::Minimize => "minimize",
            Self::Quit => "quit",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "ask_once" => Some(Self::AskOnce),
            "minimize" => Some(Self::Minimize),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask every time",
            Self::AskOnce => "Ask once and remember",
            Self::Minimize if cfg!(target_os = "macos") => "Minimise to Menu Bar",
            Self::Minimize => "Minimise to Tray",
            Self::Quit => "Quit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MacTokenStorage {
    #[default]
    Ask,
    Keychain,
    LocalFile,
}

impl MacTokenStorage {
    pub const ALL: [Self; 3] = [Self::Ask, Self::Keychain, Self::LocalFile];

    pub fn id(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Keychain => "keychain",
            Self::LocalFile => "local_file",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "keychain" => Some(Self::Keychain),
            "local_file" => Some(Self::LocalFile),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask on first sign-in",
            Self::Keychain => "macOS Keychain",
            Self::LocalFile => "Local app file",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choices {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mac_title_bar_icon: bool,
    pub mac_token_storage: MacTokenStorage,
    pub theme: String,
    pub close_action: CloseAction,
    pub glow: Glow,
    pub original_quality: bool,
    pub boxed_subtitles: bool,
    pub subtitles_enabled: bool,
    pub subtitle_language: String,
    pub subtitle_position: Option<[f32; 2]>,
    pub subtitle_scale: u16,
    pub subtitle_color: String,
    pub prefer_english_downloads: bool,
    pub stats_enabled: bool,
    #[serde(skip)]
    pub logging_enabled: bool,
    pub request_notifications: bool,
    pub auto_updates: bool,
    pub disable_resume_rewind: bool,
    pub volume_levelling: bool,
    pub last_update_check: u64,
    pub next_episode_seconds: u16,
    pub cinema: cinema::Options,
    pub rotten_tomatoes: bool,
    pub disable_rotation: bool,
    pub instant_shelves: bool,
    pub hide_progress: bool,
    pub hide_wash: bool,
    pub play_hidden: bool,
    pub sidebar_collapsed: bool,
    pub sidebar_ticket: bool,
    pub disable_episode_spoilers: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            theme: ThemeId::Obsidian.id_str().into(),
            mac_title_bar_icon: false,
            mac_token_storage: MacTokenStorage::Ask,
            close_action: CloseAction::default(),
            glow: Glow::default(),
            original_quality: false,
            boxed_subtitles: false,
            subtitles_enabled: false,
            subtitle_language: "en".into(),
            subtitle_position: None,
            subtitle_scale: 100,
            subtitle_color: "#FFFFFF".into(),
            prefer_english_downloads: true,
            stats_enabled: false,
            logging_enabled: false,
            request_notifications: false,
            auto_updates: false,
            disable_resume_rewind: false,
            volume_levelling: false,
            last_update_check: 0,
            next_episode_seconds: 10,
            cinema: cinema::Options::default(),
            rotten_tomatoes: false,
            disable_rotation: false,
            instant_shelves: false,
            hide_progress: false,
            hide_wash: false,
            play_hidden: false,
            sidebar_collapsed: false,
            sidebar_ticket: true,
            disable_episode_spoilers: false,
        }
    }
}

impl Choices {
    pub fn resolved_theme(&self) -> ThemeId {
        ThemeId::parse_id(&self.theme)
    }
}

impl Preferences for Choices {
    const APP_ID: &'static str = ID.settings;
    fn validate(&self) -> io::Result<()> {
        if ![0, 5, 10, 15, 30].contains(&self.next_episode_seconds) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid episode countdown",
            ));
        }
        if !(2..=3).contains(&self.subtitle_language.len())
            || !self
                .subtitle_language
                .bytes()
                .all(|c| c.is_ascii_lowercase())
            || self
                .subtitle_position
                .is_some_and(|xy| xy.iter().any(|n| !(0.0..=1.0).contains(n)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid subtitle preferences",
            ));
        }
        if !watch::SUBTITLE_SIZES.contains(&self.subtitle_scale) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unsupported subtitle size",
            ));
        }
        if !watch::is_valid_subtitle_color(&self.subtitle_color) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid subtitle colour",
            ));
        }
        if !is_known_theme(&self.theme) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Unknown theme"));
        }
        Ok(())
    }
}

pub type Store = Arc<PreferenceStore<Choices>>;

pub struct Profile {
    pub placement: Option<Lifecycle>,
    pub store: Store,
}

impl Profile {
    pub fn load() -> io::Result<Option<Self>> {
        #[cfg(windows)]
        let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(not(windows))]
        let root = std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Application Support"));
        let profile = root
            .ok_or_else(|| io::Error::other("No application data folder"))?
            .join(ID.product);
        // Only the replacement process waits for the old process to flush its
        // profile and release the single-instance lock.
        let restarting =
            std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--finish-update"));
        let started = std::time::Instant::now();
        let placement = loop {
            match Lifecycle::open(&profile) {
                Ok(placement) => break placement,
                Err(e)
                    if restarting
                        && e.kind() == io::ErrorKind::WouldBlock
                        && started.elapsed().as_secs() < 60 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    platform::show_existing()?;
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
        };
        Ok(Some(Self {
            placement: Some(placement),
            store: Arc::new(PreferenceStore::open(&profile)?),
        }))
    }

    #[cfg(test)]
    pub fn temporary() -> Self {
        Self {
            placement: None,
            store: Arc::new(PreferenceStore::in_memory().unwrap()),
        }
    }
}

fn option(
    id: &'static str,
    label: &'static str,
    field: fn(&mut Choices) -> &mut bool,
    choices: &Choices,
    cx: &mut Context<Session>,
) -> SettingsRow {
    let enabled = !*field(&mut choices.clone());
    let toggle = cx.new(|cx| HikSwitch::new(id, label, SwitchState::new(enabled), cx));
    cx.subscribe(&toggle, move |view, _, value: &SwitchChanged, cx| {
        view.edit_preferences(|s| *field(s) = !value.on, cx);
        cx.notify();
    })
    .detach();
    SettingsRow::new(id, label, move |_, _, cx| {
        SettingsControl::focusable(toggle.clone(), cx)
    })
}

fn select_row(id: &'static str, label: &'static str, field: Entity<HikSelect>) -> SettingsRow {
    SettingsRow::new(id, label, move |_, _, cx| {
        let field = field.clone();
        SettingsControl::custom([field.focus_handle(cx)], move |_, _| {
            div().w(px(204.)).max_w_full().child(field.clone())
        })
    })
}

fn theme_row(
    shell: &HikAppShell<Session>,
    choices: &Choices,
    cx: &mut Context<Session>,
) -> SettingsRow {
    let items: Vec<SelectItem> = ThemeId::available()
        .map(|theme| SelectItem::new(theme.id_str(), theme.display_name()).group(theme.group()))
        .collect();
    let current = choices.resolved_theme();
    let index = ThemeId::available()
        .position(|theme| theme == current)
        .unwrap_or(0);
    let select = cx.new(|cx| {
        HikSelect::new(
            "theme",
            "Theme",
            SelectState::new(items, index),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&select, |view, _, change: &SelectChanged, cx| {
        let theme = ThemeId::parse_id(&change.0.value);
        HikUiState::set_theme(cx, theme);
        view.edit_preferences(|settings| settings.theme = theme.id_str().into(), cx);
        cx.notify();
    })
    .detach();
    let synced = select.clone();
    cx.observe_global::<HikUiState>(move |_, cx| {
        let id = HikUiState::snapshot(cx).theme_id.id_str();
        synced.update(cx, |picker, cx| picker.set_by_value(id, cx));
    })
    .detach();
    select_row("theme", "Theme", select)
        .initial_focus()
        .description("Choose any HIK theme. Changes apply immediately.")
}

fn glow_row(
    shell: &HikAppShell<Session>,
    choices: &Choices,
    cx: &mut Context<Session>,
) -> SettingsRow {
    const MODES: [(Glow, &str, &str); 3] = [
        (Glow::Off, "off", "Off"),
        (Glow::Light, "light", "Light"),
        (Glow::Heavy, "heavy", "Heavy"),
    ];
    let items = MODES
        .iter()
        .map(|&(_, id, label)| SelectItem::new(id, label))
        .collect();
    let index = MODES
        .iter()
        .position(|m| m.0 == choices.glow)
        .unwrap_or_default();
    let select = cx.new(|cx| {
        HikSelect::new(
            "player-glow",
            "Player glow",
            SelectState::new(items, index),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&select, |view, _, change: &SelectChanged, cx| {
        if let Some(&(mode, _, _)) = MODES.iter().find(|m| m.1 == change.0.value.as_str()) {
            view.edit_preferences(|s| s.glow = mode, cx);
            view.watch.set_glow(view.preferences.snapshot().glow);
            cx.notify();
        }
    })
    .detach();
    select_row("player-glow", "Player glow", select).description(
        "Light colours the app around the player. Heavy also lights black bars around the picture.",
    )
}

fn rating_row(
    shell: &HikAppShell<Session>,
    choices: &Choices,
    cx: &mut Context<Session>,
) -> SettingsRow {
    let items = vec![
        SelectItem::new("imdb", "IMDb"),
        SelectItem::new("rotten_tomatoes", "Rotten Tomatoes"),
    ];
    let index = usize::from(choices.rotten_tomatoes);
    let select = cx.new(|cx| {
        HikSelect::new(
            "preferred-rating",
            "Preferred rating",
            SelectState::new(items, index),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&select, |view, _, change: &SelectChanged, cx| {
        let rotten = change.0.value == "rotten_tomatoes";
        view.edit_preferences(|settings| settings.rotten_tomatoes = rotten, cx);
        cx.notify();
    })
    .detach();
    select_row("preferred-rating", "Preferred rating", select)
        .description("Prefer IMDb or Rotten Tomatoes when showing a single rating.")
}

fn close_action_row(
    shell: &HikAppShell<Session>,
    choices: &Choices,
    cx: &mut Context<Session>,
) -> (SettingsRow, Entity<HikSelect>) {
    let items: Vec<SelectItem> = CloseAction::ALL
        .into_iter()
        .map(|action| SelectItem::new(action.id(), action.label()))
        .collect();
    let index = CloseAction::ALL
        .iter()
        .position(|&action| action == choices.close_action)
        .unwrap_or(0);
    let select = cx.new(|cx| {
        HikSelect::new(
            "close-action",
            "When closing FinSeerr",
            SelectState::new(items, index),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&select, |view, _, change: &SelectChanged, cx| {
        if let Some(action) = CloseAction::parse(&change.0.value) {
            view.edit_preferences(|settings| settings.close_action = action, cx);
            cx.notify();
        }
    })
    .detach();
    let row = select_row("close-action", "When closing FinSeerr", select.clone())
        .initial_focus()
        .description(if cfg!(target_os = "macos") {
            "Choose whether closing the window asks, minimises to the menu bar, or quits."
        } else {
            "Choose whether closing the window asks, minimises to the system tray, or quits."
        });
    (row, select)
}

pub(crate) struct SettingsBindings {
    pub shell: HikAppShell<Session>,
    pub sheet: Entity<hik_gpui::settings::SettingsSheet>,
    pub close_select: Entity<HikSelect>,
    pub mac_storage_select: Option<Entity<HikSelect>>,
    pub tools: Tools,
}

pub fn configure(
    shell: HikAppShell<Session>,
    store: &Store,
    catalog: &catalog::Catalog,
    auth: &crate::connect::AuthState,
    controls: &watch::MediaControls,
    window: &mut Window,
    cx: &mut Context<Session>,
) -> SettingsBindings {
    let choices = store.snapshot();
    let shell = shell.sidebar_state(SidebarState::new(choices.sidebar_collapsed));
    let label = "Keep playing while hidden";
    let toggle = cx.new(|cx| {
        HikSwitch::new(
            "play-hidden",
            label,
            SwitchState::new(choices.play_hidden),
            cx,
        )
    });
    cx.subscribe(&toggle, |view, _, change: &SwitchChanged, cx| {
        view.edit_preferences(|settings| settings.play_hidden = change.on, cx);
    })
    .detach();
    let row = SettingsRow::new("play-hidden", label, move |_, _, cx| {
        SettingsControl::focusable(toggle.clone(), cx)
    })
    .description(if cfg!(target_os = "macos") {
        "Continue playback when you minimise FinSeerr to the menu bar."
    } else {
        "Continue playback when you minimise FinSeerr to the system tray."
    })
    .initial_focus();
    let (close_row, close_select) = close_action_row(&shell, &choices, cx);
    let subtitles = controls.enabled.clone();
    let show_box = controls.show_box.clone();
    let size = controls.size.clone();
    let countdown = [0u16, 5, 10, 15, 30];
    let next = cx.new(|cx| {
        HikSelect::new(
            "next-episode",
            "Next episode",
            SelectState::new(
                countdown
                    .iter()
                    .map(|s| {
                        SelectItem::new(
                            s.to_string(),
                            if *s == 0 {
                                "Off".to_string()
                            } else {
                                format!("{s} seconds")
                            },
                        )
                    })
                    .collect(),
                countdown
                    .iter()
                    .position(|s| *s == choices.next_episode_seconds)
                    .unwrap_or(2),
            ),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&next, move |v, _, e: &SelectChanged, cx| {
        if let Ok(s) = e.0.value.parse::<u16>()
            && countdown.contains(&s)
        {
            v.edit_preferences(|p| p.next_episode_seconds = s, cx);
        }
    })
    .detach();
    let levelling = cx.new(|cx| {
        HikSwitch::new(
            "volume-levelling",
            "Volume levelling",
            SwitchState::new(choices.volume_levelling),
            cx,
        )
    });
    cx.subscribe(&levelling, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|p| p.volume_levelling = e.on, cx);
        cx.notify();
    })
    .detach();
    let sidebar_ticket = cx.new(|cx| {
        HikSwitch::new(
            "sidebar-ticket",
            "Recent ticket in sidebar",
            SwitchState::new(choices.sidebar_ticket),
            cx,
        )
    });
    cx.subscribe(&sidebar_ticket, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|p| p.sidebar_ticket = e.on, cx);
        cx.notify();
    })
    .detach();
    let episode_spoilers = cx.new(|cx| {
        HikSwitch::new(
            "hide-episode-spoilers",
            "Hide unwatched episode spoilers",
            SwitchState::new(!choices.disable_episode_spoilers),
            cx,
        )
    });
    cx.subscribe(&episode_spoilers, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|p| p.disable_episode_spoilers = !e.on, cx);
        v.refresh_series_art(cx);
        cx.notify();
    })
    .detach();
    let appearance =
        SettingsCategory::new("appearance", "Appearance").row(theme_row(&shell, &choices, cx));
    let appearance = if cfg!(target_os = "macos") {
        let label = "Show FinSeerr icon in title bar";
        let field = cx.new(|cx| {
            HikSwitch::new(
                "mac-title-bar-icon",
                label,
                SwitchState::new(choices.mac_title_bar_icon),
                cx,
            )
        });
        cx.subscribe(&field, |v, _, e: &SwitchChanged, cx| {
            v.edit_preferences(|p| p.mac_title_bar_icon = e.on, cx);
            cx.notify();
        })
        .detach();
        appearance.row(
            SettingsRow::new("mac-title-bar-icon", label, move |_, _, cx| {
                SettingsControl::focusable(field.clone(), cx)
            })
            .description("Show the icon when there is room beside the window controls."),
        )
    } else {
        appearance
    };
    let (general, mac_storage_select) = {
        let base = SettingsCategory::new("general", "General").row(close_row);
        if cfg!(target_os = "macos") {
            let storage = cx.new(|cx| {
                HikSelect::new(
                    "mac-token-storage",
                    "Saved sign-in storage",
                    SelectState::new(
                        MacTokenStorage::ALL
                            .iter()
                            .map(|m| SelectItem::new(m.id(), m.label()))
                            .collect(),
                        MacTokenStorage::ALL
                            .iter()
                            .position(|m| *m == choices.mac_token_storage)
                            .unwrap_or(0),
                    ),
                    shell.overlays(),
                    cx,
                )
            });
            cx.subscribe(&storage, |v, _, e: &SelectChanged, cx| {
                if let Some(mode) = MacTokenStorage::parse(&e.0.value) {
                    v.auth
                        .store
                        .set_mac_local_file(mode == MacTokenStorage::LocalFile);
                    v.edit_preferences(|p| p.mac_token_storage = mode, cx);
                    cx.notify();
                }
            })
            .detach();
            (
                base.row(
                    select_row(
                        "mac-token-storage",
                        "Saved sign-in storage",
                        storage.clone(),
                    )
                    .description(
                        "Choose macOS Keychain or a private local file in FinSeerr’s Application Support folder for saved sessions.",
                    ),
                ),
                Some(storage),
            )
        } else {
            (base, None)
        }
    };
    let updates = tools::update_controller(&choices, cx);
    let [auto_updates, github_releases] =
        hik_gpui::settings::updater_rows(updates.clone(), cx);
    let plan = SettingsPlan::new([
        SettingsCategory::new("playback", "Playback")
            .row(row)
            .row(glow_row(&shell, &choices, cx))
            .row(tools::quality(&shell, &choices, cx))
            .row(tools::stats(&choices, cx))
            .row(option("rewind-resume","Rewind five seconds on resume",|s|&mut s.disable_resume_rewind,&choices,cx).description("Retries always return to the exact position."))
            .row(SettingsRow::new("volume-levelling","Volume levelling",move |_,_,cx|SettingsControl::focusable(levelling.clone(),cx)).description("Balance quiet and loud audio in trailers and features from the next playback.")),
        SettingsCategory::new("television","TV")
            .row(select_row("next-episode","Next episode",next).description("Choose how long to wait before playing the next episode."))
            .row(
                SettingsRow::new(
                    "hide-episode-spoilers",
                    "Hide unwatched episode spoilers",
                    move |_, _, cx| SettingsControl::focusable(episode_spoilers.clone(), cx),
                )
                .description("Mask summaries and thumbnails for unwatched episodes until revealed."),
            ),
        SettingsCategory::new("subtitles","Subtitles")
            .row(SettingsRow::new("subtitle-enabled","Show subtitles",move|_,_,cx|SettingsControl::focusable(subtitles.clone(),cx))
                .description("Remember the last language you chose in Player. Prefer English if it’s missing."))
            .row(SettingsRow::new("subtitle-box", "Show box", move |_, _, cx| {
                SettingsControl::focusable(show_box.clone(), cx)
            }).description("Add a background behind text subtitles. Image subtitles keep their original artwork."))
            .row(SettingsRow::new("subtitle-size", "Subtitle size", move |_, _, cx| {
                let size = size.clone();
                SettingsControl::custom([size.focus_handle(cx)], move |_, _| {
                    div().w(px(180.)).child(size.clone())
                })
            }).description("Drag a text subtitle to reposition it. Hover to reset its position."))
            .row({
                let color_picker = controls.color.clone();
                SettingsRow::new("subtitle-color", "Subtitle colour", move |_, _, cx| {
                    SettingsControl::focusable(color_picker.clone(), cx)
                })
                .description("Choose the text colour for native subtitles.")
            }),
        cinema::settings(&shell, &choices.cinema, cx),
        cinema::break_settings(&shell, &choices.cinema, cx),
        catalog::settings::jellyfin_settings(catalog, auth, cx),
        catalog::settings::seerr_settings(catalog, cx).row(tools::english(&choices,cx)),
        SettingsCategory::new("browsing", "Browsing")
            .row(
                option(
                    "rotate",
                    "Rotate Discovery titles",
                    |s| &mut s.disable_rotation,
                    &choices,
                    cx,
                )
                .initial_focus()
                .description("Advance to the next title every 15 seconds while Discovery is idle."),
            )
            .row(
                option(
                    "animate-shelves",
                    "Animate category changes",
                    |s| &mut s.instant_shelves,
                    &choices,
                    cx,
                )
                .description(
                    "Fade the backdrop and slide the titles. System reduced motion takes priority.",
                ),
            )
            .row(rating_row(&shell, &choices, cx)),
        appearance
            .row(
                option(
                    "poster-wash",
                    "Poster colour glow",
                    |s| &mut s.hide_wash,
                    &choices,
                    cx,
                )
                .description("Tint the bottom of each card with colours from its artwork."),
            )
            .row(
                option(
                    "card-progress",
                    "Watch progress on cards",
                    |s| &mut s.hide_progress,
                    &choices,
                    cx,
                )
                .description("Show the progress bar on partially watched titles."),
            )
            .row(
                SettingsRow::new("sidebar-ticket", "Recent ticket in sidebar", move |_, _, cx| {
                    SettingsControl::focusable(sidebar_ticket.clone(), cx)
                })
                .description("Show your most recent movie ticket stub in the left sidebar."),
            ),
        general
            .row(tools::notifications(&choices, window, cx))
            .row(auto_updates)
            .row(github_releases),
        tools::diagnostics(&choices, cx),
    ])
    .expect("Unique settings preferences");
    let sheet = plan
        .mount(shell.overlays(), cx)
        .expect("FinSeerr preferences");
    cx.observe_in(&sheet, window, |view, sheet, w, cx| {
        let sheet = sheet.read(cx);
        let category = sheet.selected().filter(|_| sheet.is_open());
        view.connection_panel_changed(category, w, cx);
    })
    .detach();
    SettingsBindings {
        shell: shell.settings(sheet.clone(), cx),
        sheet,
        close_select,
        mac_storage_select,
        tools: Tools::new(updates),
    }
}

impl Session {
    pub(crate) fn connection_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings
            .update(cx, |sheet, cx| sheet.select("connections", w, cx));
        self.dispatch_shell_action(ShellAction::Settings, w, cx);
    }

    pub(super) fn edit_preferences(
        &mut self,
        edit: impl FnOnce(&mut Choices),
        cx: &mut Context<Self>,
    ) {
        let mut choices = self.preferences.snapshot();
        edit(&mut choices);
        if self.preferences.save(choices).is_err() {
            self.fail("Could not save your preferences.", cx);
        }
    }

    // HIK owns the wide preference and temporary narrow override. Its public shell
    // accepts an initial SidebarState but exposes no change event. Observe only
    // mounted Library content at wide sizes, after HIK has laid out the rail.
    pub fn remember_sidebar(&self, window: &Window, cx: &Context<Self>) {
        if should_autohide_sidebar(window.viewport_size().width.as_f32()) {
            return;
        }
        let owner = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = owner.update(cx, |view, cx| {
                if !matches!(
                    view.page,
                    PageId::Library | PageId::Discovery | PageId::Details | PageId::Series
                ) || view.shell.is_compact()
                    || should_autohide_sidebar(window.viewport_size().width.as_f32())
                    || view.shell.sidebar_scroll().is_none()
                {
                    return;
                }
                let collapsed = !view.rail_presence.is_rendered(window);
                if view.preferences.snapshot().sidebar_collapsed != collapsed {
                    view.edit_preferences(|settings| settings.sidebar_collapsed = collapsed, cx);
                }
            });
        });
    }
}

#[test]
fn playback_and_wide_sidebar_preferences_survive_restart() {
    let path = std::env::temp_dir().join(format!("finseerr-{}", uuid::Uuid::new_v4()));
    {
        let store = PreferenceStore::<Choices>::open(&path).unwrap();
        let initial = store.snapshot();
        assert!(!initial.play_hidden);
        assert!(!initial.mac_title_bar_icon);
        assert!(!initial.subtitles_enabled);
        assert_eq!(initial.glow, Glow::Heavy);
        assert!(
            !initial.logging_enabled
                && !initial.stats_enabled
                && !initial.original_quality
                && !initial.request_notifications
        );
        assert_eq!(initial.theme, ThemeId::Obsidian.id_str());
        assert_eq!(initial.close_action, CloseAction::AskOnce);
        assert!(!initial.rotten_tomatoes);
        assert!(
            !initial.disable_resume_rewind && !initial.volume_levelling && !initial.auto_updates
        );
        store
            .save(Choices {
                theme: ThemeId::Carbon.id_str().into(),
                mac_title_bar_icon: true,
                close_action: CloseAction::Minimize,
                rotten_tomatoes: true,
                disable_resume_rewind: true,
                volume_levelling: true,
                auto_updates: true,
                next_episode_seconds: 15,
                play_hidden: true,
                glow: Glow::Light,
                logging_enabled: true,
                stats_enabled: true,
                original_quality: true,
                request_notifications: true,
                subtitles_enabled: true,
                subtitle_language: "fr".into(),
                subtitle_position: Some([0.25, 0.6]),
                subtitle_scale: 125,
                boxed_subtitles: true,
                sidebar_collapsed: true,
                disable_rotation: true,
                instant_shelves: true,
                hide_wash: true,
                hide_progress: true,
                ..Default::default()
            })
            .unwrap();
        store.flush().unwrap();
    }
    {
        let store = PreferenceStore::<Choices>::open(&path).unwrap();
        let saved = store.snapshot();
        assert_eq!(saved.theme, "carbon");
        assert!(saved.mac_title_bar_icon);
        assert!(saved.subtitles_enabled && saved.boxed_subtitles);
        assert_eq!(saved.subtitle_language, "fr");
        assert_eq!(saved.subtitle_position, Some([0.25, 0.6]));
        assert_eq!(saved.subtitle_scale, 125);
        assert_eq!(saved.glow, Glow::Light);
        assert!(!saved.logging_enabled);
        assert!(saved.stats_enabled && saved.original_quality && saved.request_notifications);
        assert_eq!(saved.resolved_theme(), ThemeId::Carbon);
        assert_eq!(saved.close_action, CloseAction::Minimize);
        assert!(saved.rotten_tomatoes);
        assert!(saved.disable_resume_rewind && saved.volume_levelling && saved.auto_updates);
        assert_eq!(saved.next_episode_seconds, 15);
        assert!(saved.play_hidden && saved.sidebar_collapsed);
        assert!(
            saved.disable_rotation
                && saved.instant_shelves
                && saved.hide_wash
                && saved.hide_progress
        );
    }
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn choices_validate_all_hik_themes_and_default_older_profiles() {
    for theme in KNOWN_THEMES {
        let choices = Choices {
            theme: theme.id_str().into(),
            ..Default::default()
        };
        assert!(choices.validate().is_ok());
    }
    for theme in ThemeId::available() {
        let choices = Choices {
            theme: theme.id_str().into(),
            ..Default::default()
        };
        assert_eq!(choices.resolved_theme(), theme);
    }
    let store = PreferenceStore::<Choices>::in_memory().unwrap();
    for bad in ["", "unknown", "Obsidian"] {
        assert!(
            store
                .save(Choices {
                    theme: bad.into(),
                    ..Default::default()
                })
                .is_err()
        );
    }
    assert_eq!(store.snapshot().theme, ThemeId::Obsidian.id_str());
    let older = format!(
        r#"{{"app":"{}","schema":1,"settings":{{"play_hidden":true}}}}"#,
        ID.settings
    );
    store.import_json(older.as_bytes()).unwrap();
    let imported = store.snapshot();
    assert!(imported.play_hidden);
    assert_eq!(imported.theme, "obsidian");
    assert_eq!(imported.close_action, CloseAction::AskOnce);
    assert!(!imported.rotten_tomatoes);
    let invalid_close = format!(
        r#"{{"app":"{}","schema":1,"settings":{{"close_action":"suspend"}}}}"#,
        ID.settings
    );
    assert!(store.import_json(invalid_close.as_bytes()).is_err());
    for action in CloseAction::ALL {
        assert_eq!(CloseAction::parse(action.id()), Some(action));
    }
    assert_eq!(CloseAction::parse("other"), None);
}
