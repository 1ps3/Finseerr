use super::*;
use jellyfin::Pairing;

pub(crate) mod store;
#[cfg(test)]
mod tests;
pub(crate) mod vault;

pub(crate) use vault::{platform_storage_summary, platform_vault_supported};

enum PersistControl {
    Checkbox(Entity<HikCheckbox>),
    Switch(Entity<HikSwitch>),
}

pub(super) struct Form {
    pub(super) address: Entity<HikTextInput>,
    pub(super) username: Entity<HikTextInput>,
    pub(super) password: Entity<PasswordField>,
    pub(super) nickname: Entity<HikTextInput>,
    stay_signed_in: PersistControl,
    pub pair: Option<Pairing>,
    approve: FocusHandle,
}

impl Form {
    pub fn new(window: &mut Window, cx: &mut Context<Session>) -> Self {
        let stay_signed_in = PersistControl::Checkbox(cx.new(|cx| {
            HikCheckbox::new(
                "stay-signed-in",
                "Stay signed in",
                CheckboxState::Unchecked,
                cx,
            )
            .disabled(!platform_vault_supported())
        }));
        let form = Self::fields(
            ["address", "username", "password", "nickname"],
            stay_signed_in,
            cx,
        );
        window.focus(&form.address.focus_handle(cx), cx);
        form
    }

    pub fn settings(cx: &mut Context<Session>) -> Self {
        let state = if platform_vault_supported() {
            SwitchState::new(false)
        } else {
            SwitchState::new(false).disabled()
        };
        let stay_signed_in = PersistControl::Switch(
            cx.new(|cx| HikSwitch::new("jf-stay-signed-in", "Stay signed in", state, cx)),
        );
        Self::fields(
            [
                "jellyfin-address",
                "jellyfin-user",
                "jellyfin-password",
                "jellyfin-nickname",
            ],
            stay_signed_in,
            cx,
        )
    }

    fn fields(
        [url, user, secret, nick]: [&'static str; 4],
        stay_signed_in: PersistControl,
        cx: &mut Context<Session>,
    ) -> Self {
        let address = cx.new(|cx| {
            HikTextInput::new(
                url,
                "Server address",
                "",
                "https://jellyfin.example.com",
                cx,
            )
        });
        let username =
            cx.new(|cx| HikTextInput::new(user, "Username", "", "Jellyfin username", cx));
        let password = cx.new(|cx| PasswordField::new(secret, cx));
        let nickname = cx.new(|cx| {
            HikTextInput::new(
                nick,
                "Nickname",
                "",
                "Optional nickname (e.g. Living Room)",
                cx,
            )
        });
        Self {
            address,
            username,
            password,
            nickname,
            stay_signed_in,
            pair: None,
            approve: cx.focus_handle().tab_stop(true),
        }
    }

    pub fn erase_password(&self, cx: &mut Context<Session>) {
        self.password.update(cx, |field, cx| field.set_text("", cx));
    }

    pub(crate) fn stay_signed_in(&self, cx: &App) -> bool {
        match &self.stay_signed_in {
            PersistControl::Checkbox(cb) => cb.read(cx).state() == CheckboxState::Checked,
            PersistControl::Switch(sw) => sw.read(cx).value(),
        }
    }

    pub(crate) fn reset_stay_signed_in(&self, cx: &mut Context<Session>) {
        match &self.stay_signed_in {
            PersistControl::Checkbox(cb) => {
                cb.update(cx, |c, cx| c.set_state(CheckboxState::Unchecked, cx));
            }
            PersistControl::Switch(sw) => {
                sw.update(cx, |s, cx| s.set_value(false, cx));
            }
        }
    }

    pub(crate) fn set_stay_signed_in_enabled(&self, enabled: bool, cx: &mut Context<Session>) {
        match &self.stay_signed_in {
            PersistControl::Checkbox(cb) => {
                cb.update(cx, |c, cx| {
                    if !enabled {
                        c.set_state(CheckboxState::Unchecked, cx);
                    }
                    c.set_disabled(!enabled, cx);
                });
            }
            PersistControl::Switch(sw) => {
                sw.update(cx, |s, cx| {
                    if !enabled {
                        s.set_value(false, cx);
                    }
                    s.set_disabled(!enabled, cx);
                });
            }
        }
    }

    fn stay_signed_in_checkbox(&self) -> Option<Entity<HikCheckbox>> {
        match &self.stay_signed_in {
            PersistControl::Checkbox(cb) => Some(cb.clone()),
            PersistControl::Switch(_) => None,
        }
    }

    pub(crate) fn stay_signed_in_switch(&self) -> Option<Entity<HikSwitch>> {
        match &self.stay_signed_in {
            PersistControl::Switch(sw) => Some(sw.clone()),
            PersistControl::Checkbox(_) => None,
        }
    }

    pub(crate) fn prefill_address(&self, address: &str, cx: &mut Context<Session>) -> bool {
        let trimmed = address.trim();
        if trimmed.is_empty() || !self.address.read(cx).text().trim().is_empty() {
            return false;
        }
        self.address
            .update(cx, |field, cx| field.set_text(trimmed, cx));
        true
    }

    pub(crate) fn clear_settings_fields(&mut self, cx: &mut Context<Session>) {
        self.pair = None;
        self.reset_stay_signed_in(cx);
        self.erase_password(cx);
        for input in [&self.address, &self.username, &self.nickname] {
            input.update(cx, |field, cx| field.set_text("", cx));
        }
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Session>) {
        self.pair = None;
        self.reset_stay_signed_in(cx);
        self.erase_password(cx);
        for input in [&self.address, &self.username, &self.nickname] {
            input.update(cx, |field, cx| field.set_text("", cx));
        }
        window.focus(&self.address.focus_handle(cx), cx);
    }
}

pub(crate) struct MutationTracker {
    done: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}

impl MutationTracker {
    fn new() -> Self {
        Self {
            done: std::sync::Mutex::new(false),
            cv: std::sync::Condvar::new(),
        }
    }

    pub(crate) fn wait_timeout(&self, timeout: std::time::Duration) -> bool {
        let guard = self.done.lock().unwrap_or_else(|e| e.into_inner());
        let (done, _) = self
            .cv
            .wait_timeout_while(guard, timeout, |done| !*done)
            .unwrap_or_else(|e| e.into_inner());
        *done
    }
}

pub(crate) struct MutationLease {
    tracker: std::sync::Arc<MutationTracker>,
}

impl Drop for MutationLease {
    fn drop(&mut self) {
        let mut done = self.tracker.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.tracker.cv.notify_all();
    }
}

pub(crate) struct AuthState {
    pub(crate) store: store::AuthStore,
    pub(crate) restoring: bool,
    pub(crate) restore_generation: u64,
    pub(crate) startup_warning: Option<String>,
    // Unlike page busy state, a vault mutation lasts through metadata commit
    // or rollback, even if the user has already navigated to another page.
    mutation: std::sync::Weak<MutationTracker>,
    pub(crate) saved_select: Entity<HikSelect>,
    pub(crate) remembered_select: Entity<HikSelect>,
}

impl AuthState {
    pub(crate) fn new(shell: &HikAppShell<Session>, cx: &mut Context<Session>) -> Self {
        let saved_select = cx.new(|cx| {
            HikSelect::new(
                "jf-saved-select",
                "Saved Jellyfin sign-ins",
                SelectState::new(vec![], 0),
                shell.overlays(),
                cx,
            )
        });
        let remembered_select = cx.new(|cx| {
            HikSelect::new(
                "jf-remembered-select",
                "Remembered Jellyfin servers",
                SelectState::new(vec![], 0),
                shell.overlays(),
                cx,
            )
        });
        Self {
            store: store::AuthStore::open_default(),
            restoring: false,
            restore_generation: 0,
            startup_warning: None,
            mutation: Default::default(),
            saved_select,
            remembered_select,
        }
    }

    pub(crate) fn begin_mutation(&mut self) -> Option<MutationLease> {
        if self.mutation.upgrade().is_some() {
            return None;
        }
        let tracker = std::sync::Arc::new(MutationTracker::new());
        self.mutation = std::sync::Arc::downgrade(&tracker);
        Some(MutationLease { tracker })
    }

    pub(crate) fn active_mutation(&self) -> Option<std::sync::Arc<MutationTracker>> {
        self.mutation.upgrade()
    }

    pub(crate) fn has_mutation(&self) -> bool {
        self.mutation.upgrade().is_some()
    }

    pub(crate) fn is_session_saved(&self, server: &Server) -> bool {
        self.store.is_session_saved(server)
    }

    pub(crate) fn unsaved_servers(&self, servers: Vec<Server>) -> Vec<Server> {
        servers
            .into_iter()
            .filter(|server| !self.is_session_saved(server))
            .collect()
    }

    pub(crate) fn cancel_pending(&mut self) {
        self.restore_generation += 1;
        self.restoring = false;
    }
}

struct TokenChange {
    key: vault::VaultKey,
    snapshot: vault::TokenSnapshot,
    label: String,
}

impl TokenChange {
    fn apply(
        vault: &dyn vault::Vault,
        server: &Server,
        save: bool,
        had_saved: bool,
    ) -> Result<Option<Self>, ()> {
        let key = vault::VaultKey::new(server.server_id(), server.user_id()).map_err(|_| ())?;
        // Always snapshot the actual destination before overwriting or forgetting so
        // an unindexed credential (beyond metadata cap or missing accounts.json) is
        // never erased on cancellation or commit failure.
        let include_inactive = !save
            && (had_saved || vault.has_local_file_artifacts().unwrap_or(true));
        let snapshot = vault.snapshot_token(&key, include_inactive).map_err(|_| ())?;
        if !save
            && !had_saved
            && snapshot.active.is_none()
            && snapshot.inactive_local.is_none()
            && snapshot.inactive_keychain.is_none()
            && snapshot.inactive_backup.is_none()
        {
            return Ok(None);
        }
        let label = if server.username().is_empty() {
            server.name.clone()
        } else {
            format!("{} ({})", server.username(), server.name)
        };
        if save {
            let encoded =
                vault::encode_jellyfin_secret(&server.address(), server.token()).map_err(|_| ())?;
            vault.save_token(&key, &label, &encoded).map_err(|_| ())?;
        } else if vault.forget_token(&key).is_err() {
            let _ = vault.restore_token_snapshot(&key, &label, &snapshot);
            return Err(());
        }
        Ok(Some(Self {
            key,
            snapshot,
            label,
        }))
    }

    fn rollback(self, vault: &dyn vault::Vault) -> std::io::Result<()> {
        vault.restore_token_snapshot(&self.key, &self.label, &self.snapshot)
    }
}

fn short_button_label(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn format_restore_notice(batch: &store::RestoreBatch) -> Option<String> {
    let expired = batch.expired_labels.join(", ");
    let unavailable = batch
        .unavailable
        .iter()
        .map(|(label, _)| label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let base = match (
        batch.expired_labels.is_empty(),
        batch.unavailable.is_empty(),
    ) {
        (true, true) => None,
        (false, true) => Some(format!(
            "Saved sign-in expired for {expired}. Sign in again to reconnect."
        )),
        (true, false) => {
            if batch.unavailable.len() == 1 {
                let (label, msg) = &batch.unavailable[0];
                Some(format!("{label} · {msg}"))
            } else {
                Some(format!(
                    "Couldn’t reconnect saved sign-ins ({unavailable}). Try again or sign in below."
                ))
            }
        }
        (false, false) => Some(format!(
            "Saved sign-in expired for {expired}. Couldn’t reconnect {unavailable}."
        )),
    };
    let upgrade = (!batch.upgrade_failed.is_empty()).then(|| {
        let failed = batch.upgrade_failed.join(", ");
        format!(
            "Couldn’t lock the saved sign-in ({failed}) to its server in your credential store. Sign in again to update it."
        )
    });
    match (base, upgrade) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

impl Session {
    pub(super) fn begin_startup_auth(
        &mut self,
        window: &mut Window,
        restore_seerr: bool,
        cx: &mut Context<Self>,
    ) {
        let storage = self.preferences.snapshot().mac_token_storage;
        let active_local = storage == crate::preferences::MacTokenStorage::LocalFile;
        self.auth.store.set_mac_local_file(active_local);
        self.auth
            .store
            .set_mac_storage_ask(storage == crate::preferences::MacTokenStorage::Ask);
        let supported = self.auth.store.vault_supported();
        self.form.set_stay_signed_in_enabled(supported, cx);
        self.catalog
            .jellyfin
            .set_stay_signed_in_enabled(supported, cx);
        if let Some(error) = self.auth.store.take_load_error() {
            self.error = Some(error);
        }
        self.sync_jellyfin_settings(window, cx);
        #[cfg(any(target_os = "macos", test))]
        if let Some(dir) = self.auth.store.dir().map(std::path::Path::to_path_buf)
            && vault::has_migration_journal(&dir)
            && let Some(lease) = self.auth.begin_mutation()
        {
            let vault = self.auth.store.vault();
            self.busy = true;
            let bg = cx.background_executor().clone();
            let job = bg.spawn(async move {
                vault::reconcile_interrupted_migration(&dir, active_local, vault.as_ref())
            });
            cx.spawn_in(window, async move |this, cx| {
                let res = job.await;
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |v, cx| {
                        drop(lease);
                        v.busy = false;
                        if res.is_err() && !v.quitting && !v.waiting_for_auth_quit {
                            v.auth.startup_warning = Some(
                                "Couldn’t finish cleaning up a previous credential storage switch."
                                    .into(),
                            );
                        }
                        if !v.quitting && !v.waiting_for_auth_quit {
                            v.finish_startup_auth(window, restore_seerr, cx);
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
            cx.notify();
            return;
        }
        self.finish_startup_auth(window, restore_seerr, cx);
    }

    fn finish_startup_auth(
        &mut self,
        window: &mut Window,
        restore_seerr: bool,
        cx: &mut Context<Self>,
    ) {
        if restore_seerr {
            self.restore_seerr(window, cx);
        }
        if self.auth.store.has_saved_accounts() {
            self.restore_saved_accounts(None, false, window, cx);
        } else if let Some(first) = self
            .auth
            .store
            .remembered_addresses()
            .first()
            .map(|entry| entry.address.clone())
            && self.form.prefill_address(&first, cx)
        {
            window.focus(&self.form.username.focus_handle(cx), cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn reset_auth_for_test(
        &mut self,
        store: store::AuthStore,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auth.cancel_pending();
        self.busy = false;
        self.error = None;
        self.auth.store = store;
        self.begin_startup_auth(window, false, cx);
    }

    pub(super) fn connect(&mut self, quick: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.quitting || self.auth.restoring {
            return;
        }
        let stay_signed_in = self.form.stay_signed_in(cx);
        if (!quick || self.form.pair.is_some())
            && (self.auth.has_mutation()
                || self.waiting_for_auth_quit
                || (self.needs_mac_storage_prompt(stay_signed_in)
                    && self.mac_storage_switch_blocked()))
        {
            self.fail(
                "Finishing account setup — try signing in again in a moment.",
                cx,
            );
            return;
        }
        let address = self.form.address.read(cx).text().trim().to_owned();
        let user = self.form.username.read(cx).text().trim().to_owned();
        let password = self.form.password.read(cx).text().to_owned();
        self.form.erase_password(cx);
        if let Some(pair) = self.form.pair.clone() {
            self.run_jellyfin_connect(stay_signed_in, false, window, cx, move || pair.complete());
        } else if address.is_empty() {
            window.focus(&self.form.address.focus_handle(cx), cx);
            self.fail(
                "Enter your Jellyfin server address, including https:// or http://.",
                cx,
            );
        } else if quick {
            self.run(
                window,
                cx,
                move || Pairing::begin(&address),
                |v, pair, window, cx| {
                    v.form.pair = Some(pair);
                    window.focus(&v.form.approve, cx);
                },
            );
        } else if user.is_empty() {
            window.focus(&self.form.username.focus_handle(cx), cx);
            self.fail("Enter the username you use for Jellyfin.", cx);
        } else {
            self.run_jellyfin_connect(stay_signed_in, false, window, cx, move || {
                Server::login(&address, &user, &password).map(Some)
            });
        }
    }

    #[cfg(all(not(test), target_os = "macos"))]
    pub(crate) fn prompt_mac_token_storage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_chosen: impl FnOnce(&mut Session, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        use crate::preferences::MacTokenStorage;
        if self.preferences.snapshot().mac_token_storage != MacTokenStorage::Ask {
            return false;
        }
        type OnChosen = std::rc::Rc<
            std::cell::RefCell<
                Option<Box<dyn FnOnce(&mut Session, &mut Window, &mut Context<Session>)>>,
            >,
        >;
        let callback: OnChosen =
            std::rc::Rc::new(std::cell::RefCell::new(Some(Box::new(on_chosen))));
        let cancel = cx.focus_handle().tab_stop(true);
        let local_focus = cx.focus_handle().tab_stop(true);
        let keychain_focus = cx.focus_handle().tab_stop(true);
        let overlays = self.shell.overlays().clone();
        overlays.present(
            hik_gpui::foundation::overlay::Layer::new(
                hik_gpui::foundation::overlay::OverlayKind::Confirmation,
                keychain_focus.clone(),
                window.focused(cx),
            ),
            window,
            cx,
            move |_v, _, _w, cx| {
                let t = &HikUiState::snapshot(cx).theme;
                let bg = if t.id.is_glass() {
                    t.bg_panel
                } else {
                    t.bg_card
                };
                let cb_local = std::rc::Rc::clone(&callback);
                let cb_keychain = std::rc::Rc::clone(&callback);
                let choose = |mode: MacTokenStorage, cb: OnChosen| {
                    cx.listener(move |v, _, w, cx| {
                        v.shell.overlays().dismiss(w, cx);
                        v.switch_mac_token_storage_then(mode, w, cb.borrow_mut().take(), cx);
                    })
                };
                let option_bg = if t.id.is_glass() {
                    t.bg_card
                } else {
                    t.bg_canvas
                };
                let option_card = |title: &'static str, body: &'static str| {
                    div()
                        .w_full()
                        .rounded(px(10.))
                        .bg(option_bg)
                        .border_1()
                        .border_color(t.border_subtle)
                        .px(px(12.))
                        .py(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(t.text_secondary)
                                .child(body),
                        )
                };
                let card = div()
                    .id("mac-storage-dialog")
                    .w(px(470.))
                    .max_w(gpui::relative(0.92))
                    .bg(bg)
                    .text_color(t.text_primary)
                    .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
                    .border_1()
                    .border_color(t.border_strong)
                    .shadow(t.float_shadows())
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Where should FinSeerr save your sign-in?"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.text_secondary)
                            .child("FinSeerr only saves session tokens, never your password. You can change this anytime in Settings → General."),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(option_card(
                                "macOS Keychain (Recommended)",
                                "Encrypted by macOS. Best for Developer ID releases; unsigned or dev rebuilds may ask for Keychain permission again.",
                            ))
                            .child(option_card(
                                "Local app file",
                                "Saved privately (0600) in FinSeerr’s Application Support folder so updates keep your sessions and never break app signing or show Keychain prompts.",
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .pt(px(4.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                HikButton::new("storage-cancel", "Cancel")
                                    .track_focus(&cancel)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.shell.overlays().dismiss(w, cx);
                                    })),
                            )
                            .child(
                                HikButton::new("storage-local", "Use local file")
                                    .track_focus(&local_focus)
                                    .on_click(choose(MacTokenStorage::LocalFile, cb_local)),
                            )
                            .child(
                                HikButton::new("storage-keychain", "Use Keychain")
                                    .variant(ButtonVariant::PrimaryCta)
                                    .track_focus(&keychain_focus)
                                    .on_click(choose(MacTokenStorage::Keychain, cb_keychain)),
                            ),
                    );
                hik_gpui::foundation::overlay::Panel::new(
                    card,
                    hik_gpui::foundation::focus::FocusTrap::new(vec![
                        cancel.clone(),
                        local_focus.clone(),
                        keychain_focus.clone(),
                    ])
                    .arrows(),
                )
            },
        );
        true
    }

    #[cfg(any(test, not(target_os = "macos")))]
    pub(crate) fn prompt_mac_token_storage(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
        _on_chosen: impl FnOnce(&mut Session, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        false
    }

    /// Authenticate with Jellyfin on a worker thread, persist the session token
    /// in the OS credential vault only when explicitly requested, remember the
    /// server address in profile-local metadata, and enter the library safely.
    pub(crate) fn run_jellyfin_connect(
        &mut self,
        stay_signed_in: bool,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<Option<Server>, String> + Send + 'static,
    ) {
        if self.busy || self.auth.restoring || self.quitting {
            return;
        }
        if self.auth.has_mutation() || self.waiting_for_auth_quit {
            let msg = "Finishing account setup — try signing in again in a moment.";
            if from_settings {
                self.settings_notice(msg, cx);
            } else {
                self.fail(msg, cx);
            }
            return;
        }
        if stay_signed_in {
            if self.needs_mac_storage_prompt(true) && self.mac_storage_switch_blocked() {
                let msg = "Finishing account setup — try signing in again in a moment.";
                if from_settings {
                    self.settings_notice(msg, cx);
                } else {
                    self.fail(msg, cx);
                }
                return;
            }
            let epoch = self.epoch;
            let catalog_gen = self.jellyfin_settings_generation();
            let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(work)));
            let slot_for_modal = std::sync::Arc::clone(&slot);
            if self.prompt_mac_token_storage(window, cx, move |v, w, cx| {
                if v.quitting
                    || v.epoch != epoch
                    || (from_settings && v.jellyfin_settings_generation() != catalog_gen)
                {
                    return;
                }
                if let Some(work) = slot_for_modal
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    v.run_jellyfin_connect(true, from_settings, w, cx, work);
                }
            }) {
                return;
            }
            let Some(work) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                return;
            };
            self.run_jellyfin_connect_inner(true, from_settings, window, cx, work);
            return;
        }
        self.run_jellyfin_connect_inner(false, from_settings, window, cx, work);
    }

    /// Run blocking logout or credential rollback work while holding `lease`,
    /// then notify the surviving `Session` view once `lease` has dropped so
    /// mutation-gated controls immediately re-enable.
    pub(crate) fn detach_mutation_work(
        &self,
        lease: MutationLease,
        cx: &mut Context<Self>,
        work: impl FnOnce() + Send + 'static,
    ) {
        let task = cx.background_executor().spawn_blocking(move || {
            let _lease = lease;
            work();
        });
        cx.spawn(async move |this, cx| {
            task.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn run_jellyfin_connect_inner(
        &mut self,
        stay_signed_in: bool,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<Option<Server>, String> + Send + 'static,
    ) {
        let Some(lease) = self.auth.begin_mutation() else {
            return;
        };
        let stay_signed_in = stay_signed_in && self.auth.store.vault_supported();
        self.busy = true;
        if !from_settings {
            self.error = None;
        }
        let epoch = self.epoch;
        let catalog_gen = self.jellyfin_settings_generation();
        let recovering = from_settings && self.recovery_sign_in();
        let vault = self.auth.store.vault();
        let bg = cx.background_executor().clone();
        let auth_task = bg.spawn_blocking(work);
        cx.spawn_in(window, async move |this, cx| {
            let result = auth_task.await;
            let bg_for_vault = bg.clone();
            let mut result_slot = Some(result);
            let mut lease_slot = Some(lease);
            let pending = cx
                .update(|_, cx| {
                    this.update(cx, |view, cx| {
                        let result = result_slot.take().unwrap();
                        let lease = lease_slot.take().unwrap();
                        let stale = view.quitting
                            || view.waiting_for_auth_quit
                            || view.epoch != epoch
                            || (from_settings
                                && view.jellyfin_settings_generation() != catalog_gen);
                        if stale {
                            if view.epoch == epoch {
                                view.busy = false;
                                cx.notify();
                            }
                            if let Ok(Some(server)) = result {
                                view.detach_mutation_work(lease, cx, move || {
                                    server.logout();
                                });
                            } else {
                                drop(lease);
                            }
                            return None;
                        }
                        match result {
                            Ok(Some(server))
                                if recovering && !view.watch.retry.accepts_sign_in(&server) =>
                            {
                                view.busy = false;
                                view.catalog.jellyfin.pair = None;
                                view.settings_notice(
                                    "Use the same Jellyfin server and account to resume this session.",
                                    cx,
                                );
                                view.detach_mutation_work(lease, cx, move || {
                                    server.logout();
                                });
                                None
                            }
                            Ok(Some(server)) => {
                                let had_saved = view.auth.store.saved_account(&server.id).is_some();
                                Some((server, had_saved, lease))
                            }
                            Ok(None) => {
                                drop(lease);
                                view.busy = false;
                                if from_settings {
                                    view.settings_notice("Still waiting for approval.", cx);
                                } else {
                                    view.fail(
                                        "Still waiting for approval. Enter the code in Jellyfin, then try again.",
                                        cx,
                                    );
                                }
                                None
                            }
                            Err(message) => {
                                drop(lease);
                                view.busy = false;
                                if from_settings {
                                    view.settings_notice(message, cx);
                                } else {
                                    view.fail(message, cx);
                                }
                                None
                            }
                        }
                    })
                    .ok()
                    .flatten()
                })
                .ok()
                .flatten();
            let Some((server, had_saved, lease)) = pending else {
                // Window or session entity dropped while auth was in flight: keep the
                // mutation lease held until logout of the newly created session finishes.
                if let (Some(Ok(Some(server))), Some(lease)) =
                    (result_slot.take(), lease_slot.take())
                {
                    bg_for_vault
                        .spawn_blocking(move || {
                            let _lease = lease;
                            server.logout();
                        })
                        .detach();
                }
                return;
            };

            let vault_for_op = vault.clone();
            let account = server.clone();
            let vault_outcome = bg
                .spawn_blocking(move || {
                    TokenChange::apply(vault_for_op.as_ref(), &account, stay_signed_in, had_saved)
                })
                .await;

            let bg_for_cleanup = bg.clone();
            let vault_for_drop = vault.clone();
            let mut vault_outcome = Some(vault_outcome);
            let mut lease_slot = Some(lease);
            let mut server_slot = Some(server);
            let updated = cx
                .update(|window, cx| {
                    this.update(cx, |view, cx| {
                        let vault_outcome = vault_outcome.take().unwrap();
                        let lease = lease_slot.take().unwrap();
                        let server = server_slot.take().unwrap();
                        let stale = view.quitting
                            || view.waiting_for_auth_quit
                            || view.epoch != epoch
                            || (from_settings
                                && view.jellyfin_settings_generation() != catalog_gen);
                        if stale {
                            if view.epoch == epoch {
                                view.busy = false;
                                cx.notify();
                            }
                            view.detach_mutation_work(lease, cx, move || {
                                if let Ok(Some(change)) = vault_outcome {
                                    let _ = change.rollback(vault.as_ref());
                                }
                                server.logout();
                            });
                            return;
                        }
                        view.busy = false;
                        let notice = match vault_outcome {
                            Ok(change) => {
                                let committed = if stay_signed_in {
                                    view.auth.store.commit_saved_connection(&server)
                                } else {
                                    view.auth.store.commit_unsaved_connection(&server)
                                };
                                if committed.is_err()
                                    && let Some(change) = change
                                {
                                    view.detach_mutation_work(lease, cx, move || {
                                        let _ = change.rollback(vault.as_ref());
                                    });
                                } else {
                                    drop(lease);
                                }
                                committed.err()
                            }
                            Err(()) => {
                                drop(lease);
                                if !had_saved {
                                    let _ = view.auth.store.commit_unsaved_connection(&server);
                                }
                                let action = if stay_signed_in { "update" } else { "remove" };
                                Some(format!(
                                    "Connected for this session. Couldn’t {action} the saved sign-in in {}.",
                                    view.auth.store.vault_name()
                                ))
                            }
                        };
                        let typed_nick = if from_settings {
                            view.catalog.jellyfin.nickname.read(cx).text().trim().to_owned()
                        } else {
                            view.form.nickname.read(cx).text().trim().to_owned()
                        };
                        let mut server = server;
                        if !typed_nick.is_empty() {
                            if let Ok(clean) = view.auth.store.set_nickname(&server.id, &typed_nick)
                            {
                                server.apply_nickname(&clean);
                            }
                        } else if let Some(saved_nick) = view.auth.store.nickname_for(&server.id) {
                            server.apply_nickname(saved_nick);
                        }
                        if from_settings {
                            view.settings.update(cx, |sheet, cx| sheet.close(window, cx));
                            view.catalog.jellyfin.clear_settings_fields(cx);
                        }
                        view.connected(server, window, cx);
                        view.sync_jellyfin_settings(window, cx);
                        if let Some(msg) = notice {
                            view.fail(msg, cx);
                        }
                        cx.notify();
                    })
                })
                .ok()
                .and_then(|r| r.ok())
                .is_some();
            if !updated {
                // Window or session entity dropped before continuation ran: roll back
                // the vault change while still holding the mutation lease.
                if let (Some(vault_outcome), Some(lease), Some(server)) =
                    (vault_outcome.take(), lease_slot.take(), server_slot.take())
                {
                    bg_for_cleanup
                        .spawn_blocking(move || {
                            let _lease = lease;
                            if let Ok(Some(change)) = vault_outcome {
                                let _ = change.rollback(vault_for_drop.as_ref());
                            }
                            server.logout();
                        })
                        .detach();
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn restore_saved_accounts(
        &mut self,
        only_account_id: Option<String>,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.auth.restoring || self.quitting {
            return;
        }
        if self.auth.has_mutation() || self.waiting_for_auth_quit {
            let msg = "Finishing account setup — try signing in again in a moment.";
            if from_settings {
                self.settings_notice(msg, cx);
            } else {
                self.fail(msg, cx);
            }
            return;
        }
        let connected_ids: std::collections::HashSet<String> = self
            .library
            .servers()
            .into_iter()
            .map(|server| server.id)
            .collect();
        let accounts: Vec<store::SavedAccount> = self
            .auth
            .store
            .saved_accounts()
            .iter()
            .filter(|account| {
                let id = account.account_id();
                !connected_ids.contains(&id)
                    && only_account_id.as_deref().is_none_or(|target| target == id)
            })
            .cloned()
            .collect();
        if accounts.is_empty() {
            if from_settings {
                self.settings_notice("Already connected.", cx);
            }
            return;
        }
        self.auth.restore_generation += 1;
        let generation = self.auth.restore_generation;
        let startup = only_account_id.is_none() && !from_settings && self.library.is_empty();
        self.auth.restoring = startup;
        self.busy = true;
        if from_settings {
            self.settings_notice("Reconnecting…", cx);
        } else {
            self.error = None;
        }
        let vault = self.auth.store.vault();
        let epoch = self.epoch;
        let panel = self.jellyfin_settings_generation();
        let bg = cx.background_executor().clone();
        let task = bg.spawn_blocking(move || {
            let batch = store::restore_accounts(accounts.clone(), vault.clone());
            (batch, accounts, vault)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (mut batch, accounts, vault) = task.await;
            let current = move |view: &mut Self, cx: &mut Context<Self>| {
                if view.quitting
                    || view.auth.restore_generation != generation
                    || view.epoch != epoch
                {
                    return false;
                }
                if from_settings && view.jellyfin_settings_generation() != panel {
                    view.busy = false;
                    cx.notify();
                    return false;
                }
                true
            };
            let mut mutation = None;
            if !batch.revoked.is_empty()
                || !batch.clear_active_only.is_empty()
                || !batch.upgrade_tokens.is_empty()
            {
                mutation = this
                    .update(cx, |view, cx| {
                        if !current(view, cx) {
                            return None;
                        }
                        let lease = view.auth.begin_mutation();
                        if lease.is_some() {
                            cx.notify();
                        }
                        lease
                    })
                    .ok()
                    .flatten();
                if mutation.is_none() {
                    return;
                }
                batch = bg
                    .spawn_blocking(move || {
                        if !batch.revoked.is_empty() || !batch.clear_active_only.is_empty() {
                            store::clear_rejected(&mut batch, &accounts, vault.as_ref());
                        }
                        if !batch.upgrade_tokens.is_empty() {
                            store::upgrade_legacy_tokens(&mut batch, vault.as_ref());
                        }
                        batch
                    })
                    .await;
            }
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |view, cx| {
                    drop(mutation);
                    if !current(view, cx) {
                        cx.notify();
                        return;
                    }
                    view.auth.restoring = false;
                    view.busy = false;
                    if !batch.revoked.is_empty() {
                        view.auth.store.prune_revoked(&batch.revoked);
                    }
                    let notice = format_restore_notice(&batch);
                    let mut restored = Vec::new();
                    for mut server in batch.connected {
                        if view.library.servers().iter().any(|s| s.id == server.id) {
                            continue;
                        }
                        if let Some(nick) = view.auth.store.nickname_for(&server.id) {
                            server.apply_nickname(nick);
                        }
                        view.auth.store.refresh_restored(&server);
                        restored.push(server);
                    }
                    let connected_count = restored.len();
                    if connected_count > 0 {
                        if from_settings {
                            view.settings
                                .update(cx, |sheet, cx| sheet.close(window, cx));
                        }
                        view.connected_batch(restored, window, cx);
                    }
                    view.sync_jellyfin_settings(window, cx);
                    if connected_count == 0 {
                        if !from_settings
                            && let Some(first) = view
                                .auth
                                .store
                                .remembered_addresses()
                                .first()
                                .map(|entry| entry.address.clone())
                            && view.form.prefill_address(&first, cx)
                        {
                            window.focus(&view.form.username.focus_handle(cx), cx);
                        }
                        if let Some(msg) = notice {
                            if from_settings {
                                view.settings_notice(msg, cx);
                            } else {
                                view.fail(msg, cx);
                            }
                        }
                    } else if let Some(msg) = notice {
                        view.fail(msg, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.auth.restoring {
            return;
        }
        self.auth.cancel_pending();
        self.busy = false;
        if let Some(first) = self
            .auth
            .store
            .remembered_addresses()
            .first()
            .map(|entry| entry.address.clone())
            && self.form.prefill_address(&first, cx)
        {
            window.focus(&self.form.username.focus_handle(cx), cx);
        } else {
            window.focus(&self.form.address.focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(crate) fn forget_saved_account(
        &mut self,
        account_id: String,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.waiting_for_auth_quit {
            return;
        }
        if self.auth.has_mutation() {
            let msg = "Finishing credential cleanup — try again in a moment.";
            if from_settings {
                self.settings_notice(msg, cx);
            } else {
                self.fail(msg, cx);
            }
            return;
        }
        if self.auth.restoring {
            self.auth.cancel_pending();
            self.busy = false;
        }
        if self.busy {
            return;
        }
        let Some(account) = self.auth.store.saved_account(&account_id).cloned() else {
            return;
        };
        let Some(lease) = self.auth.begin_mutation() else {
            return;
        };
        let epoch = self.epoch;
        let panel = self.jellyfin_settings_generation();
        let vault = self.auth.store.vault();
        let key_res = account.vault_key();
        self.busy = true;
        let bg = cx.background_executor().clone();
        let task = bg.spawn(async move {
            match key_res {
                Ok(key) => vault.forget_token(&key).map_err(|_| ()),
                Err(_) => Ok(()),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let deleted = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |view, cx| {
                    let _lease = lease;
                    if view.epoch == epoch {
                        view.busy = false;
                    }
                    if view.quitting
                        || view.epoch != epoch
                        || (from_settings && view.jellyfin_settings_generation() != panel)
                    {
                        // Complete the requested deletion, without touching the new page.
                        if deleted.is_ok() {
                            let _ = view.auth.store.remove_accounts_metadata(&[account_id]);
                        }
                        cx.notify();
                        return;
                    }
                    if deleted.is_err() {
                        let msg = format!(
                            "Couldn’t remove the saved sign-in from {}.",
                            view.auth.store.vault_name()
                        );
                        if from_settings {
                            view.settings_notice(msg, cx);
                        } else {
                            view.fail(msg, cx);
                        }
                        return;
                    }
                    if let Err(err) = view
                        .auth
                        .store
                        .remove_accounts_metadata(std::slice::from_ref(&account_id))
                    {
                        if from_settings {
                            view.settings_notice(err, cx);
                        } else {
                            view.fail(err, cx);
                        }
                        return;
                    }
                    view.sync_jellyfin_settings(window, cx);
                    let connected = view.library.servers().iter().any(|s| s.id == account_id);
                    let msg = if connected {
                        "Forgot saved sign-in. This account will sign out when FinSeerr closes."
                    } else {
                        "Forgot saved sign-in."
                    };
                    if from_settings {
                        view.settings_notice(msg, cx);
                    } else {
                        view.error = None;
                        if let Some(first) = view
                            .auth
                            .store
                            .remembered_addresses()
                            .first()
                            .map(|entry| entry.address.clone())
                        {
                            view.form.prefill_address(&first, cx);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn forget_all_saved_accounts(
        &mut self,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.waiting_for_auth_quit {
            return;
        }
        if self.auth.has_mutation() {
            let msg = "Finishing credential cleanup — try again in a moment.";
            if from_settings {
                self.settings_notice(msg, cx);
            } else {
                self.fail(msg, cx);
            }
            return;
        }
        if self.auth.restoring {
            self.auth.cancel_pending();
            self.busy = false;
        }
        if self.busy {
            return;
        }
        let targets: Vec<(String, std::io::Result<vault::VaultKey>)> = self
            .auth
            .store
            .saved_accounts()
            .iter()
            .map(|account| (account.account_id(), account.vault_key()))
            .collect();
        let has_local_artifacts = self
            .auth
            .store
            .vault()
            .has_local_file_artifacts()
            .unwrap_or(true);
        if targets.is_empty() && !has_local_artifacts && !self.auth.store.vault_supported() {
            return;
        }
        let Some(lease) = self.auth.begin_mutation() else {
            return;
        };
        let epoch = self.epoch;
        let panel = self.jellyfin_settings_generation();
        let vault = self.auth.store.vault();
        self.busy = true;
        let bg = cx.background_executor().clone();
        let task = bg.spawn(async move {
            let mut removed = Vec::new();
            let mut seen = Vec::new();
            let mut failed = false;
            for (id, key_res) in targets {
                match key_res {
                    Ok(key) => {
                        seen.push(key.clone());
                        if vault.forget_token(&key).is_ok() {
                            removed.push(id);
                        } else {
                            failed = true;
                        }
                    }
                    Err(_) => removed.push(id),
                }
            }
            match vault.list_jellyfin_keys() {
                Ok(vault_keys) => {
                    for key in vault_keys {
                        if !seen.contains(&key) && vault.forget_token(&key).is_err() {
                            failed = true;
                        }
                    }
                }
                Err(_) => failed = true,
            }
            if vault.cleanup_local_staging_files().is_err() {
                failed = true;
            }
            (removed, failed)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (removed, failed) = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |view, cx| {
                    let _lease = lease;
                    if view.epoch == epoch {
                        view.busy = false;
                    }
                    if view.quitting
                        || view.epoch != epoch
                        || (from_settings && view.jellyfin_settings_generation() != panel)
                    {
                        // Complete the requested deletion, without touching the new page.
                        let _ = view.auth.store.remove_accounts_metadata(&removed);
                        cx.notify();
                        return;
                    }
                    let save_err = view.auth.store.remove_accounts_metadata(&removed).err();
                    view.sync_jellyfin_settings(window, cx);
                    if failed {
                        let msg = format!(
                            "Couldn’t remove all saved sign-ins from {}.",
                            view.auth.store.vault_name()
                        );
                        if from_settings {
                            view.settings_notice(msg, cx);
                        } else {
                            view.fail(msg, cx);
                        }
                    } else if let Some(err) = save_err {
                        if from_settings {
                            view.settings_notice(err, cx);
                        } else {
                            view.fail(err, cx);
                        }
                    } else if from_settings {
                        view.settings_notice("Forgot all saved sign-ins.", cx);
                    } else {
                        view.error = None;
                        if let Some(first) = view
                            .auth
                            .store
                            .remembered_addresses()
                            .first()
                            .map(|entry| entry.address.clone())
                        {
                            view.form.prefill_address(&first, cx);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn forget_remembered_address(
        &mut self,
        address: String,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.waiting_for_auth_quit {
            return;
        }
        if self.auth.has_mutation() {
            let msg = "Finishing credential cleanup — try again in a moment.";
            if from_settings {
                self.settings_notice(msg, cx);
            } else {
                self.fail(msg, cx);
            }
            return;
        }
        if self.auth.restoring {
            self.auth.cancel_pending();
            self.busy = false;
        }
        if self.busy {
            return;
        }
        let linked: Vec<(String, std::io::Result<vault::VaultKey>)> = self
            .auth
            .store
            .accounts_for_address(&address)
            .into_iter()
            .map(|account| (account.account_id(), account.vault_key()))
            .collect();
        let Some(lease) = self.auth.begin_mutation() else {
            return;
        };
        let epoch = self.epoch;
        let panel = self.jellyfin_settings_generation();
        let vault = self.auth.store.vault();
        self.busy = true;
        let bg = cx.background_executor().clone();
        let task = bg.spawn(async move {
            let mut removed = Vec::new();
            let mut failed = false;
            for (id, key_res) in linked {
                match key_res {
                    Ok(key) => {
                        if vault.forget_token(&key).is_ok() {
                            removed.push(id);
                        } else {
                            failed = true;
                        }
                    }
                    Err(_) => removed.push(id),
                }
            }
            (removed, failed)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (removed, failed) = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |view, cx| {
                    let _lease = lease;
                    if view.epoch == epoch {
                        view.busy = false;
                    }
                    if view.quitting
                        || view.epoch != epoch
                        || (from_settings && view.jellyfin_settings_generation() != panel)
                    {
                        // Complete the requested deletion, without touching the new page.
                        if failed {
                            let _ = view.auth.store.remove_accounts_metadata(&removed);
                        } else {
                            let _ = view.auth.store.remove_address_metadata(&address, &removed);
                        }
                        cx.notify();
                        return;
                    }
                    if failed {
                        let _ = view.auth.store.remove_accounts_metadata(&removed);
                        view.sync_jellyfin_settings(window, cx);
                        let msg = format!(
                            "Couldn’t remove a saved sign-in for that server from {}.",
                            view.auth.store.vault_name()
                        );
                        if from_settings {
                            view.settings_notice(msg, cx);
                        } else {
                            view.fail(msg, cx);
                        }
                        return;
                    }
                    if let Err(err) = view.auth.store.remove_address_metadata(&address, &removed) {
                        if from_settings {
                            view.settings_notice(err, cx);
                        } else {
                            view.fail(err, cx);
                        }
                        return;
                    }
                    let target = jellyfin::normalize_address(&address)
                        .unwrap_or_else(|_| address.trim().to_owned());
                    for field in [&view.form.address, &view.catalog.jellyfin.address] {
                        let current = field.read(cx).text().trim().to_owned();
                        let current_norm = jellyfin::normalize_address(&current)
                            .unwrap_or_else(|_| current.clone());
                        if current_norm == target {
                            field.update(cx, |input, cx| input.set_text("", cx));
                        }
                    }
                    view.sync_jellyfin_settings(window, cx);
                    if from_settings {
                        view.settings_notice("Forgot server address.", cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn use_remembered_address(
        &mut self,
        address: String,
        from_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.auth.restoring {
            return;
        }
        if from_settings {
            self.catalog.jellyfin.pair = None;
            self.catalog
                .jellyfin
                .address
                .update(cx, |input, cx| input.set_text(address, cx));
            self.settings_notice("", cx);
            window.focus(&self.catalog.jellyfin.username.focus_handle(cx), cx);
        } else {
            self.form.pair = None;
            self.error = None;
            self.form
                .address
                .update(cx, |input, cx| input.set_text(address, cx));
            window.focus(&self.form.username.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn connect_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "enter"
            || self.shell.overlays().has_modal(cx)
            || self.busy
            || self.auth.restoring
        {
            return;
        }
        if self.form.address.focus_handle(cx).is_focused(window) {
            window.focus(&self.form.username.focus_handle(cx), cx);
        } else if self.form.username.focus_handle(cx).is_focused(window) {
            window.focus(&self.form.password.focus_handle(cx), cx);
        } else if self.form.password.focus_handle(cx).is_focused(window) {
            self.connect(false, window, cx);
        }
    }

    fn stay_signed_in_block(&self, t: &HikTheme) -> impl IntoElement + use<> {
        let supported = self.auth.store.vault_supported();
        let hint = if !supported {
            "Stay signed in requires Windows Credential Manager or macOS Keychain.".into()
        } else if cfg!(target_os = "macos")
            && self.preferences.snapshot().mac_token_storage
                == crate::preferences::MacTokenStorage::Ask
        {
            "You’ll choose macOS Keychain or a local app file on first sign-in. Passwords are never saved.".into()
        } else {
            format!(
                "Saves a session token in {}. Passwords are never saved.",
                self.auth.store.vault_name()
            )
        };
        let mut block = div().flex().flex_col().gap(px(4.));
        if let Some(checkbox) = self.form.stay_signed_in_checkbox() {
            block = block.child(checkbox);
        }
        block.child(
            div()
                .text_size(px(12.))
                .text_color(t.text_secondary)
                .child(hint),
        )
    }

    pub fn connect_screen(
        &self,
        t: &HikTheme,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let compact = self.shell.is_compact();
        let wide = window.viewport_size().width >= px(810.) && !compact;
        let heading = if self.auth.restoring {
            "Signing back in"
        } else if self.form.pair.is_some() {
            "Quick Connect"
        } else if self.library.is_empty() {
            "Sign in to Jellyfin"
        } else {
            "Add a Jellyfin server"
        };
        let mut form = div()
            .max_w_full()
            .w(px(390.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(crate::tickets::box_office_marquee(
                "BOX OFFICE",
                heading,
                Some(
                    if self.library.is_empty() {
                        "Connect your Jellyfin library to take your seat"
                    } else {
                        "Add another Jellyfin auditorium to your session"
                    }
                    .into(),
                ),
                t,
            ));
        let label = |text: &'static str, field: gpui::AnyElement| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(text),
                )
                .child(field)
        };
        if self.auth.restoring {
            let names = self
                .auth
                .store
                .saved_accounts()
                .iter()
                .map(store::SavedAccount::display_label)
                .collect::<Vec<_>>()
                .join("\n");
            form = form
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(HikSpinner::new(
                            "restoring-session",
                            "Restoring saved Jellyfin sign-in",
                        ))
                        .child("Restoring your saved Jellyfin session…"),
                )
                .when(!names.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.text_secondary)
                            .child(names),
                    )
                })
                .child(
                    HikButton::new("cancel-restore", "Sign in manually")
                        .full_width(true)
                        .on_click(cx.listener(|v, _, w, cx| v.cancel_restore(w, cx))),
                )
                .child(
                    HikButton::new("forget-restoring", "Forget saved sign-in")
                        .variant(ButtonVariant::DangerSoft)
                        .full_width(true)
                        .disabled(self.auth.has_mutation())
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.forget_all_saved_accounts(false, w, cx);
                        })),
                );
        } else if let Some(pair) = &self.form.pair {
            form = form
                .child(div().text_color(t.text_secondary).child(
                    "In your signed-in Jellyfin app, open your profile, choose Quick Connect and enter this code.",
                ))
                .child(
                    div()
                        .text_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(32.))
                        .child(pair.code.clone()),
                )
                .child(self.stay_signed_in_block(t))
                .child(
                    HikButton::new("approve", "I’ve approved the code")
                        .full_width(true)
                        .track_focus(&self.form.approve)
                        .disabled(self.busy)
                        .variant(ButtonVariant::PrimaryCta)
                        .on_click(cx.listener(|v, _, w, cx| v.connect(true, w, cx))),
                )
                .child(
                    HikButton::new("cancel-code", "Back to sign in")
                        .disabled(self.busy)
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.form.pair = None;
                            v.error = None;
                            w.focus(&v.form.address.focus_handle(cx), cx);
                            cx.notify();
                        })),
                );
        } else {
            let connected_ids: std::collections::HashSet<String> = self
                .library
                .servers()
                .into_iter()
                .map(|server| server.id)
                .collect();
            let unconnected_saved: Vec<_> = self
                .auth
                .store
                .saved_accounts()
                .iter()
                .filter(|account| !connected_ids.contains(&account.account_id()))
                .cloned()
                .collect();
            if !unconnected_saved.is_empty() {
                let mut card = HikCard::new("saved-sign-ins")
                    .title("Saved sign-ins")
                    .subtitle(format!("Stored in {}", self.auth.store.vault_name()));
                for (index, account) in unconnected_saved.into_iter().enumerate() {
                    let id_reconnect = account.account_id();
                    let id_forget = account.account_id();
                    let title = account.display_label();
                    let addr = account.address.clone();
                    card = card.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(title.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.text_secondary)
                                            .truncate()
                                            .child(addr),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        HikButton::new(
                                            format!("reconnect-saved-{index}"),
                                            "Reconnect",
                                        )
                                        .small(true)
                                        .aria_label(format!("Reconnect {title}"))
                                        .disabled(self.busy || self.auth.has_mutation())
                                        .on_click(
                                            cx.listener(move |v, _, w, cx| {
                                                v.restore_saved_accounts(
                                                    Some(id_reconnect.clone()),
                                                    false,
                                                    w,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                    .child(
                                        HikButton::new(format!("forget-saved-{index}"), "Forget")
                                            .small(true)
                                            .variant(ButtonVariant::DangerSoft)
                                            .aria_label(format!("Forget saved sign-in {title}"))
                                            .disabled(self.busy || self.auth.has_mutation())
                                            .on_click(cx.listener(move |v, _, w, cx| {
                                                v.forget_saved_account(
                                                    id_forget.clone(),
                                                    false,
                                                    w,
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    );
                }
                form = form.child(card);
            }

            let mut address_block = div().w_full().flex().flex_col().gap(px(8.)).child(label(
                "Server address",
                self.form.address.clone().into_any_element(),
            ));
            let remembered = self.auth.store.remembered_addresses();
            if !remembered.is_empty() {
                let mut rows = div().w_full().flex().flex_col().gap(px(6.)).child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.text_secondary)
                        .child("Remembered servers"),
                );
                for (index, entry) in remembered.iter().take(5).enumerate() {
                    let use_addr = entry.address.clone();
                    let forget_addr = entry.address.clone();
                    let display = short_button_label(&entry.display_label(), 36);
                    rows = rows.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div().flex_1().min_w_0().overflow_hidden().child(
                                    HikButton::new(format!("use-remembered-{index}"), display)
                                        .small(true)
                                        .full_width(true)
                                        .aria_label(format!("Use server {}", entry.address))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            v.use_remembered_address(
                                                use_addr.clone(),
                                                false,
                                                w,
                                                cx,
                                            );
                                        })),
                                ),
                            )
                            .child(
                                HikButton::new(format!("forget-remembered-{index}"), "Forget")
                                    .small(true)
                                    .variant(ButtonVariant::DangerSoft)
                                    .aria_label(format!("Forget server {}", entry.address))
                                    .disabled(self.busy || self.auth.has_mutation())
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.forget_remembered_address(
                                            forget_addr.clone(),
                                            false,
                                            w,
                                            cx,
                                        );
                                    })),
                            ),
                    );
                }
                address_block = address_block.child(rows);
            }

            form = form
                .child(address_block)
                .child(label(
                    "Username",
                    self.form.username.clone().into_any_element(),
                ))
                .child(label(
                    "Password",
                    self.form.password.clone().into_any_element(),
                ))
                .child(self.stay_signed_in_block(t))
                .child(
                    HikButton::new(
                        "sign-in",
                        if self.busy {
                            "Connecting…"
                        } else {
                            "Sign in"
                        },
                    )
                    .variant(ButtonVariant::PrimaryCta)
                    .disabled(self.busy)
                    .full_width(true)
                    .on_click(cx.listener(|v, _, w, cx| v.connect(false, w, cx))),
                )
                .child(
                    HikButton::new("quick-connect", "Use Quick Connect")
                        .full_width(true)
                        .disabled(self.busy)
                        .on_click(cx.listener(|v, _, w, cx| v.connect(true, w, cx))),
                );
        }
        form = form
            .children(self.warning(cx))
            .when(!self.library.is_empty(), |el| {
                el.child(
                    HikButton::new(
                        "cancel-server",
                        if self.details.is_open() {
                            "Back to details"
                        } else if self.browsing_discovery(cx) {
                            "Back to Discovery"
                        } else {
                            "Back to Library"
                        },
                    )
                    .disabled(self.busy)
                    .on_click(cx.listener(|v, _, w, cx| {
                        if v.details.is_open() {
                            v.form.reset(w, cx);
                            v.resume_detail(w, cx);
                        } else {
                            v.back_to_library(w, cx);
                        }
                    })),
                )
            });
        let hero = div()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .size(px(if wide { 176. } else { 78. }))
                    .child(logo::mark(if wide { 176. } else { 82. }).flex_none()),
            )
            .when(wide, |el| {
                el.child(
                    div()
                        .text_size(px(32.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(TITLE),
                )
            });
        div()
            .id("connect")
            .role(gpui::Role::Group)
            .aria_label("Connect to Jellyfin")
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(t.text_primary)
            .when(!wide, |el| el.flex_col().gap(px(14.)))
            .when(wide, |el| el.gap(px(110.)))
            .when(!compact, |el| {
                el.min_h((window.viewport_size().height - px(144.)).max(px(420.)))
                    .child(hero)
            })
            .child(form)
            .on_key_down(cx.listener(Self::connect_key))
    }
}
