#![cfg_attr(windows, windows_subsystem = "windows")]

mod artwork;
mod availability;
mod browse;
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

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
type MacStorageCallback = Box<dyn FnOnce(&mut Session, &mut Window, &mut Context<Session>)>;

struct ActiveMigration {
    gate: connect::vault::MigrationGate,
    done: std::sync::mpsc::Receiver<()>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum PrepareStatus {
    Ready,
    Cancelled,
    PendingCleanupFailed,
    Failed(connect::vault::PrepareMigrationError),
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct CancelOnDrop(Option<connect::vault::MigrationGate>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(gate) = self.0.take() {
            gate.request_cancel();
        }
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum MigrationOutcome {
    Committed { cleanup_ok: bool },
    RolledBack { rollback_ok: bool },
}

#[cfg(test)]
type HideOverride = Rc<dyn Fn(&mut Window, &mut App) -> std::io::Result<()>>;

struct Session {
    shell: HikAppShell<Self>,
    spotlight: Entity<spotlight::Spotlight>,
    settings: Entity<hik_gpui::settings::SettingsSheet>,
    close_select: Entity<HikSelect>,
    mac_storage_select: Option<Entity<HikSelect>>,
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
    active_migration: Option<ActiveMigration>,
    #[cfg(test)]
    quit_requests: Rc<Cell<usize>>,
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.snapshot().sidebar_collapsed != collapsed {
            self.edit_preferences(|settings| settings.sidebar_collapsed = collapsed, cx);
        }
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
            mac_storage_select,
            tools,
        } = preferences::configure(shell, &preferences, &catalog, &auth, &media, window, cx);
        // A second launch or a Dock activation can restore the owner without
        // going through the tray's Show handler.
        // The OS can show a window without granting foreground activation.
        cx.observe_window_visibility(window, |view, _, window, cx| {
            if !window.is_visible() {
                view.cursor.set_hidden(None, false);
            }
            if window.is_visible() && hik_gpui::backend::system::resident(cx) {
                let _ = hik_gpui::backend::system::set_resident(false, TITLE, window, cx);
            }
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
            let migration = view.active_migration.take();
            if let Some(ref active) = migration {
                active.gate.request_cancel();
            }
            let mutation = view.auth.active_mutation();
            stops.extend(view.watch.take_session());
            cx.background_executor().spawn(async move {
                // GPUI's final shutdown hook grants ~200 ms; if migration or an active
                // credential transaction is still blocked past that budget, the on-disk
                // journal recovers on next launch.
                if let Some(active) = migration {
                    let _ = active.done.recv_timeout(Duration::from_millis(120));
                }
                if let Some(tracker) = mutation {
                    let _ = tracker.wait_timeout(Duration::from_millis(80));
                }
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
            })
        })
        .detach();
        let form = connect::Form::new(window, cx);
        let library = library::Library::new(&shell, cx);
        library.bind(window, cx);
        let details = details::Details::new(&shell, cx);
        let discovery = discovery::Discovery::new(&shell, window, cx);
        let watch = watch::Playback::new(preferences.snapshot().glow, cx);
        let spotlight = Self::make_spotlight(&shell, window, cx);
        let mut tickets = tickets::Book::new();
        tickets.init_controls(window, cx);
        let watchlist = watchlist::Watchlist::new();
        let requests = requests::Requests::new(cx);
        let mut session = Self {
            shell,
            spotlight,
            settings,
            close_select,
            mac_storage_select,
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
            active_migration: None,
            #[cfg(test)]
            quit_requests: Default::default(),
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
                        self.library.remove_account_opt(id, window.as_deref_mut(), cx)
                    {
                        self.catalog.clear_jf_rename_for(id);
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

    pub(crate) fn needs_mac_storage_prompt(&self, stay_signed_in: bool) -> bool {
        cfg!(target_os = "macos")
            && stay_signed_in
            && self.auth.store.vault_supported()
            && self.preferences.snapshot().mac_token_storage == preferences::MacTokenStorage::Ask
    }

    pub(crate) fn mac_storage_switch_blocked(&self) -> bool {
        self.busy
            || self.quitting
            || self.waiting_for_auth_quit
            || self.auth.restoring
            || self.auth.has_mutation()
            || self.catalog.is_busy()
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn switch_mac_token_storage(
        &mut self,
        mode: preferences::MacTokenStorage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_mac_token_storage_then(mode, window, None, cx);
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn switch_mac_token_storage_then(
        &mut self,
        mode: preferences::MacTokenStorage,
        window: &mut Window,
        on_complete: Option<MacStorageCallback>,
        cx: &mut Context<Self>,
    ) {
        let current = self.preferences.snapshot().mac_token_storage;
        if mode == current {
            return;
        }
        let report_failure = |v: &mut Session, msg: &'static str, cx: &mut Context<Session>| {
            if v.catalog.has_panel() {
                v.settings_notice(msg, cx);
            }
            v.fail(msg, cx);
        };
        if self.mac_storage_switch_blocked() {
            if let Some(select) = &self.mac_storage_select {
                select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
            }
            if on_complete.is_some() {
                report_failure(
                    self,
                    "Finishing account setup — try signing in again in a moment.",
                    cx,
                );
            }
            return;
        }
        let current_local = current == preferences::MacTokenStorage::LocalFile;
        let next_local = mode == preferences::MacTokenStorage::LocalFile;
        let has_local_artifacts = self
            .auth
            .store
            .vault()
            .has_local_file_artifacts()
            .unwrap_or(true);
        let has_pending_journal = self
            .auth
            .store
            .dir()
            .is_some_and(connect::vault::has_migration_journal);
        if current_local == next_local
            && (next_local || (!has_local_artifacts && !has_pending_journal))
        {
            let mut choices = self.preferences.snapshot();
            choices.mac_token_storage = mode;
            if self
                .preferences
                .save(choices)
                .and_then(|_| self.preferences.flush())
                .is_err()
            {
                let mut revert = self.preferences.snapshot();
                revert.mac_token_storage = current;
                let _ = self.preferences.save(revert);
                if let Some(select) = &self.mac_storage_select {
                    select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
                }
                report_failure(self, "Couldn’t save your credential storage preference.", cx);
                return;
            }
            self.auth.store.set_mac_local_file(next_local);
            self.auth
                .store
                .set_mac_storage_ask(mode == preferences::MacTokenStorage::Ask);
            if let Some(select) = &self.mac_storage_select {
                select.update(cx, |s, cx| s.set_by_value(mode.id(), cx));
            }
            cx.notify();
            if let Some(run) = on_complete {
                run(self, window, cx);
            }
            return;
        }
        let Some(lease) = self.auth.begin_mutation() else {
            if let Some(select) = &self.mac_storage_select {
                select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
            }
            return;
        };
        let mut keys: Vec<connect::vault::VaultKey> = self
            .auth
            .store
            .saved_accounts()
            .iter()
            .filter_map(|acc| acc.vault_key().ok())
            .collect();
        keys.push(connect::vault::VaultKey::Seerr);
        let vault = self.auth.store.vault();
        let profile_dir = self.auth.store.dir().map(std::path::Path::to_path_buf);
        let gate = connect::vault::MigrationGate::new();
        let (prepared_tx, prepared_rx) = std::sync::mpsc::channel::<PrepareStatus>();
        let (outcome_tx, outcome_rx) = std::sync::mpsc::channel::<MigrationOutcome>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        self.active_migration = Some(ActiveMigration {
            gate: gate.clone(),
            done: done_rx,
        });
        self.busy = true;
        let worker_gate = gate.clone();
        let migration_op = if current == preferences::MacTokenStorage::Ask && next_local {
            connect::vault::MigrationOp::ReconcileAskToLocal
        } else if !next_local && !current_local {
            connect::vault::MigrationOp::ReconcileLocalToKeychain
        } else {
            connect::vault::MigrationOp::Switch {
                target_local: next_local,
            }
        };
        // Dedicated worker owns prior-journal reconciliation -> journal write -> Phase 1 ->
        // commit/rollback -> journal cleanup independently of the foreground UI continuation.
        std::thread::spawn(move || {
            let _done = done_tx;
            if let Some(dir) = profile_dir.as_deref() {
                if connect::vault::has_migration_journal(dir)
                    && connect::vault::reconcile_interrupted_migration(
                        dir,
                        current_local,
                        vault.as_ref(),
                    )
                    .is_err()
                {
                    let _ = prepared_tx.send(PrepareStatus::PendingCleanupFailed);
                    return;
                }
                if worker_gate.is_cancelled() {
                    let _ = prepared_tx.send(PrepareStatus::Cancelled);
                    return;
                }
            }
            let keys = match vault.expand_migration_keys(next_local, &keys) {
                Ok(expanded) => expanded,
                Err(err) => {
                    let _ = prepared_tx.send(PrepareStatus::Failed(
                        connect::vault::PrepareMigrationError {
                            cause: err,
                            rollback_failed: false,
                        },
                    ));
                    return;
                }
            };
            if let Some(dir) = profile_dir.as_deref()
                && let Err(err) = connect::vault::write_migration_journal(
                    dir,
                    migration_op,
                    connect::vault::MigrationPhase::Preparing,
                    &keys,
                )
            {
                let _ = prepared_tx.send(PrepareStatus::Failed(
                    connect::vault::PrepareMigrationError {
                        cause: err,
                        rollback_failed: false,
                    },
                ));
                return;
            }
            let migration = match vault.prepare_local_file_migration(migration_op, &keys) {
                Ok(migration) => migration,
                Err(err) => {
                    if !err.rollback_failed
                        && let Some(dir) = profile_dir.as_deref()
                    {
                        let _ = connect::vault::remove_migration_journal(dir);
                    }
                    let _ = prepared_tx.send(PrepareStatus::Failed(err));
                    return;
                }
            };
            let decision = if worker_gate.is_cancelled() {
                let _ = prepared_tx.send(PrepareStatus::Cancelled);
                connect::vault::MigrationDecision::Cancel
            } else if prepared_tx.send(PrepareStatus::Ready).is_err() {
                worker_gate.request_cancel();
                connect::vault::MigrationDecision::Cancel
            } else {
                // Blocks until foreground commits or quit/drop cancels via `MigrationGate`.
                worker_gate.wait_decision()
            };
            let outcome = if decision == connect::vault::MigrationDecision::Commit {
                if let Some(dir) = profile_dir.as_deref() {
                    let _ = connect::vault::write_migration_journal(
                        dir,
                        migration_op,
                        connect::vault::MigrationPhase::CleaningSource,
                        &keys,
                    );
                }
                let cleanup_ok = vault.commit_local_file_migration(&migration).is_ok();
                if cleanup_ok
                    && let Some(dir) = profile_dir.as_deref()
                {
                    let _ = connect::vault::remove_migration_journal(dir);
                }
                MigrationOutcome::Committed { cleanup_ok }
            } else {
                let rollback_ok = vault.rollback_local_file_migration(&migration).is_ok();
                if rollback_ok
                    && let Some(dir) = profile_dir.as_deref()
                {
                    let _ = connect::vault::remove_migration_journal(dir);
                }
                MigrationOutcome::RolledBack { rollback_ok }
            };
            let _ = outcome_tx.send(outcome);
        });
        let bg = cx.background_executor().clone();
        let prepared_wait = bg.spawn(async move { prepared_rx.recv() });
        cx.spawn_in(window, async move |this, cx| {
            let mut cancel_guard = CancelOnDrop(Some(gate.clone()));
            let prepared = prepared_wait.await;
            let mut revert_select = false;
            match prepared {
                Ok(PrepareStatus::Ready) => {
                    let authorized = cx
                        .update(|_, cx| {
                            this.update(cx, |v, cx| {
                                gate.authorize_commit(|| {
                                    if v.quitting || v.waiting_for_auth_quit {
                                        return false;
                                    }
                                    let mut choices = v.preferences.snapshot();
                                    choices.mac_token_storage = mode;
                                    let saved = v
                                        .preferences
                                        .save(choices)
                                        .and_then(|_| v.preferences.flush());
                                    if saved.is_err() {
                                        let mut revert = v.preferences.snapshot();
                                        revert.mac_token_storage = current;
                                        let _ = v.preferences.save(revert);
                                        if let Some(select) = &v.mac_storage_select {
                                            select.update(cx, |s, cx| {
                                                s.set_by_value(current.id(), cx)
                                            });
                                        }
                                        report_failure(
                                            v,
                                            "Couldn’t save your credential storage preference.",
                                            cx,
                                        );
                                        return false;
                                    }
                                    if let Some(select) = &v.mac_storage_select {
                                        select.update(cx, |s, cx| s.set_by_value(mode.id(), cx));
                                    }
                                    true
                                })
                            })
                        })
                        .ok()
                        .and_then(|res| res.ok())
                        .unwrap_or(false);
                    if authorized {
                        cancel_guard.0 = None;
                    } else {
                        gate.request_cancel();
                        cancel_guard.0 = None;
                        revert_select = true;
                    }
                }
                Ok(PrepareStatus::Cancelled) => {
                    cancel_guard.0 = None;
                    revert_select = true;
                }
                Ok(PrepareStatus::PendingCleanupFailed) => {
                    cancel_guard.0 = None;
                    let _ = cx.update(|_, cx| {
                        let _ = this.update(cx, |v, cx| {
                            drop(lease);
                            v.busy = false;
                            v.active_migration = None;
                            if !v.quitting {
                                if let Some(select) = &v.mac_storage_select {
                                    select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
                                }
                                report_failure(
                                    v,
                                    "Couldn’t finish cleaning up a previous credential storage switch. Unlock your credential store and try again.",
                                    cx,
                                );
                            }
                            cx.notify();
                        });
                    });
                    return;
                }
                Ok(PrepareStatus::Failed(err)) => {
                    cancel_guard.0 = None;
                    let msg = if err.rollback_failed {
                        "Couldn’t move saved sign-ins, and rollback of the destination store failed. FinSeerr will retry cleanup on next launch."
                    } else {
                        "Couldn’t move saved sign-ins to the new credential store."
                    };
                    let _ = cx.update(|_, cx| {
                        let _ = this.update(cx, |v, cx| {
                            drop(lease);
                            v.busy = false;
                            v.active_migration = None;
                            if !v.quitting {
                                if let Some(select) = &v.mac_storage_select {
                                    select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
                                }
                                report_failure(v, msg, cx);
                            }
                            cx.notify();
                        });
                    });
                    return;
                }
                Err(_) => {
                    cancel_guard.0 = None;
                    let _ = cx.update(|_, cx| {
                        let _ = this.update(cx, |v, cx| {
                            drop(lease);
                            v.busy = false;
                            v.active_migration = None;
                            if !v.quitting {
                                if let Some(select) = &v.mac_storage_select {
                                    select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
                                }
                                report_failure(
                                    v,
                                    "Couldn’t move saved sign-ins to the new credential store.",
                                    cx,
                                );
                            }
                            cx.notify();
                        });
                    });
                    return;
                }
            }
            let outcome = bg.spawn(async move { outcome_rx.recv().ok() }).await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    drop(lease);
                    v.busy = false;
                    v.active_migration = None;
                    if revert_select && !v.quitting
                        && let Some(select) = &v.mac_storage_select
                    {
                        select.update(cx, |s, cx| s.set_by_value(current.id(), cx));
                    }
                    match outcome {
                        Some(MigrationOutcome::Committed { cleanup_ok: true }) => {
                            v.auth
                                .store
                                .set_mac_storage_ask(mode == preferences::MacTokenStorage::Ask);
                            v.auth.startup_warning = None;
                            if !v.quitting
                                && let Some(run) = on_complete
                            {
                                run(v, w, cx);
                            }
                        }
                        Some(MigrationOutcome::Committed { cleanup_ok: false }) => {
                            v.auth
                                .store
                                .set_mac_storage_ask(mode == preferences::MacTokenStorage::Ask);
                            if !v.quitting {
                                report_failure(
                                    v,
                                    "Moved saved sign-ins, but couldn’t clear the previous credential store. FinSeerr will retry cleanup on next launch.",
                                    cx,
                                );
                            }
                        }
                        Some(MigrationOutcome::RolledBack { rollback_ok: true }) => {}
                        Some(MigrationOutcome::RolledBack { rollback_ok: false }) | None => {
                            if !v.quitting {
                                report_failure(
                                    v,
                                    "Couldn’t roll back credential storage after a failed switch. FinSeerr will retry cleanup on next launch.",
                                    cx,
                                );
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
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
        // Complete any active credential migration or ordinary credential mutation/rollback
        // BEFORE touching cursor/reel, setting `quitting`, or stopping playback/sessions so
        // a timeout leaves playback monitoring, pending callbacks, and live sessions intact.
        let active_migration = self.active_migration.take();
        let active_mutation = self.auth.active_mutation();
        if active_migration.is_some() || active_mutation.is_some() {
            if let Some(ref active) = active_migration {
                active.gate.request_cancel();
            }
            self.waiting_for_auth_quit = true;
            self.quitting_flag.set(true);
            let wait = cx.background_executor().spawn_blocking(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                if let Some(active) = active_migration {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    match active.done.recv_timeout(remaining) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            return (Some(active), true);
                        }
                    }
                }
                if let Some(tracker) = active_mutation {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if !tracker.wait_timeout(remaining) {
                        return (None, true);
                    }
                }
                (None, false)
            });
            cx.spawn(async move |this, cx| {
                let (still_migrating, timed_out) = wait.await;
                let _ = this.update(cx, |v, cx| {
                    v.waiting_for_auth_quit = false;
                    v.quitting_flag.set(false);
                    if let Some(still_running) = still_migrating {
                        v.active_migration = Some(still_running);
                    }
                    if timed_out {
                        v.fail(
                            "Still finishing credential cleanup. Wait a moment and try quitting again.",
                            cx,
                        );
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
        // Preflight preference persistence before irreversible playback stop and session logouts.
        #[cfg(test)]
        let flush_failed = self.fail_quit_flush_for_test || self.preferences.flush().is_err();
        #[cfg(not(test))]
        let flush_failed = self.preferences.flush().is_err();
        if flush_failed {
            self.fail("Could not save your preferences before quitting.", cx);
            return false;
        }
        self.cursor.set_hidden(None, false);
        self.reel.clear(cx);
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
        self.epoch += 1;
        self.page = page;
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
        let (msg, clears_startup) = match (&self.error, &self.auth.startup_warning) {
            (Some(err), Some(startup)) => (format!("{startup} {err}"), true),
            (Some(err), None) => (err.clone(), false),
            (None, Some(startup)) => (startup.clone(), true),
            (None, None) => return None,
        };
        Some(
            HikBanner::new("notice", msg)
                .tone(BannerTone::Warn)
                .action(
                    HikButton::new("dismiss", "Dismiss")
                        .small(true)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.error = None;
                            if clears_startup {
                                v.auth.startup_warning = None;
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    pub(crate) fn finish_ended_playback(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let ui = HikUiState::snapshot(cx);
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
        self.refresh_ratings(displayed, window, cx);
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
                Page::row()
                    .child(HikSpinner::new("quitting", "Signing out"))
                    .child("Saving progress and signing out…"),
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
                    let content = ShellContent::new(self.details_screen(&t, window, cx))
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
            .when(ambient, |el| el.child(self.watch.window_glow()))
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
