//! Independent Seerr connections. A request is only posted from its confirmation dialog.
use super::*;
use crate::seerr::{Seerr, display_name, short_host};
use gpui::ScrollHandle;
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
};
use hik_gpui::settings::{SettingsCategory, SettingsControl, SettingsRow};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};
mod profiles;
mod seasons;
use profiles::ProfileControls;
use seasons::SeasonPicker;

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

pub mod settings;
pub struct Connection {
    pub(crate) id: u64,
    pub client: Seerr,
    pub label: String,
    pub username: String,
    pub nickname: String,
}
impl Connection {
    pub fn format_label(url: &str, username: &str, nickname: &str) -> String {
        let nick = nickname.trim();
        let user = username.trim();
        let host = if !nick.is_empty() { nick } else { url };
        if user.is_empty() {
            host.to_owned()
        } else {
            format!("{host}  ·  {user}")
        }
    }

    pub fn new(client: Seerr, username: String, nickname: String) -> Self {
        let label = Self::format_label(&client.name, &username, &nickname);
        Self {
            id: NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed),
            client,
            label,
            username,
            nickname,
        }
    }

    pub fn apply_nickname(&mut self, nickname: String) {
        self.nickname = nickname.trim().to_owned();
        self.label = Self::format_label(&self.client.name, &self.username, &self.nickname);
    }

    /// Name for compact status text. Pickers and Settings use `label`, which
    /// keeps the full address so similar servers can be told apart.
    pub fn short_name(&self) -> String {
        display_name(&self.nickname)
            .or_else(|| self.client.title.clone())
            .or_else(|| display_name(&short_host(&self.client.name)))
            .or_else(|| display_name(&self.username))
            .unwrap_or_else(|| "Seerr".into())
    }

    fn destination(&self) -> String {
        let name = self.short_name();
        match display_name(&self.username) {
            Some(user) if user != name => format!("{name} · {user}"),
            _ => name,
        }
    }
}
#[cfg(all(test, debug_assertions))]
impl Connection {
    pub(crate) fn sample() -> Self {
        let (url, worker) = crate::seerr::tests::mock(vec![
            (200, "", serde_json::json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                serde_json::json!({"id":5}),
            ),
            (200, "", serde_json::json!({"id":5})),
        ]);
        let client = Seerr::login(&url, "tester", "test", false).unwrap();
        worker.join().unwrap();
        Self {
            id: NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed),
            client,
            label: "Fixture".into(),
            username: "tester".into(),
            nickname: String::new(),
        }
    }
}
#[derive(Clone)]
pub struct Request {
    pub title: String,
    pub id: u64,
    pub tv: bool,
}

/// Where a title was requested during this session.
#[derive(Debug)]
pub struct RequestedSummary {
    /// One line, without a server address.
    pub label: String,
    pub tooltip: String,
    /// The active account if it has the request, otherwise the first that does.
    pub first_connection: Option<usize>,
}

/// What one Seerr account said about a title when its details loaded.
pub(crate) struct Reported {
    pub id: u64,
    pub tv: bool,
    pub reserved: bool,
    /// Seasons that can't be requested again.
    pub seasons: Vec<u32>,
}

struct ReviewDialog {
    scroll: ScrollHandle,
    refresh: FocusHandle,
    retry: FocusHandle,
    cancel: FocusHandle,
    confirm: FocusHandle,
    sending: FocusHandle,
}

pub struct Catalog {
    pub connections: Vec<Connection>,
    pub active: usize,
    pub address: Entity<HikTextInput>,
    pub user: Entity<HikTextInput>,
    pub password: Entity<PasswordField>,
    pub nickname: Entity<HikTextInput>,
    jf_rename_id: Option<String>,
    jf_rename_input: Entity<HikTextInput>,
    jf_credentials_open: bool,
    seerr_rename_idx: Option<usize>,
    seerr_rename_input: Entity<HikTextInput>,
    auth: Entity<HikSelect>,
    stay: Entity<HikSwitch>,
    restoring: bool,
    unavailable: Vec<(String, u64)>,
    vault_error: bool,
    saving: bool,
    destination: Entity<HikSelect>,
    pub jellyfin: connect::Form,
    active_server: Entity<HikSelect>,
    generation: u64,
    panel: Option<&'static str>,
    message: String,
    changed: bool,
    pending: Option<Request>,
    from_series: bool,
    dialog: std::rc::Weak<ReviewDialog>,
    dialog_instance: Option<u64>,
    seasons: Option<SeasonPicker>,
    profiles: ProfileControls,
    sent: HashMap<(usize, bool, u64), Vec<u32>>,
    /// Counts submissions, so a slower details response can't undo a newer one.
    sent_gen: u64,
}

impl Catalog {
    pub fn new(
        shell: &HikAppShell<Session>,
        window: &mut Window,
        cx: &mut Context<Session>,
    ) -> Self {
        let auth = cx.new(|cx| {
            HikSelect::new(
                "seerr-auth",
                "Sign in with",
                SelectState::new(
                    vec![
                        SelectItem::new("jellyfin", "Jellyfin account"),
                        SelectItem::new("local", "Local Seerr account"),
                    ],
                    0,
                ),
                shell.overlays(),
                cx,
            )
        });
        let destination = cx.new(|cx| {
            HikSelect::new(
                "request-server",
                "Request destination",
                SelectState::new(vec![], 0),
                shell.overlays(),
                cx,
            )
        });
        cx.subscribe_in(&destination, window, |v, _, _: &SelectChanged, w, cx| {
            if v.page == PageId::Request {
                v.error = None;
                if let Some(dialog) = v.catalog.dialog.upgrade() {
                    dialog.scroll.set_offset(Default::default());
                }
                v.refresh_seasons(w, cx);
                v.refresh_profiles(w, cx);
            }
        })
        .detach();
        let active_server = cx.new(|cx| {
            HikSelect::new(
                "seerr-active",
                "Active Seerr account",
                SelectState::new(vec![], 0),
                shell.overlays(),
                cx,
            )
        });
        cx.subscribe_in(&active_server, window, |v, _, _: &SelectChanged, _, cx| {
            v.select_account(cx);
        })
        .detach();
        Self {
            connections: vec![],
            active: 0,
            active_server,
            jellyfin: connect::Form::settings(cx),
            generation: 0,
            panel: None,
            message: String::new(),
            changed: false,
            pending: None,
            from_series: false,
            dialog: Default::default(),
            dialog_instance: None,
            seasons: None,
            profiles: ProfileControls::new(shell, cx),
            sent: HashMap::new(),
            sent_gen: 0,
            address: cx.new(|cx| {
                HikTextInput::new(
                    "seerr-address",
                    "Seerr server address",
                    "",
                    "https://seerr.example.com",
                    cx,
                )
            }),
            user: cx.new(|cx| {
                HikTextInput::new(
                    "seerr-user",
                    "Username or email",
                    "",
                    "Username or email",
                    cx,
                )
            }),
            password: cx.new(|cx| PasswordField::new("seerr-password", cx)),
            nickname: cx.new(|cx| {
                HikTextInput::new(
                    "seerr-nickname",
                    "Nickname",
                    "",
                    "Optional nickname (e.g. Home Seerr)",
                    cx,
                )
            }),
            jf_rename_id: None,
            jf_rename_input: cx.new(|cx| {
                HikTextInput::new("jf-rename-input", "Server nickname", "", "Nickname", cx)
                    .compact(true)
            }),
            jf_credentials_open: false,
            seerr_rename_idx: None,
            seerr_rename_input: cx.new(|cx| {
                HikTextInput::new(
                    "seerr-rename-input",
                    "Seerr account nickname",
                    "",
                    "Nickname",
                    cx,
                )
                .compact(true)
            }),
            auth,
            stay: cx.new(|cx| {
                let state = SwitchState::new(false);
                HikSwitch::new(
                    "seerr-stay",
                    "Stay signed in",
                    if connect::platform_vault_supported() {
                        state
                    } else {
                        state.disabled()
                    },
                    cx,
                )
            }),
            restoring: false,
            unavailable: vec![],
            vault_error: false,
            saving: false,
            destination,
        }
    }
    pub fn clear_secret(&self, cx: &mut Context<Session>) {
        self.password.update(cx, |s, cx| s.set_text("", cx));
        self.jellyfin.erase_password(cx);
    }
    pub(crate) fn is_busy(&self) -> bool {
        self.saving || self.restoring
    }
    pub(crate) fn clear_jf_rename_for(&mut self, account_id: &str) {
        if self.jf_rename_id.as_deref() == Some(account_id) {
            self.jf_rename_id = None;
        }
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn test_mark_sent(&mut self, index: usize, tv: bool, id: u64) {
        self.mark_sent(index, tv, id, vec![]);
    }
    fn mark_sent(&mut self, index: usize, tv: bool, id: u64, seasons: Vec<u32>) {
        let sent = self.sent.entry((index, tv, id)).or_default();
        sent.extend(seasons);
        sent.sort_unstable();
        self.sent_gen += 1;
    }
    pub(crate) fn sent_generation(&self) -> u64 {
        self.sent_gen
    }
    /// Forget requests that Seerr no longer holds, such as declined or deleted
    /// ones. `generation` is the value of `sent_generation` when the load began.
    pub(crate) fn reconcile_sent(&mut self, connection: u64, generation: u64, reported: &Reported) {
        if generation < self.sent_gen {
            return;
        }
        // Accounts can be removed or reordered while details load.
        let Some(index) = self.connections.iter().position(|c| c.id == connection) else {
            return;
        };
        let key = (index, reported.tv, reported.id);
        let Some(sent) = self.sent.get_mut(&key) else {
            return;
        };
        if reported.tv {
            sent.retain(|n| reported.seasons.contains(n));
        }
        if !reported.reserved || (reported.tv && sent.is_empty()) {
            self.sent.remove(&key);
        }
    }
    pub fn current(&self) -> Option<&Connection> {
        self.connections.get(self.active)
    }
    pub fn requested_everywhere(&self, r: &Request) -> bool {
        !self.connections.is_empty()
            && (0..self.connections.len()).all(|i| self.sent.contains_key(&(i, r.tv, r.id)))
    }
    pub fn requested_summary(&self, r: &Request) -> Option<RequestedSummary> {
        let sent: Vec<_> = self
            .connections
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, c, self.sent.get(&(i, r.tv, r.id))?)))
            .collect();
        let &(first, connection, numbers) = sent.first()?;
        let list = |separator: &str, item: &dyn Fn(&Connection, &[u32]) -> String| {
            sent.iter()
                .map(|(_, c, numbers)| item(c, numbers))
                .collect::<Vec<_>>()
                .join(separator)
        };
        let (label, tooltip) = if r.tv {
            let label = if sent.len() == 1 {
                format!("{} requested", seasons::label(numbers))
            } else {
                list(" · ", &|c, numbers| {
                    format!(
                        "{} requested on {}",
                        seasons::label(numbers),
                        c.short_name()
                    )
                })
            };
            let tooltip = list("; ", &|c, numbers| {
                format!(
                    "{} requested from {}",
                    seasons::label(numbers),
                    c.destination()
                )
            });
            (label, tooltip)
        } else {
            let (count, total) = (sent.len(), self.connections.len());
            let label = match (count, self.requested_everywhere(r)) {
                (1, true) => "Requested".to_owned(),
                (1, false) => format!("Requested on {}", connection.short_name()),
                (_, true) => format!("Requested on {count} servers"),
                (_, false) => format!("Requested on {count} of {total}"),
            };
            let destinations = list(", ", &|c, _| c.destination());
            (label, format!("Requested from {destinations}"))
        };
        let active = sent.iter().any(|(i, ..)| *i == self.active);
        Some(RequestedSummary {
            label,
            tooltip,
            first_connection: Some(if active { self.active } else { first }),
        })
    }
    #[cfg(test)]
    pub fn requested(&self, r: &Request) -> Option<String> {
        self.requested_summary(r).map(|summary| summary.tooltip)
    }
    pub(crate) fn connection_value(c: &Connection) -> String {
        let (address, user_id) = c.client.account_key();
        format!("{}:{user_id}:{address}", c.id)
    }

    fn destination_index(&self, cx: &App) -> Option<usize> {
        let selected = self.destination.read(cx).selected()?;
        self.connections
            .iter()
            .position(|c| Self::connection_value(c) == selected.value.as_ref())
    }
    pub fn needs_seasons(&self) -> bool {
        self.pending.as_ref().is_some_and(|r| r.tv) && self.seasons.is_none()
    }
    pub fn clear_review(&mut self) {
        self.pending = None;
        self.from_series = false;
        self.dialog = Default::default();
        self.dialog_instance = None;
        self.seasons = None;
        self.profiles.reset();
    }
}

impl Session {
    pub fn review_request(&mut self, r: Request, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.catalog.is_busy()
            || self.auth.has_mutation()
            || !(self.page == PageId::Details || (self.page == PageId::Series && r.tv))
            || self.shell.overlays().has_modal(cx)
            || self.catalog.connections.is_empty()
        {
            return;
        }
        let items = self
            .catalog
            .connections
            .iter()
            .map(|c| SelectItem::new(Catalog::connection_value(c), c.label.clone()))
            .collect();
        let mut selected = self.catalog.active;
        if !r.tv && self.catalog.sent.contains_key(&(selected, false, r.id)) {
            selected = (0..self.catalog.connections.len())
                .find(|&i| !self.catalog.sent.contains_key(&(i, false, r.id)))
                .unwrap_or(selected);
        }
        let Some(selected_conn) = self.catalog.connections.get(selected) else {
            return;
        };
        let selected = Catalog::connection_value(selected_conn);
        self.catalog.destination.update(cx, |s, cx| {
            s.set_disabled(false, w, cx);
            s.replace_items(items, w, cx)
                .expect("Unique request accounts");
            s.set_by_value(&selected, cx);
        });
        self.catalog.profiles.set_busy(false, w, cx);
        self.catalog.pending = Some(r);
        self.catalog.from_series = self.page == PageId::Series;
        if self.catalog.from_series {
            self.remember_series_request(w, cx);
        } else {
            self.remember_scene(w, cx);
        }
        let dialog = Rc::new(ReviewDialog {
            scroll: ScrollHandle::new(),
            refresh: cx.focus_handle().tab_stop(true),
            retry: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            sending: cx.focus_handle(),
        });
        self.catalog.dialog = Rc::downgrade(&dialog);
        self.shell.overlays().clone().present(
            Layer::new(
                OverlayKind::Dialog,
                self.catalog.destination.focus_handle(cx),
                w.focused(cx),
            ),
            w,
            cx,
            move |v, _, w, cx| v.request_panel(&dialog, w, cx),
        );
        if self.catalog.dialog.strong_count() == 0 {
            self.catalog.clear_review();
            return;
        }
        self.catalog.dialog_instance = self.shell.overlays().instance(cx);
        // The parent stays mounted. Invalidate stale work without resetting its scroll.
        self.epoch += 1;
        self.page = PageId::Request;
        self.error = None;
        self.refresh_seasons(w, cx);
        self.refresh_profiles(w, cx);
    }
    pub(super) fn request_origin(&self) -> PageId {
        if self.catalog.from_series && self.tv.is_open() {
            PageId::Series
        } else if self.details.is_open() {
            PageId::Details
        } else {
            PageId::Library
        }
    }

    pub(super) fn request_closed(&self) -> bool {
        self.page == PageId::Request && self.catalog.dialog.strong_count() == 0
    }

    pub(crate) fn finish_request_review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.catalog.dialog_instance.take() {
            self.shell.overlays().dismiss_instance(id, w, cx);
        }
        if self.catalog.dialog.strong_count() > 0
            && self.shell.overlays().is_open(cx.entity_id(), cx)
        {
            self.shell.overlays().dismiss(w, cx);
        }
        self.catalog.destination.update(cx, |s, cx| {
            s.set_disabled(false, w, cx);
        });
        self.catalog.profiles.set_busy(false, w, cx);
        let series = self.catalog.from_series;
        self.catalog.clear_review();
        if series && self.tv.is_open() {
            self.go(PageId::Series, cx);
            self.on_series_return(false, w, cx);
        } else {
            self.resume_detail(w, cx);
        }
    }

    pub fn send_request(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.catalog.is_busy()
            || self.auth.has_mutation()
            || self.page != PageId::Request
        {
            return;
        }
        let Some(r) = self.catalog.pending.clone() else {
            return;
        };
        let Some(i) = self.catalog.destination_index(cx) else {
            return;
        };
        let Some(c) = self.catalog.connections.get(i) else {
            return;
        };
        let target_id = c.id;
        let key = (i, r.tv, r.id);
        let selected = if r.tv {
            let Some(picker) = self.catalog.seasons.as_ref().filter(|p| p.destination == i) else {
                return;
            };
            let selected = picker.selected(cx);
            if selected.is_empty() {
                return;
            }
            picker.set_busy(true, cx);
            Some(selected)
        } else {
            if self.catalog.sent.contains_key(&key) {
                return;
            }
            None
        };
        let override_choice = if self.preferences.snapshot().prefer_english_downloads {
            self.catalog.profiles.selected_override(i, r.tv, r.id, cx)
        } else {
            None
        };
        let client = c.client.clone();
        self.catalog.destination.update(cx, |s, cx| {
            s.set_disabled(true, w, cx);
        });
        self.catalog.profiles.set_busy(true, w, cx);
        if let Some(dialog) = self.catalog.dialog.upgrade() {
            w.focus(&dialog.sending, cx);
        }
        self.run(
            w,
            cx,
            move || {
                Ok((
                    client.request_with_options(
                        r.id,
                        selected.as_deref(),
                        override_choice.as_ref(),
                    ),
                    selected,
                ))
            },
            move |v, (result, selected), w, cx| {
                v.catalog.destination.update(cx, |s, cx| {
                    s.set_disabled(false, w, cx);
                });
                v.catalog.profiles.set_busy(false, w, cx);
                if let Err(error) = result {
                    if let Some(picker) = &v.catalog.seasons {
                        picker.set_busy(false, cx);
                    }
                    if let Some(dialog) = v.catalog.dialog.upgrade() {
                        dialog.scroll.set_offset(Default::default());
                    }
                    w.focus(&v.catalog.destination.focus_handle(cx), cx);
                    v.fail(error, cx);
                    return;
                }
                if let Some(current_idx) = v
                    .catalog
                    .connections
                    .iter()
                    .position(|conn| conn.id == target_id)
                {
                    v.catalog
                        .mark_sent(current_idx, r.tv, r.id, selected.unwrap_or_default());
                }
                v.finish_request_review(w, cx);
            },
        );
    }

    fn request_panel(&self, dialog: &ReviewDialog, w: &Window, cx: &Context<Self>) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let Some(r) = self.catalog.pending.as_ref() else {
            return Panel::new(
                div().id("review-request-empty").track_focus(&dialog.cancel),
                FocusTrap::new([dialog.cancel.clone()]),
            );
        };
        let sending = self.busy && !self.catalog.needs_seasons();
        let selected = self
            .catalog
            .seasons
            .as_ref()
            .map(|p| p.selected(cx))
            .unwrap_or_default();
        let count = selected.len();
        let destination_index = self.catalog.destination_index(cx);
        let profile_summary = self
            .preferences
            .snapshot()
            .prefer_english_downloads
            .then(|| {
                destination_index.and_then(|i| {
                    self.catalog
                        .profiles
                        .confirmation_summary(i, r.tv, r.id, cx)
                })
            })
            .flatten();
        let summary = if count > 0 || profile_summary.is_some() {
            let destination = self.catalog.destination.read(cx).selected_label();
            let mut parts = Vec::new();
            if count > 0 {
                parts.push(seasons::label(&selected));
            }
            parts.push(destination.to_string());
            if let Some(profile) = profile_summary {
                parts.push(profile);
            }
            Some(parts.join("   ·   "))
        } else {
            None
        };
        let blocked = self.busy
            || self.catalog.is_busy()
            || self.auth.has_mutation()
            || (r.tv && count == 0)
            || (!r.tv
                && destination_index
                    .is_none_or(|i| self.catalog.sent.contains_key(&(i, false, r.id))));
        let mut order = vec![];
        if sending {
            order.push(dialog.sending.clone());
        } else {
            order.push(self.catalog.destination.focus_handle(cx));
            if r.tv && !self.busy {
                order.push(dialog.refresh.clone());
                if let Some(picker) = &self.catalog.seasons {
                    picker.append_focus(&mut order, cx);
                }
            }
            self.catalog
                .profiles
                .append_focus(&mut order, &dialog.retry, cx);
            order.push(dialog.cancel.clone());
            if !blocked {
                order.push(dialog.confirm.clone());
            }
        }
        let review = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .children(
                self.error
                    .as_ref()
                    .map(|msg| HikBanner::new("request-error", msg.clone()).tone(BannerTone::Warn)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(18.))
                    .child(r.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(if r.tv {
                        "Request seasons from"
                    } else {
                        "Request this movie from"
                    })
                    .child(self.catalog.destination.clone()),
            )
            .when(r.tv, |el| {
                el.child(self.season_choices(t, &dialog.refresh, cx))
            })
            .children(self.profile_choices(t, &dialog.retry, cx))
            .when_some(summary, |el, summary| {
                el.child(div().font_weight(FontWeight::MEDIUM).child(summary))
            });
        let card = div()
            .id("review-request")
            .debug_selector(|| "review-request".into())
            .role(gpui::Role::Dialog)
            .aria_label("Review request")
            .w_full()
            .max_w(px(528.))
            .flex()
            .flex_col()
            .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
            .overflow_hidden()
            .border_1()
            .border_color(t.border_strong)
            .bg(bg)
            .text_color(t.text_primary)
            .shadow(t.float_shadows())
            .when(sending, |el| {
                // A submitted POST cannot be cancelled by dismissing its dialog.
                el.track_focus(&dialog.sending)
                    .capture_key_down(|e, _, cx| {
                        let is_cancel = e.keystroke.key == "escape"
                            || (cfg!(target_os = "macos")
                                && e.keystroke.key == "."
                                && e.keystroke.modifiers == gpui::Modifiers::command());
                        if is_cancel {
                            cx.stop_propagation();
                        }
                    })
                    .on_mouse_down_out(|_, _, cx| cx.stop_propagation())
            })
            .child(
                div()
                    .flex_none()
                    .px(px(18.))
                    .py(px(12.))
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .border_b_1()
                    .border_color(t.border)
                    .child("Review request"),
            )
            .child(
                HikScrollArea::new("request-body", &dialog.scroll)
                    .max_height(px(
                        (w.viewport_size().height.as_f32() - 150.).clamp(80., 510.)
                    ))
                    .padding_trbl(px(14.), px(18.), px(14.), px(18.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .content(review),
            )
            .child(
                Page::row()
                    .flex_none()
                    .justify_end()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.border)
                    .child(
                        HikButton::new("request-cancel", "Cancel")
                            .track_focus(&dialog.cancel)
                            .disabled(sending)
                            .on_click(cx.listener(|v, _, w, cx| v.detail_back(w, cx))),
                    )
                    .child(
                        HikButton::new(
                            "request-confirm",
                            if sending {
                                "Sending…".to_string()
                            } else if count == 1 {
                                "Confirm 1 season".to_string()
                            } else if count > 1 {
                                format!("Confirm {count} seasons")
                            } else {
                                "Confirm request".to_string()
                            },
                        )
                        .variant(ButtonVariant::PrimaryCta)
                        .track_focus(&dialog.confirm)
                        .disabled(blocked)
                        .on_click(cx.listener(|v, _, w, cx| v.send_request(w, cx))),
                    ),
            );
        Panel::new(card, FocusTrap::new(order))
    }
}

#[cfg(all(test, debug_assertions))]
mod request_identity_tests {
    use super::*;

    #[gpui::test]
    fn removing_selected_seerr_account_never_resolves_shifted_connection(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let first = Connection::sample();
        let second = Connection::sample();
        let second_id = second.id;
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.catalog.connections.push(first);
                v.catalog.connections.push(second);
                v.catalog.active = 0;
                // Opening a request dialog while saving is in flight must be blocked.
                v.page = PageId::Details;
                v.catalog.saving = true;
                v.review_request(
                    Request {
                        title: "Dune".into(),
                        id: 42,
                        tv: false,
                    },
                    w,
                    cx,
                );
                assert!(v.page == PageId::Details);
                v.catalog.saving = false;

                // Open the request dialog for account 0 (first).
                v.review_request(
                    Request {
                        title: "Dune".into(),
                        id: 42,
                        tv: false,
                    },
                    w,
                    cx,
                );
                assert!(v.page == PageId::Request);
                assert_eq!(v.catalog.destination_index(cx), Some(0));

                // Removing account 0 shifts `second` into index 0, yet destination_index must
                // NOT silently resolve to `second`.
                v.catalog.connections.remove(0);
                assert_eq!(v.catalog.connections[0].id, second_id);
                assert_eq!(v.catalog.destination_index(cx), None);
            });
        });
    }
}
