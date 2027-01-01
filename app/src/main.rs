#![cfg_attr(windows, windows_subsystem = "windows")]

mod appearance;
mod artwork;
mod availability;
mod browse;
mod buttons;
mod catalog;
mod cinema;
mod connect;
mod curtains;
mod decimal_stepper;
mod details;
mod discovery;
mod history;
mod jellyfin;
mod library;
mod logo;
mod notifications;
mod password;
mod platform;
mod player;
#[cfg(all(windows, portable))]
mod portable;
mod preferences;
mod ratings;
mod requests;
mod seerr;
mod spotlight;
#[cfg(test)]
mod tests;
mod tickets;
mod timeline;
mod trailers;
mod transport;
mod tv;
mod watch;
mod watchlist;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, Window, div, img, prelude::*, px,
};
use hik_gpui::{
    HikUiState,
    app::{HikApp, HikAppShell, ShellAction, ShellContent, ShellHost, TitleBarIcon, WindowSpec},
    backend::lifecycle::{ExitRequest, Lifecycle},
    identity::AppIdentity,
    layout::Page,
    tokens::HikTheme,
    widgets::*,
};
use jellyfin::{Movie, Server};
use password::PasswordField;
use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

const ID: AppIdentity = AppIdentity::uniform("com.1ps3.finseerr");
const TITLE: &str = "FinSeerr";
const COMPACT_SIZE: gpui::Size<gpui::Pixels> = gpui::size(px(480.), px(270.));

gpui::actions!(
    finseerr,
    [
        Settings,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        CloseWindow,
        QuickSearch,
        ToggleSidebar,
        ReloadPage,
        NavigateBack,
        NavigateForward,
        ToggleCompact,
        ToggleFullScreen,
        Minimize,
        Zoom,
        BringAllToFront,
        ShowShortcuts,
    ]
);

struct AppCommandsInstalled;
impl gpui::Global for AppCommandsInstalled {}

#[cfg(test)]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct MacCommandCounts {
    hide: usize,
    hide_others: usize,
    show_all: usize,
    minimize: usize,
    zoom: usize,
    bring_all_to_front: usize,
}

#[cfg(test)]
fn record_mac_command_for_test(cx: &mut App, update: impl FnOnce(&mut MacCommandCounts)) {
    if let Some(target) = cx.try_global::<QuitTarget>().and_then(|g| g.0.upgrade()) {
        let counts = target.read(cx).mac_commands.clone();
        let mut current = counts.get();
        update(&mut current);
        counts.set(current);
    }
}

fn with_active_session(
    cx: &mut App,
    action: impl FnOnce(&mut Session, &mut Window, &mut Context<Session>) + 'static,
) {
    cx.defer(move |cx| {
        let Some(handle) = cx.active_window() else {
            return;
        };
        let Some(target) = cx.try_global::<QuitTarget>().map(|g| g.0.clone()) else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            let _ = target.update(cx, |view, cx| {
                if !view.quitting && !view.waiting_for_auth_quit {
                    action(view, window, cx);
                }
            });
        });
    });
}

#[cfg(any(target_os = "macos", test))]
fn install_mac_menus(cx: &mut App) {
    use hik_gpui::widgets::text_input as text_keys;

    // Bind shortcuts before calling `set_menus` so GPUI attaches key equivalents
    // to each `NSMenuItem` during menu bar construction.
    cx.bind_keys([
        gpui::KeyBinding::new("cmd-,", Settings, None),
        gpui::KeyBinding::new("cmd-h", Hide, None),
        gpui::KeyBinding::new("cmd-alt-h", HideOthers, None),
        gpui::KeyBinding::new("cmd-q", Quit, None),
        gpui::KeyBinding::new("cmd-w", CloseWindow, None),
        gpui::KeyBinding::new("cmd-z", text_keys::Undo, None),
        gpui::KeyBinding::new("cmd-shift-z", text_keys::Redo, None),
        gpui::KeyBinding::new("cmd-x", text_keys::Cut, None),
        gpui::KeyBinding::new("cmd-c", text_keys::Copy, None),
        gpui::KeyBinding::new("cmd-v", text_keys::Paste, None),
        gpui::KeyBinding::new("cmd-a", text_keys::SelectAll, None),
        gpui::KeyBinding::new("cmd-k", QuickSearch, None),
        gpui::KeyBinding::new("cmd-b", ToggleSidebar, None),
        gpui::KeyBinding::new("cmd-r", ReloadPage, None),
        gpui::KeyBinding::new("cmd-[", NavigateBack, None),
        gpui::KeyBinding::new("cmd-]", NavigateForward, None),
        gpui::KeyBinding::new("cmd-shift-c", ToggleCompact, None),
        gpui::KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        gpui::KeyBinding::new("cmd-m", Minimize, None),
    ]);
    cx.set_menus([
        gpui::Menu::new(TITLE).items([
            gpui::MenuItem::action("Settings…", Settings),
            gpui::MenuItem::separator(),
            gpui::MenuItem::os_submenu("Services", gpui::SystemMenuType::Services),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action(format!("Hide {TITLE}"), Hide),
            gpui::MenuItem::action("Hide Others", HideOthers),
            gpui::MenuItem::action("Show All", ShowAll),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action(format!("Quit {TITLE}"), Quit),
        ]),
        gpui::Menu::new("File").items([gpui::MenuItem::action("Close Window", CloseWindow)]),
        gpui::Menu::new("Edit").items([
            gpui::MenuItem::os_action("Undo", text_keys::Undo, gpui::OsAction::Undo),
            gpui::MenuItem::os_action("Redo", text_keys::Redo, gpui::OsAction::Redo),
            gpui::MenuItem::separator(),
            gpui::MenuItem::os_action("Cut", text_keys::Cut, gpui::OsAction::Cut),
            gpui::MenuItem::os_action("Copy", text_keys::Copy, gpui::OsAction::Copy),
            gpui::MenuItem::os_action("Paste", text_keys::Paste, gpui::OsAction::Paste),
            gpui::MenuItem::os_action(
                "Select All",
                text_keys::SelectAll,
                gpui::OsAction::SelectAll,
            ),
        ]),
        gpui::Menu::new("View").items([
            gpui::MenuItem::action("Quick Search…", QuickSearch),
            gpui::MenuItem::action("Toggle Sidebar", ToggleSidebar),
            gpui::MenuItem::action("Reload Page", ReloadPage),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Back", NavigateBack),
            gpui::MenuItem::action("Forward", NavigateForward),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Toggle Compact Mode", ToggleCompact),
            gpui::MenuItem::action("Toggle Full Screen", ToggleFullScreen),
        ]),
        gpui::Menu::new("Window").items([
            gpui::MenuItem::action("Minimize", Minimize),
            gpui::MenuItem::action("Zoom", Zoom),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Bring All to Front", BringAllToFront),
        ]),
        gpui::Menu::new("Help")
            .items([gpui::MenuItem::action("Keyboard Shortcuts", ShowShortcuts)]),
    ]);
}

fn install_app_commands(cx: &mut App) {
    if cx.try_global::<AppCommandsInstalled>().is_some() {
        return;
    }
    cx.set_global(AppCommandsInstalled);
    cx.on_action(|_: &Settings, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Settings, window, cx);
        });
    });
    cx.on_action(|_: &Hide, cx| {
        cx.stop_propagation();
        #[cfg(test)]
        record_mac_command_for_test(cx, |c| c.hide += 1);
        #[cfg(all(target_os = "macos", not(test)))]
        cx.hide();
    });
    cx.on_action(|_: &HideOthers, cx| {
        cx.stop_propagation();
        #[cfg(test)]
        record_mac_command_for_test(cx, |c| c.hide_others += 1);
        #[cfg(target_os = "macos")]
        cx.hide_other_apps();
    });
    cx.on_action(|_: &ShowAll, cx| {
        cx.stop_propagation();
        #[cfg(test)]
        record_mac_command_for_test(cx, |c| c.show_all += 1);
        #[cfg(target_os = "macos")]
        cx.unhide_other_apps();
    });
    cx.on_action(|_: &Quit, cx| {
        cx.stop_propagation();
        cx.defer(|cx| {
            if let Some(target) = cx.try_global::<QuitTarget>().map(|g| g.0.clone()) {
                Session::finish_quit_request(target, cx);
            } else {
                let _ = Lifecycle::request_quit(cx);
            }
        });
    });
    cx.on_action(|_: &CloseWindow, cx| {
        cx.stop_propagation();
        cx.defer(|cx| {
            let Some(handle) = cx.active_window() else {
                return;
            };
            let _ = handle.update(cx, |_, window, cx| {
                if window.has_active_prompt() {
                    return;
                }
                let quitting = cx
                    .try_global::<QuitTarget>()
                    .and_then(|g| g.0.upgrade())
                    .is_some_and(|session| {
                        let view = session.read(cx);
                        view.quitting || view.waiting_for_auth_quit
                    });
                if quitting {
                    return;
                }
                if Lifecycle::should_close(window, cx) {
                    window.remove_window();
                }
            });
        });
    });
    cx.on_action(|_: &QuickSearch, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Palette, window, cx);
        });
    });
    cx.on_action(|_: &ToggleSidebar, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Sidebar, window, cx);
        });
    });
    cx.on_action(|_: &ReloadPage, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Refresh, window, cx);
        });
    });
    cx.on_action(|_: &NavigateBack, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Back, window, cx);
        });
    });
    cx.on_action(|_: &NavigateForward, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Forward, window, cx);
        });
    });
    cx.on_action(|_: &ToggleCompact, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Compact, window, cx);
        });
    });
    cx.on_action(|_: &ToggleFullScreen, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::Fullscreen, window, cx);
        });
    });
    cx.on_action(|_: &Minimize, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, _| {
            if window.has_active_prompt()
                || !window.is_minimizable()
                || platform::fullscreen(window)
            {
                return;
            }
            #[cfg(test)]
            {
                let mut current = view.mac_commands.get();
                current.minimize += 1;
                view.mac_commands.set(current);
            }
            #[cfg(not(test))]
            {
                let _ = view;
                window.minimize_window();
            }
        });
    });
    cx.on_action(|_: &Zoom, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, _| {
            if view.shell.is_compact() || window.has_active_prompt() || platform::fullscreen(window)
            {
                return;
            }
            #[cfg(test)]
            {
                let mut current = view.mac_commands.get();
                current.zoom += 1;
                view.mac_commands.set(current);
            }
            #[cfg(not(test))]
            window.zoom_window();
        });
    });
    cx.on_action(|_: &BringAllToFront, cx| {
        cx.stop_propagation();
        #[cfg(test)]
        record_mac_command_for_test(cx, |c| c.bring_all_to_front += 1);
        cx.activate(true);
    });
    cx.on_action(|_: &ShowShortcuts, cx| {
        cx.stop_propagation();
        with_active_session(cx, |view, window, cx| {
            view.run_app_shortcut(watch::shortcuts::AppShortcut::ShortcutsHelp, window, cx);
        });
    });
    #[cfg(target_os = "macos")]
    install_mac_menus(cx);
}

fn main() -> gpui::Result<()> {
    platform::harden_dll_search_order();
    let Some(profile) = preferences::Profile::load()? else {
        return Ok(());
    };
    let config = hik_gpui::HikConfig {
        theme: profile.store.snapshot().resolved_theme(),
        ..Default::default()
    };
    HikApp::new(ID, TITLE)
        .config(config)
        .run(move |app, cx| open(app, cx, profile))
}

fn open(app: &HikApp, cx: &mut App, profile: preferences::Profile) -> gpui::Result<()> {
    install_app_commands(cx);
    let mut options = WindowSpec::desktop(TITLE).into_options(cx)?;
    if let Some(placement) = &profile.placement {
        placement.restore(&mut options, cx);
    }
    app.open_window(cx, options, move |window, cx| {
        if let Some(placement) = profile.placement {
            let settings = profile.store.clone();
            placement.attach(window, cx, move || settings.flush());
            platform::register_main_window(window);
        }
        cx.new(|cx| Session::with_settings(window, profile.store, cx))
    })?;
    cx.activate(true);
    Ok(())
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum PageId {
    Connect,
    Library,
    Discovery,
    Requests,
    Tickets,
    Details,
    Series,
    Request,
    Sources,
    Player,
}

struct QuitTarget(gpui::WeakEntity<Session>);
impl gpui::Global for QuitTarget {}

#[cfg(test)]
type HideOverride = Rc<dyn Fn(&mut Window, &mut App) -> std::io::Result<()>>;

struct Session {
    shell: HikAppShell<Self>,
    spotlight: spotlight::Spotlight,
    settings: Entity<hik_gpui::settings::SettingsSheet>,
    close_select: Entity<HikSelect>,
    preferences: preferences::Store,
    tools: preferences::Tools,
    alerts: notifications::Alerts,
    rail_presence: FocusHandle,
    rail_ticket_open: DisclosureState,
    rail_continuing_open: DisclosureState,
    page: PageId,
    history: history::History,
    error: Option<String>,
    form: connect::Form,
    auth: connect::AuthState,
    library: library::Library,
    discovery: discovery::Discovery,
    details: details::Details,
    tv: tv::Tv,
    catalog: catalog::Catalog,
    watch: watch::Playback,
    watch_together: watch::together_ui::WatchTogetherUi,
    pub(crate) reel: watch::reel::Reel,
    media: watch::MediaControls,
    tickets: tickets::Book,
    watchlist: watchlist::Watchlist,
    requests: requests::Requests,
    ratings: ratings::Cache,
    _close: Entity<HikCloseActionDialog>,
    aspect: platform::AspectLock,
    cursor: platform::CursorHider,
    locked: bool,
    busy: bool,
    epoch: u64,
    quitting: bool,
    waiting_for_auth_quit: bool,
    logged_out_unsaved_on_quit: bool,
    quitting_flag: Rc<Cell<bool>>,
    ready_to_quit: bool,
    pending_stops: Vec<watch::Finish>,
    #[cfg(test)]
    quit_requests: Rc<Cell<usize>>,
    #[cfg(test)]
    mac_commands: Rc<Cell<MacCommandCounts>>,
    #[cfg(test)]
    hide_override: Option<HideOverride>,
    #[cfg(test)]
    fail_quit_flush_for_test: bool,
}

impl ShellHost for Session {
    fn shell(&mut self) -> &mut HikAppShell<Self> {
        &mut self.shell
    }

    fn shell_action_failed(&mut self, action: ShellAction, cx: &mut Context<Self>) {
        self.fail(
            match action {
                ShellAction::Pin => "Could not change the window level.",
                _ => "Could not change window size. Try switching views again.",
            },
            cx,
        );
    }

    fn sidebar_preference_changed(
        &mut self,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.snapshot().sidebar_collapsed != collapsed {
            self.edit_preferences(|settings| settings.sidebar_collapsed = collapsed, cx);
        }
        self.sync_rail_backdrop(window, cx);
    }
}

impl Session {
    #[cfg(test)]
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_settings(window, preferences::Profile::temporary().store, cx)
    }

    fn with_settings(
        window: &mut Window,
        preferences: preferences::Store,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = preferences.snapshot();
        HikUiState::set_theme(cx, initial.resolved_theme());
        if let Some(custom) = initial.custom_theme {
            HikUiState::set_custom_theme(cx, custom);
        }
        cx.set_global(QuitTarget(cx.weak_entity()));
        install_app_commands(cx);
        let shell = HikAppShell::new(window, cx)
            .app_icon(TitleBarIcon::svg(logo::ART))
            .compact(COMPACT_SIZE)
            .pinning_per_mode()
            .on_palette(Self::open_spotlight)
            .window_policy(Lifecycle::should_close, |_, cx| {
                cx.defer(|cx| {
                    if let Some(target) = cx.try_global::<QuitTarget>().map(|g| g.0.clone()) {
                        Self::finish_quit_request(target, cx);
                    } else {
                        let _ = Lifecycle::request_quit(cx);
                    }
                });
            });
        let catalog = catalog::Catalog::new(&shell, window, cx);
        let auth = connect::AuthState::new(&shell, cx);
        let media = watch::MediaControls::new(&shell, &preferences.snapshot(), window, cx);
        let preferences::SettingsBindings {
            shell,
            sheet: settings,
            close_select,
            tools,
        } = preferences::configure(shell, &preferences, &catalog, &auth, &media, window, cx);
        // A second launch or a Dock activation can restore the owner without
        // going through the tray's Show handler.
        // The OS can show a window without granting foreground activation.
        cx.observe_window_visibility(window, |view, _, window, cx| {
            if !window.is_visible() {
                view.cursor.set_hidden(None, false);
                return;
            }
            if hik_gpui::backend::system::resident(cx) {
                let _ = hik_gpui::backend::system::set_resident(false, TITLE, window, cx);
            }
            // Resume visible artwork that stopped requesting frames while hidden.
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |view, window, _| {
            if !window.is_window_active() {
                view.cursor.set_hidden(None, false);
            }
        })
        .detach();
        let close = cx.new(|cx| HikCloseActionDialog::new(shell.overlays(), cx));
        cx.subscribe_in(
            &close,
            window,
            |view, _, e: &CloseActionEvent, window, cx| match e.choice() {
                Some(CloseActionChoice::MinimizeToTray) => {
                    if view.minimize_on_close(window, cx) {
                        view.remember_close_action(preferences::CloseAction::Minimize, cx);
                    }
                }
                Some(CloseActionChoice::Quit) => {
                    view.remember_close_action(preferences::CloseAction::Quit, cx);
                    let owner = cx.weak_entity();
                    cx.defer(move |cx| Self::finish_quit_request(owner, cx));
                }
                None => {}
            },
        )
        .detach();
        let dialog = close.downgrade();
        let owner = cx.weak_entity();
        let report_owner = owner.clone();
        let prefs = preferences.clone();
        let quitting_flag = Rc::new(Cell::new(false));
        let guard_quitting = quitting_flag.clone();
        let close_pending = Rc::new(Cell::new(false));
        Lifecycle::guard_exit(
            window,
            cx,
            move |request, cx| match request {
                ExitRequest::Close => Err(std::io::ErrorKind::WouldBlock.into()),
                ExitRequest::Quit
                    if !owner.update(cx, |v, cx| v.prepare_quit(cx)).unwrap_or(true) =>
                {
                    Err(std::io::ErrorKind::Interrupted.into())
                }
                _ => Ok(()),
            },
            move |window, cx, error| {
                // Caption actions run inside a Session update. Only borrow independent
                // state here, or defer any Session update until after the caption handler.
                match error.kind() {
                    std::io::ErrorKind::Interrupted => return,
                    std::io::ErrorKind::WouldBlock => {}
                    _ => {
                        let owner = report_owner.clone();
                        let handle = window.window_handle();
                        cx.defer(move |cx| {
                            if handle
                                .update(cx, |_, window, cx| {
                                    let _ = owner.update(cx, |v, cx| {
                                        v.handle_quit_persistence_failure(Some(window), cx);
                                    });
                                })
                                .is_err()
                            {
                                let _ = owner.update(cx, |v, cx| {
                                    v.handle_quit_persistence_failure(None, cx);
                                });
                            }
                        });
                        return;
                    }
                }
                if guard_quitting.get() {
                    return;
                }
                match prefs.snapshot().close_action {
                    action
                    @ (preferences::CloseAction::Ask | preferences::CloseAction::AskOnce) => {
                        let request = CloseActionRequest::new(TITLE)
                            .title("Close FinSeerr?")
                            .description(
                                "Minimise to keep this session open, or quit and sign out.",
                            )
                            .minimize_label(if cfg!(target_os = "macos") {
                                "Minimise to Menu Bar"
                            } else {
                                "Minimise to Tray"
                            })
                            .quit_label("Quit")
                            .hint((action == preferences::CloseAction::AskOnce).then(|| {
                                "Remembered for future closes. Change anytime in Settings.".into()
                            }));
                        let _ = dialog.update(cx, |d, cx| d.open(request, window, cx));
                    }
                    preferences::CloseAction::Minimize => {
                        if close_pending.replace(true) {
                            return;
                        }
                        let owner = report_owner.clone();
                        let pending = close_pending.clone();
                        window.defer(cx, move |window, cx| {
                            pending.set(false);
                            let _ = owner.update(cx, |view, cx| {
                                if !view.quitting {
                                    view.minimize_on_close(window, cx);
                                }
                            });
                        });
                    }
                    preferences::CloseAction::Quit => {
                        if close_pending.replace(true) {
                            return;
                        }
                        let owner = report_owner.clone();
                        let pending = close_pending.clone();
                        cx.defer(move |cx| {
                            pending.set(false);
                            Self::finish_quit_request(owner, cx);
                        });
                    }
                }
            },
        )
        .expect("Install the main window close policy");
        cx.on_app_quit(|view, cx| {
            view.quitting = true;
            view.quitting_flag.set(true);
            view.auth.cancel_pending();
            let servers = if view.ready_to_quit {
                vec![]
            } else {
                view.auth.unsaved_servers(view.library.servers())
            };
            let seerr_clients: Vec<_> = if view.ready_to_quit {
                vec![]
            } else {
                view.catalog
                    .connections
                    .iter()
                    .filter(|c| !c.client.saved)
                    .map(|c| c.client.clone())
                    .collect()
            };
            let mut stops = std::mem::take(&mut view.pending_stops);
            let tickets = view.tickets.finish_writes();
            let watchlist = view.watchlist.clone();
            let mutation = view.auth.active_mutation();
            let logouts = view.auth.logout_tracker();
            stops.extend(view.watch.take_session());
            cx.background_executor().spawn(async move {
                // GPUI's final shutdown hook grants ~200 ms; wait briefly for any active
                // credential transaction or logout before flushing stops.
                if let Some(tracker) = mutation {
                    let _ = tracker.wait_timeout(Duration::from_millis(80));
                }
                if logouts.has_pending() {
                    let _ = logouts.wait_timeout(Duration::from_millis(80));
                }
                if let Some(writer) = tickets {
                    let _ = writer.join();
                }
                let _ = watchlist.flush();
                for finish in stops {
                    finish.finish();
                }
                for server in servers {
                    server.logout();
                }
                for client in seerr_clients {
                    client.logout();
                }
            })
        })
        .detach();
        let form = connect::Form::new(window, cx);
        let library = library::Library::new(&shell, cx);
        library.bind(window, cx);
        let details = details::Details::new(&shell, cx);
        let discovery = discovery::Discovery::new(&shell, window, cx);
        let watch = watch::Playback::new(preferences.snapshot().glow, cx);
        let watch_together = watch::together_ui::WatchTogetherUi::new(cx);
        let spotlight = spotlight::Spotlight::new(&shell, None, cx);
        let mut tickets = tickets::Book::new();
        tickets.init_controls(window, cx);
        let watchlist = watchlist::Watchlist::new();
        let requests = requests::Requests::new(cx);
        let mut session = Self {
            shell,
            spotlight,
            settings,
            close_select,
            tools,
            alerts: notifications::Alerts::new(cx),
            preferences,
            rail_presence: cx.focus_handle(),
            rail_ticket_open: DisclosureState { open: true },
            rail_continuing_open: DisclosureState { open: true },
            page: PageId::Connect,
            history: Default::default(),
            form,
            auth,
            library,
            discovery,
            details,
            tv: Default::default(),
            catalog,
            watch,
            watch_together,
            reel: Default::default(),
            media,
            tickets,
            watchlist,
            requests,
            ratings: Default::default(),
            _close: close,
            aspect: Default::default(),
            cursor: Default::default(),
            locked: false,
            error: None,
            busy: false,
            epoch: 0,
            quitting: false,
            waiting_for_auth_quit: false,
            logged_out_unsaved_on_quit: false,
            quitting_flag,
            ready_to_quit: false,
            pending_stops: vec![],
            #[cfg(test)]
            quit_requests: Default::default(),
            #[cfg(test)]
            mac_commands: Default::default(),
            #[cfg(test)]
            hide_override: None,
            #[cfg(test)]
            fail_quit_flush_for_test: false,
        };
        session.begin_startup_auth(window, true, cx);
        session.start_update_check(cx);
        session
    }

    fn finish_quit_request(owner: gpui::WeakEntity<Self>, cx: &mut App) {
        if let Err(error) = Lifecycle::request_quit(cx)
            && error.kind() != std::io::ErrorKind::Interrupted
        {
            if let Some(handle) = cx.windows().into_iter().next() {
                if handle
                    .update(cx, |_, window, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            v.handle_quit_persistence_failure(Some(window), cx);
                        });
                    })
                    .is_err()
                {
                    let _ = owner.update(cx, |v, cx| {
                        v.handle_quit_persistence_failure(None, cx);
                    });
                }
            } else {
                let _ = owner.update(cx, |v, cx| {
                    v.handle_quit_persistence_failure(None, cx);
                });
            }
        }
    }

    pub(crate) fn handle_quit_persistence_failure(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.quitting = false;
        self.waiting_for_auth_quit = false;
        self.quitting_flag.set(false);
        self.ready_to_quit = false;
        self.busy = false;
        if self.page == PageId::Sources {
            if let Some(w) = window.as_deref_mut() {
                self.close_sources(w, cx);
            } else {
                self.library.choice = None;
                self.library.quality_prompt = None;
                self.page = self.displayed_page();
            }
        }
        if self.page == PageId::Request {
            if let Some(w) = window.as_deref_mut() {
                self.finish_request_review(w, cx);
            } else {
                self.catalog.clear_review();
                self.page = self.request_origin();
            }
        }
        self.clear_playback_for_quit(window.as_deref_mut(), cx);
        if self.page == PageId::Player && !self.library.servers().is_empty() {
            self.discovery
                .nav
                .update(cx, |nav, cx| nav.set_selected("library", cx));
            self.go(PageId::Library, cx);
        }
        if std::mem::take(&mut self.logged_out_unsaved_on_quit) {
            let removed_seerr =
                self.drop_unsaved_seerr_after_quit_failure(window.as_deref_mut(), cx);
            let unsaved_ids: Vec<String> = self
                .auth
                .unsaved_servers(self.library.servers())
                .into_iter()
                .map(|s| s.id)
                .collect();
            let removed_jf = !unsaved_ids.is_empty();
            if removed_jf {
                let mut active_detail_removed = false;
                let mut active_series_removed = false;
                for id in &unsaved_ids {
                    if let Some((pos, removed)) =
                        self.library
                            .remove_account_opt(id, window.as_deref_mut(), cx)
                    {
                        self.catalog.clear_jf_rename_for(id);
                        self.watch_together.on_server_removed(&removed.id);
                        active_detail_removed |= self.details.on_jellyfin_account_removed(pos, cx);
                        self.history.on_jellyfin_account_removed(pos, &removed.id);
                        if self.tv.active_account() == Some(removed.id.as_str()) {
                            self.tv.clear(cx);
                            active_series_removed = true;
                        }
                    }
                }
                self.discovery.invalidate_connections(cx);
                if let Some(w) = window.as_deref_mut() {
                    self.library.refresh_server_selector(w, cx, true);
                    self.sync_jellyfin_settings(w, cx);
                    self.sync_discovery_selectors(w, cx);
                }
                if self.library.servers().is_empty() {
                    self.details.clear(cx);
                    self.tv.clear(cx);
                    if let Some(w) = window.as_deref_mut() {
                        self.settings.update(cx, |sheet, cx| sheet.close(w, cx));
                    }
                    self.go(PageId::Connect, cx);
                } else if (self.page == PageId::Details
                    && (active_detail_removed || !self.details.is_open()))
                    || (self.page == PageId::Series
                        && (active_series_removed || !self.tv.is_open()))
                    || self.page == PageId::Player
                {
                    self.discovery
                        .nav
                        .update(cx, |nav, cx| nav.set_selected("library", cx));
                    self.go(PageId::Library, cx);
                }
            }
            if !self.library.servers().is_empty()
                && let Some(w) = window
            {
                if self.page == PageId::Library && removed_jf {
                    self.library_return(w, cx);
                } else if removed_seerr || removed_jf {
                    match self.page {
                        PageId::Discovery => self.return_discovery(w, cx),
                        PageId::Requests if removed_seerr => self.refresh_requests(w, cx),
                        PageId::Details if self.details.is_open() => {
                            self.reload_detail(w, cx);
                        }
                        _ => {}
                    }
                }
            }
        }
        self.fail("Could not save your preferences before quitting.", cx);
    }

    fn remember_close_action(&mut self, action: preferences::CloseAction, cx: &mut Context<Self>) {
        if self.preferences.snapshot().close_action != preferences::CloseAction::AskOnce {
            return;
        }
        self.edit_preferences(|settings| settings.close_action = action, cx);
        self.close_select
            .update(cx, |select, cx| select.set_by_value(action.id(), cx));
    }

    fn minimize_on_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.form.erase_password(cx);
        self.catalog.clear_secret(cx);
        self.hide_to_tray(window, cx)
    }

    fn hide_to_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(test)]
        let result = if let Some(hook) = self.hide_override.clone() {
            hook(window, cx)
        } else {
            platform::hide(window, cx)
        };
        #[cfg(not(test))]
        let result = platform::hide(window, cx);
        if result.is_err() {
            self.fail("Could not minimise FinSeerr. The window is still open.", cx);
            return false;
        }
        self.cursor.set_hidden(None, false);
        self.watch.release_display();
        self.reel.clear(cx);
        if let Some(player) = &self.watch.engine
            && !self.preferences.snapshot().play_hidden
        {
            // An explicit pause cannot restart a movie that was already paused.
            player.pause();
            self.watch.pause_pending_switch();
            self.watch.hide_screening();
        }
        true
    }

    // GPUI's final shutdown hook has a short deadline. Drain progress reports
    // before asking the platform to terminate, including Quit from the tray.
    fn prepare_quit(&mut self, cx: &mut Context<Self>) -> bool {
        // The GPUI test platform's quit() is a no-op. Observe the lifecycle
        // request here, before control passes to the platform.
        #[cfg(test)]
        self.quit_requests.set(self.quit_requests.get() + 1);
        if self.ready_to_quit {
            self.auth.cancel_pending();
            return true;
        }
        if self.quitting || self.waiting_for_auth_quit {
            return false;
        }
        // Complete any active credential mutation/rollback or pending session logout
        // BEFORE touching cursor/reel, setting `quitting`, or stopping playback/sessions so
        // a timeout leaves playback monitoring, pending callbacks, and live sessions intact.
        let active_mutation = self.auth.active_mutation();
        let pending_logouts = self.auth.logout_tracker();
        if active_mutation.is_some() || pending_logouts.has_pending() {
            self.waiting_for_auth_quit = true;
            self.quitting_flag.set(true);
            let wait = cx.background_executor().spawn_blocking(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                if let Some(tracker) = active_mutation {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if !tracker.wait_timeout(remaining) {
                        return true;
                    }
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                !pending_logouts.wait_timeout(remaining)
            });
            cx.spawn(async move |this, cx| {
                let timed_out = wait.await;
                let _ = this.update(cx, |v, cx| {
                    v.waiting_for_auth_quit = false;
                    v.quitting_flag.set(false);
                    if timed_out {
                        v.fail(
                            "Still finishing credential cleanup. Wait a moment and try quitting again.",
                            cx,
                        );
                        return;
                    }
                    if v.auth.has_mutation() || v.auth.logout_tracker().has_pending() {
                        if v.prepare_quit(cx) {
                            let owner = cx.weak_entity();
                            cx.defer(move |cx| Self::finish_quit_request(owner, cx));
                        }
                        return;
                    }
                    if v.begin_quit_cleanup(cx) {
                        let owner = cx.weak_entity();
                        cx.defer(move |cx| Self::finish_quit_request(owner, cx));
                    }
                });
            })
            .detach();
            cx.notify();
            return false;
        }
        self.begin_quit_cleanup(cx)
    }

    fn begin_quit_cleanup(&mut self, cx: &mut Context<Self>) -> bool {
        // Check pending saves before stopping playback or logging out.
        #[cfg(test)]
        let flush_failed = self.fail_quit_flush_for_test || self.preferences.flush().is_err();
        #[cfg(not(test))]
        let flush_failed = self.preferences.flush().is_err();
        if flush_failed {
            self.fail("Could not save your preferences before quitting.", cx);
            return false;
        }
        if self.watchlist.flush().is_err() {
            self.fail("Could not save your watchlist before quitting.", cx);
            return false;
        }
        self.cursor.set_hidden(None, false);
        self.reel.clear(cx);
        self.watch_together.leave_for_quit();
        self.auth.cancel_pending();
        let tickets = self.tickets.finish_writes();
        let mut stops = std::mem::take(&mut self.pending_stops);
        stops.extend(self.watch.take_session());
        self.clear_playback_for_quit(None, cx);
        let servers = self.auth.unsaved_servers(self.library.servers());
        let seerr_clients: Vec<_> = self
            .catalog
            .connections
            .iter()
            .filter(|c| !c.client.saved)
            .map(|c| c.client.clone())
            .collect();
        self.logged_out_unsaved_on_quit = !servers.is_empty() || !seerr_clients.is_empty();
        if tickets.is_none() && stops.is_empty() && servers.is_empty() && seerr_clients.is_empty() {
            self.ready_to_quit = true;
            return true;
        }
        self.quitting = true;
        self.quitting_flag.set(true);
        self.epoch += 1;
        let cleanup = cx.background_executor().spawn(async move {
            if let Some(writer) = tickets {
                let _ = writer.join();
            }
            for finish in stops {
                finish.finish();
            }
            for server in servers {
                server.logout();
            }
            for client in seerr_clients {
                client.logout();
            }
        });
        cx.spawn(async move |this, cx| {
            cleanup.await;
            let _ = this.update(cx, |v, cx| {
                v.ready_to_quit = true;
                let owner = cx.weak_entity();
                cx.defer(move |cx| Self::finish_quit_request(owner, cx));
            });
        })
        .detach();
        cx.notify();
        false
    }

    fn fail(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    pub(crate) fn showing_player(&self) -> bool {
        self.shell.is_compact() || self.page == PageId::Player
    }

    fn go(&mut self, page: PageId, cx: &mut Context<Self>) {
        self.cursor.set_hidden(None, false);
        if self.reel.active() {
            self.reel.clear(cx);
        }
        self.discovery.dismiss_filters();
        self.library.cancel_hover();
        self.epoch += 1;
        self.page = page;
        if !self.library_rail_page(cx) {
            self.library.clear_rail_backdrop_queue();
        }
        self.record_page_history(page, cx);
        self.error = None;
        self.busy = false;
        self.shell.canvas_scroll().set_offset(Default::default());
        cx.notify();
    }

    // One foreground operation per page. Discard late completions after navigation.
    fn run<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let epoch = self.epoch;
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |view, cx| {
                    if view.epoch != epoch {
                        return;
                    }
                    view.busy = false;
                    match result {
                        Ok(value) => apply(view, value, window, cx),
                        Err(error) => view.fail(error, cx),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn warning(&self, cx: &Context<Self>) -> Option<HikBanner> {
        if matches!(self.page, PageId::Sources | PageId::Request) {
            return None;
        }
        self.warning_banner(cx)
    }

    fn warning_banner(&self, cx: &Context<Self>) -> Option<HikBanner> {
        let msg = self.error.clone()?;
        Some(
            HikBanner::new("notice", msg).tone(BannerTone::Warn).action(
                HikButton::new("dismiss", "Dismiss")
                    .small(true)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.error = None;
                        cx.notify();
                    })),
            ),
        )
    }

    pub(crate) fn finish_ended_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watch_together_controls_playback() {
            if let Some(room) = &self.watch_together.room {
                room.next_item();
            }
            return;
        }
        if self.page == PageId::Player {
            self.back_to_library(window, cx);
        } else {
            self.cancel_countdown();
            self.stop_playback(window, cx);
            cx.notify();
        }
    }

    fn back_to_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == PageId::Player && crate::platform::fullscreen(window) {
            crate::platform::toggle_fullscreen(window);
        }
        self.form.erase_password(cx);
        self.form.pair = None;
        if self.page == PageId::Player {
            if self.watch_together_controls_playback() {
                self.leave_watch_together_group(cx);
            }
            let series = self.came_from_series();
            self.restore_player_origin(cx);
            self.stop_playback(window, cx);
            if series && self.tv.is_open() {
                self.return_to_series(window, cx);
                return;
            }
        }
        let position = self.details.clear(cx);
        if self.browsing_discovery(cx) {
            self.return_discovery(window, cx);
            return;
        }
        if self.discovery.nav.read(cx).selected() == "tickets" {
            self.go(PageId::Tickets, cx);
            window.focus(&self.shell.focus_handle(cx), cx);
            return;
        }
        if self.discovery.nav.read(cx).selected() == "requests" {
            self.open_requests(window, cx);
            return;
        }
        self.go(PageId::Library, cx);
        if let Some(offset) = position {
            self.library.scroll.set_offset(offset);
        }
        self.library.restore_focus(window, cx);
        self.library_return(window, cx);
    }
}

impl Render for Session {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = HikUiState::window_snapshot(window, cx);
        let t = ui.theme;
        let compact = self.shell.is_compact();
        if compact && !self.quitting {
            if self.reel.active() {
                self.reel.clear(cx);
            }
            if self.watch.needs_monitor() {
                self.monitor_player(window, cx);
            }
        } else if !self.quitting
            && !self.showing_player()
            && !self.watch_together_active()
            && self.watch.needs_browse_pause()
        {
            self.pause_for_browsing(window, cx);
        }
        if self.page == PageId::Sources && !self.sources_open() && !self.quitting {
            self.close_sources(window, cx);
        }
        if self.request_closed() && !self.quitting {
            self.finish_request_review(window, cx);
        }
        let displayed = self.displayed_page();
        self.sync_filter_modal_dismissal(cx);
        self.refresh_watchlist_view_if_stale(displayed, window, cx);
        self.refresh_ratings(displayed, window, cx);
        self.sync_rail_backdrop_if_needed(window, cx);
        self.sync_video_cursor(window, cx);
        if displayed == PageId::Player
            && crate::platform::fullscreen(window)
            && !compact
            && !self.quitting
        {
            let player = self.player_screen(window, cx);
            return self
                .shell
                .overlays()
                .root(player, cx)
                .child(self.alerts.host.clone())
                .capture_any_mouse_down(cx.listener(Self::history_mouse_down))
                .on_key_down(cx.listener(Self::player_key))
                .into_any_element();
        }
        let opacity = if self.page == PageId::Library && !self.quitting {
            self.library.render_entry(ui, self.busy, window)
        } else {
            Some(1.)
        };
        if self
            .aspect
            .update(
                window,
                compact
                    && self.locked
                    && (self.watch.engine.is_some() || self.watch.image.is_some()),
                self.watch.aspect(),
            )
            .is_err()
        {
            self.locked = false;
            self.error = Some("Could not lock the window to the movie’s proportions.".into());
        }
        let content = if self.quitting {
            ShellContent::new(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(browse::loading_bar(
                        "quitting",
                        "Saving progress and signing out…",
                        &t,
                    )),
            )
        } else if compact {
            // Compact mode is always the dedicated mini-player, even when nothing
            // is playing or when entered from a browsing page. Expanding returns
            // to the preserved browsing page.
            let content = ShellContent::new(self.player_screen(window, cx));
            if self.watch.engine.is_some() || self.watch.image.is_some() {
                content.compact_item(self.compact_aspect_item(cx))
            } else {
                content
            }
        } else if opacity.is_none() {
            ShellContent::new(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(browse::loading_bar(
                        "opening-library",
                        "Loading your library",
                        &t,
                    )),
            )
        } else {
            let content = match displayed {
                PageId::Connect => ShellContent::new(self.connect_screen(&t, window, cx)),
                PageId::Library => self
                    .library_screen(&t, opacity.unwrap_or(1.), window, cx)
                    .navigation(&self.discovery.nav),
                PageId::Discovery => self
                    .discovery_screen(&t, window, cx)
                    .navigation(&self.discovery.nav),
                PageId::Series => ShellContent::new(self.series_screen(window, cx))
                    .sidebar(self.sidebar(&t, cx).track_focus(&self.rail_presence))
                    .navigation(&self.discovery.nav),
                PageId::Details => {
                    let content = self
                        .details_screen(&t, window, cx)
                        .navigation(&self.discovery.nav);
                    if self.browsing_discovery(cx) {
                        content.sidebar(self.discovery_sidebar(&t, cx))
                    } else {
                        content.sidebar(self.sidebar(&t, cx).track_focus(&self.rail_presence))
                    }
                }
                PageId::Request => unreachable!(),
                PageId::Tickets => self
                    .ticket_screen(&t, window, cx)
                    .sidebar(self.sidebar(&t, cx).track_focus(&self.rail_presence))
                    .navigation(&self.discovery.nav),
                PageId::Requests => self
                    .requests_screen(&t, window, cx)
                    .sidebar(self.sidebar(&t, cx).track_focus(&self.rail_presence))
                    .navigation(&self.discovery.nav),
                PageId::Sources => unreachable!(),
                PageId::Player => ShellContent::new(self.player_screen(window, cx))
                    .navigation(&self.discovery.nav),
            };
            if displayed != PageId::Connect {
                self.attach_titlebar_tools(content, cx)
            } else {
                content
            }
        };
        let ambient = self.page == PageId::Player
            && !compact
            && !self.quitting
            && self.watch.has_lit_frame()
            && !self.shell.overlays().has_modal(cx);
        let show_mac_mark = cfg!(target_os = "macos")
            && !compact
            && !self.quitting
            && !platform::fullscreen(window)
            && window.viewport_size().width >= px(720.)
            && self.preferences.snapshot().mac_title_bar_icon
            && !self.shell.overlays().has_modal(cx);
        self.shell
            .render(TITLE, content, window, cx)
            // Compact bypasses the standard shell's command bindings.
            .when(compact, |root| {
                root.capture_any_mouse_down(cx.listener(Self::history_mouse_down))
                    .capture_key_down(cx.listener(Self::capture_refresh))
            })
            .when(show_mac_mark, |root| {
                // HIK's app_icon is Windows-only. Keep this decorative mark
                // outside native controls and out of the toolbar's layout.
                let layout = hik_gpui::layout::ShellLayout::for_theme(t.id);
                root.child(
                    logo::mark(20.)
                        .debug_selector(|| "mac-title-bar-mark".into())
                        .absolute()
                        .left(px(if layout.glass { 276. } else { 236. }))
                        .top(px((layout.toolbar - 20.) / 2.)),
                )
            })
            .child(self.alerts.host.clone())
            .when(!compact && self.page != PageId::Player, |el| {
                el.on_key_down(cx.listener(|v, e, w, cx| {
                    if v.handle_app_shortcut(e, w, cx) {
                        cx.stop_propagation();
                    }
                }))
            })
            .when(ambient, |el| {
                let layout = hik_gpui::layout::ShellLayout::for_theme(t.id);
                let outer_radius = if layout.glass {
                    0.
                } else {
                    layout.canvas_radius
                };
                el.child(self.watch.window_glow(outer_radius))
            })
            .when(!compact && self.page == PageId::Discovery, |el| {
                el.on_key_down(cx.listener(Self::discovery_keys))
            })
            .when(!compact && self.page == PageId::Series, |el| {
                el.on_key_down(cx.listener(Self::series_key))
            })
            .when(compact || self.page == PageId::Player, |el| {
                el.on_key_down(cx.listener(Self::player_key))
            })
            .when(
                !compact
                    && matches!(
                        self.page,
                        PageId::Details | PageId::Sources | PageId::Request
                    ),
                |el| el.on_key_down(cx.listener(Self::detail_key)),
            )
            .into_any_element()
    }
}
