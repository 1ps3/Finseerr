//! Account management stays in the native sheet so browsing survives cancellation.
use super::*;
use crate::jellyfin::Pairing;
use crate::seerr::saved;

const SEERR: &str = "connections";
const JELLYFIN: &str = "jellyfin";
type Action = fn(&mut Session, &mut Window, &mut Context<Session>);

fn field<V: gpui::Render + Focusable>(
    id: &'static str,
    label: &'static str,
    input: &Entity<V>,
) -> SettingsRow {
    let input = input.clone();
    SettingsRow::new(id, label, move |_, _, cx| {
        let input = input.clone();
        SettingsControl::custom([input.focus_handle(cx)], move |_, _| {
            div().w(px(234.)).max_w_full().child(input.clone())
        })
    })
}

fn password_field(
    id: &'static str,
    field: &Entity<PasswordField>,
    submit: Action,
    cx: &Context<Session>,
) -> SettingsRow {
    let owner = cx.weak_entity();
    let field = field.clone();
    SettingsRow::new(id, "Password", move |_, _, cx| {
        let owner = owner.clone();
        let field = field.clone();
        let focus = field.focus_handle(cx);
        SettingsControl::custom([focus.clone(), field.read(cx).eye.clone()], move |_, _| {
            let focus = focus.clone();
            let owner = owner.clone();
            div()
                .w(px(234.))
                .max_w_full()
                .child(field.clone())
                .on_key_down(move |event: &gpui::KeyDownEvent, w, cx| {
                    if focus.is_focused(w) && event.keystroke.key == "enter" && !event.is_held {
                        cx.stop_propagation();
                        let _ = owner.update(cx, |view, cx| submit(view, w, cx));
                    }
                })
        })
    })
}

fn action(
    id: &'static str,
    label: &'static str,
    focus: &FocusHandle,
    owner: &gpui::WeakEntity<Session>,
    apply: Action,
) -> HikButton {
    let owner = owner.clone();
    HikButton::new(id, label)
        .track_focus(focus)
        .on_click(move |_, w, cx| {
            let _ = owner.update(cx, |view, cx| apply(view, w, cx));
        })
}

fn sign_in(id: &'static str, jellyfin: bool, cx: &mut Context<Session>) -> SettingsRow {
    let owner = cx.weak_entity();
    SettingsRow::new(id, "Sign in", move |_, _, cx| {
        let owner = owner.clone();
        let submit = cx.focus_handle().tab_stop(true);
        let quick = cx.focus_handle().tab_stop(true);
        let ring = [submit.clone(), quick.clone()];
        SettingsControl::custom(ring, move |_, cx| {
            let mut content = div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(8.))
                .w(px(262.))
                .max_w_full();
            let Some(view) = owner.upgrade() else {
                return content;
            };
            let v = view.read(cx);
            if !(v.can_manage_accounts() || jellyfin && v.recovery_sign_in()) {
                return content.child("Finish the current task before changing accounts.");
            }
            let mut buttons = div().flex().flex_wrap().justify_end().gap(px(8.));
            if jellyfin {
                let pairing = v.catalog.jellyfin.pair.as_ref();
                if let Some(pair) = pairing {
                    content = content.child(format!(
                        "Approve {} in Jellyfin, then choose Check approval.",
                        pair.code
                    ));
                }
                buttons = buttons
                    .child(
                        action(
                            "add-jellyfin",
                            if pairing.is_some() {
                                "Check approval"
                            } else {
                                "Connect"
                            },
                            &submit,
                            &owner,
                            Session::sign_in_jellyfin,
                        )
                        .variant(ButtonVariant::PrimaryCta)
                        .disabled(v.busy),
                    )
                    .child(
                        action(
                            "settings-quick-connect",
                            if pairing.is_some() {
                                "Cancel code"
                            } else {
                                "Quick Connect"
                            },
                            &quick,
                            &owner,
                            Session::quick_connect_settings,
                        )
                        .disabled(v.busy),
                    );
            } else {
                buttons = buttons.child(
                    action(
                        "seerr-submit",
                        "Connect Seerr",
                        &submit,
                        &owner,
                        Session::connect_seerr,
                    )
                    .variant(ButtonVariant::PrimaryCta)
                    .disabled(v.busy || v.catalog.restoring || v.catalog.saving),
                );
                if v.catalog.restoring {
                    content = content.child("Restoring Seerr…");
                } else if v.catalog.vault_error {
                    content = content
                        .child("Could not access saved sessions. Check your credential store.");
                } else if !v.catalog.unavailable.is_empty() {
                    content = content
                        .child(format!(
                            "{} saved session(s) unavailable. Check the server or sign in again.",
                            v.catalog.unavailable.len()
                        ))
                        .child(
                            action(
                                "seerr-forget-offline",
                                "Forget unavailable sessions",
                                &quick,
                                &owner,
                                Session::forget_unavailable_seerr,
                            )
                            .disabled(v.busy || v.catalog.saving),
                        );
                }
            }
            if !v.catalog.message.is_empty() {
                content = content.child(v.catalog.message.clone());
            }
            content.child(buttons)
        })
    })
}

fn display_host(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_end_matches('/')
}

fn credentials_summary(saved_count: usize, remembered_count: usize) -> String {
    let mut parts = Vec::new();
    if saved_count > 0 {
        parts.push(format!("{saved_count} saved"));
    }
    if remembered_count > 0 {
        parts.push(if remembered_count == 1 {
            "1 server".into()
        } else {
            format!("{remembered_count} servers")
        });
    }
    parts.join(" · ")
}

fn account_row(
    id: impl Into<gpui::ElementId>,
    pill_id: impl Into<gpui::SharedString>,
    title: String,
    subtitle: String,
    saved: bool,
    footer: impl IntoElement,
    t: &HikTheme,
) -> gpui::Stateful<gpui::Div> {
    let status_pill =
        HikStatusPill::new(pill_id, if saved { "Saved" } else { "Session" }).tone(if saved {
            StatusTone::Ok
        } else {
            StatusTone::Neutral
        });
    div()
        .id(id)
        .w_full()
        .rounded(px(8.))
        .bg(t.bg_well)
        .border_1()
        .border_color(t.border_subtle)
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_role(TextRole::Label, t)
                                .child(title),
                        )
                        .when(!subtitle.is_empty(), |el| {
                            el.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_role(TextRole::Caption, t)
                                    .child(subtitle),
                            )
                        }),
                )
                .child(div().flex_shrink_0().child(status_pill)),
        )
        .child(footer)
}

pub fn jellyfin_settings(
    catalog: &Catalog,
    auth: &connect::AuthState,
    cx: &mut Context<Session>,
) -> SettingsCategory {
    // Programmatic category selection mounts rows while Session is already borrowed.
    let saved_select = auth.saved_select.clone();
    let remembered_select = auth.remembered_select.clone();
    let form = &catalog.jellyfin;
    let stay_switch = form
        .stay_signed_in_switch()
        .expect("Settings Jellyfin form uses a switch");
    let stay_desc = if connect::platform_vault_supported() {
        format!(
            "Save a session token in {}. Passwords are never saved.",
            connect::platform_storage_summary()
        )
    } else {
        "Requires Windows Credential Manager or macOS Keychain.".into()
    };
    let connected_owner = cx.weak_entity();
    let credentials_owner = cx.weak_entity();
    let jf_rename_input = catalog.jf_rename_input.clone();
    SettingsCategory::new(JELLYFIN, "Jellyfin")
        .row(field("jf-url", "Server address", &form.address).initial_focus())
        .row(field("jf-name", "Username", &form.username))
        .row(password_field(
            "jf-secret",
            &form.password,
            Session::sign_in_jellyfin,
            cx,
        ))
        .row(
            field("jf-nickname", "Nickname", &form.nickname)
                .description("Optional display name for this Jellyfin server."),
        )
        .row(
            SettingsRow::new("jf-stay-signed-in", "Stay signed in", move |_, _, cx| {
                SettingsControl::focusable(stay_switch.clone(), cx)
            })
            .description(stay_desc),
        )
        .row(
            sign_in("jf-login", true, cx)
                .description("Quick Connect only needs the server address."),
        )
        .row(SettingsRow::new(
            "jf-servers",
            "Connected servers",
            move |_, _, cx| {
                const MAX_SERVER_SLOTS: usize = 32;
                let owner = connected_owner.clone();
                let rename_input = jf_rename_input.clone();
                let rename_cancel = cx.focus_handle().tab_stop(true);
                let rename_save = cx.focus_handle().tab_stop(true);
                let server_slots: Vec<(FocusHandle, FocusHandle)> = (0..MAX_SERVER_SLOTS)
                    .map(|_| {
                        (
                            cx.focus_handle().tab_stop(true),
                            cx.focus_handle().tab_stop(true),
                        )
                    })
                    .collect();
                let mut ring = Vec::with_capacity(3 + MAX_SERVER_SLOTS * 2);
                ring.push(rename_input.focus_handle(cx));
                ring.push(rename_cancel.clone());
                ring.push(rename_save.clone());
                for (rename_btn, disconnect_btn) in &server_slots {
                    ring.push(rename_btn.clone());
                    ring.push(disconnect_btn.clone());
                }
                SettingsControl::custom(ring, move |window, cx| {
                    let t = &HikUiState::window_snapshot(window, cx).theme;
                    let Some(view) = owner.upgrade() else {
                        return div();
                    };
                    let session = view.read(cx);
                    let servers = session.library.servers();
                    let locked =
                        session.busy || session.auth.restoring || !session.can_manage_accounts();
                    let editing_id = session.catalog.jf_rename_id.clone();
                    if servers.is_empty() {
                        return div()
                            .text_role(TextRole::Secondary, t)
                            .child("No servers connected");
                    }
                    let mut list = div().w(px(300.)).max_w_full().flex().flex_col().gap(px(6.));
                    for (idx, server) in servers.into_iter().enumerate() {
                        let account_id = server.id.clone();
                        let saved = session.auth.is_session_saved(&server);
                        let is_editing = editing_id.as_deref() == Some(account_id.as_str());
                        let subtitle = [
                            (server.name != server.server_name()).then_some(server.server_name()),
                            (!server.username().is_empty()).then_some(server.username()),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                        let subtitle = if subtitle.is_empty() {
                            display_host(&server.address()).to_owned()
                        } else {
                            subtitle
                        };
                        let footer = if is_editing {
                            let save_owner = owner.clone();
                            let cancel_owner = owner.clone();
                            let save_id = account_id.clone();
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(rename_input.clone())
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap(px(6.))
                                        .child(
                                            HikButton::new("jf-rename-cancel", "Cancel")
                                                .small(true)
                                                .track_focus(&rename_cancel)
                                                .on_click(move |_, _, cx| {
                                                    let _ = cancel_owner.update(cx, |v, cx| {
                                                        v.catalog.jf_rename_id = None;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .child(
                                            HikButton::new("jf-rename-save", "Save")
                                                .small(true)
                                                .variant(ButtonVariant::PrimaryCta)
                                                .track_focus(&rename_save)
                                                .on_click(move |_, w, cx| {
                                                    let _ = save_owner.update(cx, |v, cx| {
                                                        v.commit_jellyfin_nickname(&save_id, w, cx);
                                                    });
                                                }),
                                        ),
                                )
                        } else {
                            let rename_owner = owner.clone();
                            let disconnect_owner = owner.clone();
                            let rename_id = account_id.clone();
                            let current_nick = session
                                .auth
                                .store
                                .nickname_for(&account_id)
                                .unwrap_or(&server.name)
                                .to_owned();
                            let disconnect_id = account_id.clone();
                            let mut rename_btn =
                                HikButton::new(format!("jf-rename-{}", account_id), "Nickname")
                                    .small(true)
                                    .disabled(locked)
                                    .on_click(move |_, w, cx| {
                                        let _ = rename_owner.update(cx, |v, cx| {
                                            v.catalog.jf_rename_id = Some(rename_id.clone());
                                            v.catalog.jf_rename_input.update(cx, |input, cx| {
                                                input.set_text(current_nick.clone(), cx);
                                            });
                                            w.focus(
                                                &v.catalog.jf_rename_input.focus_handle(cx),
                                                cx,
                                            );
                                            cx.notify();
                                        });
                                    });
                            let mut disconnect_btn = HikButton::new(
                                format!("jf-disconnect-{}", account_id),
                                "Disconnect",
                            )
                            .small(true)
                            .variant(ButtonVariant::DangerSoft)
                            .disabled(locked)
                            .on_click(move |_, w, cx| {
                                let _ = disconnect_owner.update(cx, |v, cx| {
                                    v.disconnect_jellyfin_account(&disconnect_id, w, cx);
                                });
                            });
                            if let Some((rename_focus, disconnect_focus)) = server_slots.get(idx) {
                                rename_btn = rename_btn.track_focus(rename_focus);
                                disconnect_btn = disconnect_btn.track_focus(disconnect_focus);
                            }
                            div()
                                .w_full()
                                .flex()
                                .justify_end()
                                .gap(px(6.))
                                .child(rename_btn)
                                .child(disconnect_btn)
                        };
                        list = list.child(account_row(
                            gpui::SharedString::from(format!("jf-srv-card-{}", account_id)),
                            format!("jf-pill-{}", account_id),
                            server.name.clone(),
                            subtitle,
                            saved,
                            footer,
                            t,
                        ));
                    }
                    list
                })
            },
        ))
        .row(
            SettingsRow::new("jf-credentials", "Saved credentials", move |_, _, cx| {
                let owner = credentials_owner.clone();
                let disclosure = cx.focus_handle().tab_stop(true);
                let reconnect = cx.focus_handle().tab_stop(true);
                let forget_saved = cx.focus_handle().tab_stop(true);
                let forget_all = cx.focus_handle().tab_stop(true);
                let use_btn = cx.focus_handle().tab_stop(true);
                let forget_addr = cx.focus_handle().tab_stop(true);
                let saved_select = saved_select.clone();
                let remembered_select = remembered_select.clone();
                let ring = [
                    disclosure.clone(),
                    saved_select.focus_handle(cx),
                    reconnect.clone(),
                    forget_saved.clone(),
                    forget_all.clone(),
                    remembered_select.focus_handle(cx),
                    use_btn.clone(),
                    forget_addr.clone(),
                ];
                SettingsControl::custom(ring, move |window, cx| {
                    let t = &HikUiState::window_snapshot(window, cx).theme;
                    let Some(view) = owner.upgrade() else {
                        return div();
                    };
                    let v = view.read(cx);
                    let saved = v.auth.store.saved_accounts();
                    let remembered = v.auth.store.remembered_addresses();
                    let locked = v.busy
                        || v.auth.restoring
                        || v.auth.has_mutation()
                        || !v.can_manage_accounts();
                    if saved.is_empty() && remembered.is_empty() {
                        if !v.auth.store.vault_supported()
                            && !v
                                .auth
                                .store
                                .vault()
                                .has_local_file_artifacts()
                                .unwrap_or(false)
                        {
                            return div().text_role(TextRole::Secondary, t).child("None");
                        }
                        return div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(div().text_role(TextRole::Secondary, t).child("None"))
                            .child(
                                action(
                                    "forget-all-jellyfin-saved",
                                    "Clear stored sign-ins",
                                    &forget_all,
                                    &owner,
                                    Session::forget_all_jellyfin_settings,
                                )
                                .small(true)
                                .variant(ButtonVariant::DangerSoft)
                                .disabled(locked),
                            );
                    }
                    let open = v.catalog.jf_credentials_open;
                    let summary = credentials_summary(saved.len(), remembered.len());
                    let toggle_owner = owner.clone();

                    let mut body = div().p(px(10.)).flex().flex_col().gap(px(10.));
                    if !saved.is_empty() {
                        let selected_id = saved_select.read(cx).selected().map(|item| item.value);
                        let already_connected = selected_id.as_deref().is_some_and(|id| {
                            v.library.servers().iter().any(|server| server.id == id)
                        });
                        let buttons = div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(6.))
                            .child(
                                action(
                                    "reconnect-jellyfin-saved",
                                    "Reconnect",
                                    &reconnect,
                                    &owner,
                                    Session::reconnect_saved_jellyfin_settings,
                                )
                                .small(true)
                                .disabled(locked || selected_id.is_none() || already_connected),
                            )
                            .child(
                                action(
                                    "forget-jellyfin-saved",
                                    "Forget",
                                    &forget_saved,
                                    &owner,
                                    Session::forget_saved_jellyfin_settings,
                                )
                                .small(true)
                                .variant(ButtonVariant::DangerSoft)
                                .disabled(locked || selected_id.is_none()),
                            )
                            .child(
                                action(
                                    "forget-all-jellyfin-saved",
                                    "Forget all",
                                    &forget_all,
                                    &owner,
                                    Session::forget_all_jellyfin_settings,
                                )
                                .small(true)
                                .variant(ButtonVariant::DangerSoft)
                                .disabled(locked),
                            );
                        body = body.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, t)
                                        .child("Saved sign-ins"),
                                )
                                .child(div().w_full().child(saved_select.clone()))
                                .child(buttons),
                        );
                    } else if v.auth.store.vault_supported()
                        || v.auth
                            .store
                            .vault()
                            .has_local_file_artifacts()
                            .unwrap_or(false)
                    {
                        body = body.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, t)
                                        .child("No indexed saved sign-ins"),
                                )
                                .child(
                                    action(
                                        "forget-all-jellyfin-saved",
                                        "Clear stored sign-ins",
                                        &forget_all,
                                        &owner,
                                        Session::forget_all_jellyfin_settings,
                                    )
                                    .small(true)
                                    .variant(ButtonVariant::DangerSoft)
                                    .disabled(locked),
                                ),
                        );
                    }
                    if !remembered.is_empty()
                        && (!saved.is_empty()
                            || v.auth.store.vault_supported()
                            || v.auth
                                .store
                                .vault()
                                .has_local_file_artifacts()
                                .unwrap_or(false))
                    {
                        body = body.child(div().h(px(1.)).w_full().bg(t.border_subtle));
                    }
                    if !remembered.is_empty() {
                        let has_selection = remembered_select.read(cx).selected().is_some();
                        let buttons = div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(6.))
                            .child(
                                action(
                                    "use-jellyfin-address",
                                    "Use address",
                                    &use_btn,
                                    &owner,
                                    Session::use_remembered_jellyfin_settings,
                                )
                                .small(true)
                                .disabled(locked || !has_selection),
                            )
                            .child(
                                action(
                                    "forget-jellyfin-address",
                                    "Forget",
                                    &forget_addr,
                                    &owner,
                                    Session::forget_remembered_jellyfin_settings,
                                )
                                .small(true)
                                .variant(ButtonVariant::DangerSoft)
                                .disabled(locked || !has_selection),
                            );
                        body = body.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, t)
                                        .child("Remembered servers"),
                                )
                                .child(div().w_full().child(remembered_select.clone()))
                                .child(buttons),
                        );
                    }

                    div().w(px(300.)).max_w_full().child(
                        HikDisclosure::new("jf-saved-credentials", "Manage")
                            .meta(summary)
                            .open(open)
                            .track_focus(&disclosure)
                            .on_toggle(move |_, _, cx| {
                                let _ = toggle_owner.update(cx, |v, cx| {
                                    v.catalog.jf_credentials_open = !v.catalog.jf_credentials_open;
                                    cx.notify();
                                });
                            })
                            .content(body),
                    )
                })
            })
            .description(format!(
                "Tokens in {} and remembered addresses.",
                connect::platform_storage_summary()
            )),
        )
}

pub fn seerr_settings(catalog: &Catalog, cx: &mut Context<Session>) -> SettingsCategory {
    let owner = cx.weak_entity();
    let select = catalog.active_server.clone();
    let stay = catalog.stay.clone();
    let rename_input = catalog.seerr_rename_input.clone();
    SettingsCategory::new(SEERR, "Seerr")
        .row(field("seerr-url", "Server address", &catalog.address).initial_focus())
        .row(field("seerr-method", "Sign in with", &catalog.auth))
        .row(field("seerr-name", "Username or email", &catalog.user))
        .row(password_field(
            "seerr-secret",
            &catalog.password,
            Session::connect_seerr,
            cx,
        ))
        .row(
            field("seerr-nickname", "Nickname", &catalog.nickname)
                .description("Optional display name for this Seerr account."),
        )
        .row(
            SettingsRow::new("seerr-stay", "Stay signed in", move |_, _, cx| {
                SettingsControl::focusable(stay.clone(), cx)
            })
            .description(format!(
                "Save this session in {}. Disconnect to forget it. Passwords are never saved.",
                connect::platform_storage_summary()
            )),
        )
        .row(sign_in("seerr-login", false, cx))
        .row(
            SettingsRow::new("seerr-servers", "Active account", move |_, _, cx| {
                let owner = owner.clone();
                let select = select.clone();
                let rename_input = rename_input.clone();
                let rename_btn = cx.focus_handle().tab_stop(true);
                let rename_cancel = cx.focus_handle().tab_stop(true);
                let rename_save = cx.focus_handle().tab_stop(true);
                let disconnect = cx.focus_handle().tab_stop(true);
                SettingsControl::custom(
                    [
                        select.focus_handle(cx),
                        rename_input.focus_handle(cx),
                        rename_cancel.clone(),
                        rename_save.clone(),
                        rename_btn.clone(),
                        disconnect.clone(),
                    ],
                    move |window, cx| {
                        let t = &HikUiState::window_snapshot(window, cx).theme;
                        let Some(view) = owner.upgrade() else {
                            return div();
                        };
                        let v = view.read(cx);
                        if v.catalog.connections.is_empty() {
                            return div().text_role(TextRole::Secondary, t).child("None");
                        }
                        let mut column = div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(6.))
                            .w(px(300.))
                            .max_w_full();
                        let locked = v.busy || v.catalog.saving || !v.can_manage_accounts();
                        let active_idx = v.catalog.active;
                        if v.catalog.connections.len() > 1 {
                            column = column.child(div().w_full().child(select.clone()));
                        }
                        if let Some(conn) = v.catalog.connections.get(active_idx) {
                            let is_editing = v.catalog.seerr_rename_idx == Some(active_idx);
                            let saved = conn.client.saved;
                            let host = display_host(&conn.client.name);
                            let title = if conn.nickname.is_empty() {
                                host.to_owned()
                            } else {
                                conn.nickname.clone()
                            };
                            let subtitle = if conn.nickname.is_empty() {
                                conn.username.clone()
                            } else if conn.username.is_empty() {
                                host.to_owned()
                            } else {
                                format!("{host} · {}", conn.username)
                            };
                            let footer = if is_editing {
                                let save_owner = owner.clone();
                                let cancel_owner = owner.clone();
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(rename_input.clone())
                                    .child(
                                        div()
                                            .flex()
                                            .justify_end()
                                            .gap(px(6.))
                                            .child(
                                                HikButton::new("seerr-rename-cancel", "Cancel")
                                                    .small(true)
                                                    .track_focus(&rename_cancel)
                                                    .on_click(move |_, _, cx| {
                                                        let _ = cancel_owner.update(cx, |v, cx| {
                                                            v.catalog.seerr_rename_idx = None;
                                                            cx.notify();
                                                        });
                                                    }),
                                            )
                                            .child(
                                                HikButton::new("seerr-rename-save", "Save")
                                                    .small(true)
                                                    .variant(ButtonVariant::PrimaryCta)
                                                    .track_focus(&rename_save)
                                                    .disabled(locked)
                                                    .on_click(move |_, w, cx| {
                                                        let _ = save_owner.update(cx, |v, cx| {
                                                            v.commit_seerr_nickname(
                                                                active_idx, w, cx,
                                                            );
                                                        });
                                                    }),
                                            ),
                                    )
                            } else {
                                let rename_owner = owner.clone();
                                let current_nick = conn.nickname.clone();
                                div()
                                    .w_full()
                                    .flex()
                                    .justify_end()
                                    .gap(px(6.))
                                    .child(
                                        HikButton::new("seerr-rename-btn", "Nickname")
                                            .small(true)
                                            .track_focus(&rename_btn)
                                            .disabled(locked)
                                            .on_click(move |_, w, cx| {
                                                let _ = rename_owner.update(cx, |v, cx| {
                                                    v.catalog.seerr_rename_idx = Some(active_idx);
                                                    v.catalog.seerr_rename_input.update(
                                                        cx,
                                                        |input, cx| {
                                                            input
                                                                .set_text(current_nick.clone(), cx);
                                                        },
                                                    );
                                                    w.focus(
                                                        &v.catalog
                                                            .seerr_rename_input
                                                            .focus_handle(cx),
                                                        cx,
                                                    );
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        action(
                                            "disconnect-seerr",
                                            "Disconnect",
                                            &disconnect,
                                            &owner,
                                            Session::disconnect_seerr,
                                        )
                                        .small(true)
                                        .variant(ButtonVariant::DangerSoft)
                                        .disabled(locked),
                                    )
                            };
                            column = column.child(account_row(
                                "seerr-active-card",
                                "seerr-active-pill",
                                title,
                                subtitle,
                                saved,
                                footer,
                                t,
                            ));
                        }
                        column
                    },
                )
            })
            .description("Used for Discovery, Requests, and filmographies."),
        )
}

impl Session {
    pub(crate) fn recovery_sign_in(&self) -> bool {
        self.page == PageId::Player && self.watch.retry.sign_in_target().is_some()
    }

    fn can_manage_accounts(&self) -> bool {
        matches!(
            self.page,
            PageId::Connect
                | PageId::Library
                | PageId::Discovery
                | PageId::Requests
                | PageId::Details
                | PageId::Series
                | PageId::Tickets
        )
    }

    pub(crate) fn connection_panel_changed(
        &mut self,
        selected: Option<&'static str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = selected.filter(|p| matches!(*p, SEERR | JELLYFIN));
        if panel == self.catalog.panel && (selected.is_some() || !self.catalog.changed) {
            return;
        }
        self.catalog.panel = panel;
        self.catalog.generation += 1;
        self.catalog.clear_secret(cx);
        self.catalog.jellyfin.pair = None;
        self.catalog.jellyfin.reset_stay_signed_in(cx);
        self.catalog.jf_credentials_open = false;
        self.catalog.jf_rename_id = None;
        self.catalog.seerr_rename_idx = None;
        self.catalog.stay.update(cx, |s, cx| s.set_value(false, cx));
        self.catalog.message.clear();
        if panel == Some(SEERR) {
            self.sync_seerr_accounts(w, cx);
        }
        if panel == Some(JELLYFIN) {
            if self.recovery_sign_in()
                && let Some(target) = self.watch.retry.sign_in_target()
            {
                let form = &self.catalog.jellyfin;
                form.address
                    .update(cx, |field, cx| field.set_text(target.address(), cx));
                form.username
                    .update(cx, |field, cx| field.set_text(target.username(), cx));
            }
            self.sync_jellyfin_settings(w, cx);
        }
        // Reload only after the sheet closes. Restoring the detail view also moves
        // keyboard focus, so doing it on a category change breaks the modal trap.
        if selected.is_none() && std::mem::take(&mut self.catalog.changed) {
            self.discovery.invalidate(cx);
            match self.page {
                PageId::Library => self.load(0, w, cx),
                PageId::Details => self.reload_detail(w, cx),
                PageId::Discovery => self.return_discovery(w, cx),
                PageId::Requests => self.refresh_requests(w, cx),
                _ => {}
            }
        }
        cx.notify();
    }

    pub(crate) fn settings_notice(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.catalog.message = message.into();
        cx.notify();
    }

    pub(crate) fn jellyfin_settings_generation(&self) -> u64 {
        self.catalog.generation
    }

    pub(crate) fn sync_jellyfin_settings(&self, w: &mut Window, cx: &mut Context<Self>) {
        let locked = !self.can_manage_accounts() || self.busy || self.auth.restoring;
        let saved_items: Vec<SelectItem> = self
            .auth
            .store
            .saved_accounts()
            .iter()
            .map(|account| SelectItem::new(account.account_id(), account.display_label()))
            .collect();
        let first_saved = saved_items.first().map(|item| item.value.clone());
        let saved_empty = saved_items.is_empty();
        self.auth.saved_select.update(cx, |select, cx| {
            select
                .replace_items(saved_items, w, cx)
                .expect("Unique saved Jellyfin account IDs");
            if select.selected().is_none()
                && let Some(first) = first_saved.as_deref()
            {
                select.set_by_value(first, cx);
            }
            select.set_disabled(locked || saved_empty, w, cx);
        });
        let remembered_items: Vec<SelectItem> = self
            .auth
            .store
            .remembered_addresses()
            .iter()
            .map(|entry| SelectItem::new(entry.address.clone(), entry.display_label()))
            .collect();
        let first_address = remembered_items.first().map(|item| item.value.clone());
        let remembered_empty = remembered_items.is_empty();
        self.auth.remembered_select.update(cx, |select, cx| {
            select
                .replace_items(remembered_items, w, cx)
                .expect("Unique remembered Jellyfin addresses");
            if select.selected().is_none()
                && let Some(first) = first_address.as_deref()
            {
                select.set_by_value(first, cx);
            }
            select.set_disabled(locked || remembered_empty, w, cx);
        });
    }

    fn reconnect_saved_jellyfin_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.auth.restoring
            || !self.can_manage_accounts()
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        let Some(selected) = self.auth.saved_select.read(cx).selected() else {
            return;
        };
        self.restore_saved_accounts(Some(selected.value.to_string()), true, w, cx);
    }

    fn forget_saved_jellyfin_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.auth.restoring
            || !self.can_manage_accounts()
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        let Some(selected) = self.auth.saved_select.read(cx).selected() else {
            return;
        };
        self.forget_saved_account(selected.value.to_string(), true, w, cx);
    }

    fn forget_all_jellyfin_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.auth.restoring
            || !self.can_manage_accounts()
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        self.forget_all_saved_accounts(true, w, cx);
    }

    fn use_remembered_jellyfin_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.auth.restoring
            || !self.can_manage_accounts()
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        let Some(selected) = self.auth.remembered_select.read(cx).selected() else {
            return;
        };
        self.use_remembered_address(selected.value.to_string(), true, w, cx);
    }

    fn forget_remembered_jellyfin_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.auth.restoring
            || !self.can_manage_accounts()
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        let Some(selected) = self.auth.remembered_select.read(cx).selected() else {
            return;
        };
        self.forget_remembered_address(selected.value.to_string(), true, w, cx);
    }

    fn forget_unavailable_seerr(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.catalog.saving
            || self.auth.has_mutation()
            || self.catalog.unavailable.is_empty()
        {
            return;
        }
        let Some(lease) = self.auth.begin_mutation() else {
            return;
        };
        self.catalog.saving = true;
        let vault = self.auth.store.vault();
        let unavailable = self.catalog.unavailable.clone();
        let task = cx
            .background_executor()
            .spawn(async move { saved::forget_unavailable(vault.as_ref(), &unavailable) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                let _lease = lease;
                v.catalog.saving = false;
                if result.is_ok() {
                    v.catalog.unavailable.clear();
                }
                v.catalog.vault_error = result.is_err();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn restore_seerr(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.auth.store.vault_supported() {
            return;
        }
        self.catalog.restoring = true;
        let vault = self.auth.store.vault();
        let task = cx
            .background_executor()
            .spawn(async move { saved::restore(vault.as_ref()) });
        cx.spawn_in(w, async move |this, cx| {
            let restored = task.await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |v, cx| {
                    v.catalog.restoring = false;
                    if v.quitting {
                        return;
                    }
                    v.catalog.vault_error = restored.vault_error;
                    v.catalog.unavailable = restored.unavailable;
                    for (client, username, nickname) in restored.accounts {
                        v.catalog
                            .connections
                            .push(Connection::new(client, username, nickname));
                    }
                    if !v.catalog.connections.is_empty() {
                        v.sync_seerr_accounts(w, cx);
                        v.refresh_alerts(cx);
                        v.discovery.invalidate(cx);
                        if v.catalog.panel.is_some() {
                            v.catalog.changed = true;
                        } else if v.page == PageId::Discovery {
                            v.return_discovery(w, cx);
                        } else if v.page == PageId::Requests {
                            v.refresh_requests(w, cx);
                        } else if v.page == PageId::Details {
                            v.reload_detail(w, cx);
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(crate) fn sync_seerr_accounts(&self, w: &mut Window, cx: &mut Context<Self>) {
        let options = self
            .catalog
            .connections
            .iter()
            .enumerate()
            .map(|(i, c)| {
                SelectItem::new(
                    i.to_string(),
                    if c.client.saved {
                        format!("{} · Saved", c.label)
                    } else {
                        c.label.clone()
                    },
                )
            })
            .collect();
        self.catalog.active_server.update(cx, |select, cx| {
            select
                .replace_items(options, w, cx)
                .expect("Unique Seerr account indices");
            select.set_by_value(&self.catalog.active.to_string(), cx);
            select.set_disabled(!self.can_manage_accounts(), w, cx);
        });
    }

    pub(super) fn select_account(&mut self, cx: &mut Context<Self>) {
        if self.catalog.saving || !self.can_manage_accounts() || self.catalog.panel != Some(SEERR) {
            return;
        }
        if let Some(i) = self
            .catalog
            .active_server
            .read(cx)
            .selected()
            .and_then(|s| s.value.parse::<usize>().ok())
            && i < self.catalog.connections.len()
            && i != self.catalog.active
        {
            self.catalog.active = i;
            self.catalog.changed = true;
            self.details.forget_catalog_history(cx);
            self.requests.invalidate(cx);
            self.settings_notice("", cx);
        }
    }

    fn disconnect_seerr(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.catalog.saving
            || self.auth.has_mutation()
            || self.catalog.current().is_none()
            || !self.can_manage_accounts()
        {
            return;
        }
        let i = self.catalog.active;
        let client = self.catalog.connections[i].client.clone();
        let account = client.account_key();
        let needs_vault_cleanup = client.saved
            || self.auth.store.vault_supported()
            || self.catalog.vault_error
            || self
                .auth
                .store
                .vault()
                .has_local_file_artifacts()
                .unwrap_or(true);
        if needs_vault_cleanup {
            let Some(lease) = self.auth.begin_mutation() else {
                return;
            };
            let vault = self.auth.store.vault();
            self.catalog.saving = true;
            let task = cx
                .background_executor()
                .spawn_blocking(move || saved::update(vault.as_ref(), &client, None));
            cx.spawn_in(w, async move |this, cx| {
                let result = task.await;
                let _ = cx.update(|w, cx| {
                    this.update(cx, |v, cx| {
                        v.catalog.saving = false;
                        if v.quitting || v.waiting_for_auth_quit {
                            if result.is_ok()
                                && let Some(idx) = v
                                    .catalog
                                    .connections
                                    .iter()
                                    .position(|c| c.client.account_key() == account)
                            {
                                let removed = v.catalog.connections.remove(idx);
                                cx.background_executor()
                                    .spawn_blocking(move || {
                                        let _lease = lease;
                                        removed.client.logout();
                                    })
                                    .detach();
                            } else {
                                drop(lease);
                            }
                            return;
                        }
                        if result.is_err() {
                            drop(lease);
                            if v.catalog.panel == Some(SEERR) {
                                v.settings_notice(
                                    "Could not remove the saved Seerr session. Unlock your credential store and retry.",
                                    cx,
                                );
                            }
                        } else if let Some(idx) = v
                            .catalog
                            .connections
                            .iter()
                            .position(|c| c.client.account_key() == account)
                        {
                            v.remove_seerr_with_lease(idx, Some(lease), w, cx);
                        } else {
                            drop(lease);
                        }
                        cx.notify();
                    })
                });
            })
            .detach();
            cx.notify();
        } else {
            self.remove_seerr_with_lease(i, None, w, cx);
        }
    }

    fn refresh_after_seerr_change(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == PageId::Request {
            self.finish_request_review(w, cx);
        }
        if self.settings.read(cx).is_open() {
            return;
        }
        self.catalog.changed = false;
        self.discovery.invalidate(cx);
        match self.page {
            PageId::Details => self.reload_detail(w, cx),
            PageId::Discovery => self.return_discovery(w, cx),
            PageId::Requests => self.refresh_requests(w, cx),
            _ => {}
        }
    }

    fn remove_seerr_with_lease(
        &mut self,
        i: usize,
        lease: Option<crate::connect::MutationLease>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed = self.catalog.connections.remove(i);
        self.refresh_alerts(cx);
        self.catalog.sent = self
            .catalog
            .sent
            .drain()
            .filter(|((index, _, _), _)| *index != i)
            .map(|((index, tv, id), seasons)| ((index - usize::from(index > i), tv, id), seasons))
            .collect();
        self.catalog.active = i.saturating_sub(1);
        self.catalog.seerr_rename_idx = None;
        self.catalog.changed = true;
        self.details.forget_catalog_history(cx);
        self.requests.invalidate(cx);
        if self.page == PageId::Request {
            self.finish_request_review(w, cx);
        }
        cx.background_executor()
            .spawn_blocking(move || {
                let _lease = lease;
                removed.client.logout();
            })
            .detach();
        self.sync_seerr_accounts(w, cx);
        self.sync_discovery_selectors(w, cx);
        if self.catalog.panel == Some(SEERR) {
            self.settings_notice("", cx);
            w.focus(&self.catalog.address.focus_handle(cx), cx);
        } else {
            self.refresh_after_seerr_change(w, cx);
        }
    }

    pub(crate) fn drop_unsaved_seerr_after_quit_failure(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut removed_any = false;
        for i in (0..self.catalog.connections.len()).rev() {
            if !self.catalog.connections[i].client.saved {
                self.catalog.connections.remove(i);
                self.catalog.sent = self
                    .catalog
                    .sent
                    .drain()
                    .filter(|((index, _, _), _)| *index != i)
                    .map(|((index, tv, id), seasons)| {
                        ((index - usize::from(index > i), tv, id), seasons)
                    })
                    .collect();
                if self.catalog.active >= i {
                    self.catalog.active = self.catalog.active.saturating_sub(1);
                }
                removed_any = true;
            }
        }
        if self.catalog.active >= self.catalog.connections.len() {
            self.catalog.active = self.catalog.connections.len().saturating_sub(1);
        }
        if !removed_any {
            return false;
        }
        self.catalog.seerr_rename_idx = None;
        self.refresh_alerts(cx);
        self.catalog.changed = true;
        self.details.forget_catalog_history(cx);
        self.requests.invalidate(cx);
        self.discovery.invalidate(cx);
        if let Some(w) = window {
            if self.page == PageId::Request {
                self.finish_request_review(w, cx);
            }
            self.sync_seerr_accounts(w, cx);
            self.sync_discovery_selectors(w, cx);
        }
        true
    }

    pub fn connect_seerr(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.quitting
            || self.catalog.restoring
            || self.catalog.saving
            || !self.can_manage_accounts()
            || self.catalog.panel != Some(SEERR)
        {
            return;
        }
        if self.auth.has_mutation() || self.waiting_for_auth_quit {
            self.settings_notice(
                "Finishing account setup — try signing in again in a moment.",
                cx,
            );
            return;
        }
        let form = &self.catalog;
        let stay = form.stay.read(cx).value();
        if self.needs_mac_storage_prompt(stay) && self.mac_storage_switch_blocked() {
            self.settings_notice(
                "Finishing account setup — try signing in again in a moment.",
                cx,
            );
            return;
        }
        let address = form
            .address
            .read(cx)
            .text()
            .trim()
            .trim_end_matches('/')
            .to_owned();
        let username = form.user.read(cx).text().trim().to_owned();
        let password = form.password.read(cx).text().to_owned();
        let nickname = form.nickname.read(cx).text().trim().to_owned();
        let local = form
            .auth
            .read(cx)
            .selected()
            .is_some_and(|s| s.value == "local");
        form.clear_secret(cx);
        if address.is_empty() || username.is_empty() || password.is_empty() {
            self.settings_notice("Enter the Seerr address, account and password.", cx);
            return;
        }
        if stay {
            let normalized = crate::jellyfin::normalize_address(&address)
                .unwrap_or_else(|_| address.clone());
            if !saved::is_safe_auto_restore(&normalized) {
                self.settings_notice(
                    "Stay signed in for Seerr requires HTTPS (or localhost). Turn off Stay signed in to connect for this session only.",
                    cx,
                );
                return;
            }
        }
        let generation = form.generation;
        if stay {
            let pending = std::rc::Rc::new(std::cell::RefCell::new(Some((
                address.clone(),
                username.clone(),
                password.clone(),
                nickname.clone(),
            ))));
            let pending_for_modal = std::rc::Rc::clone(&pending);
            if self.prompt_mac_token_storage(w, cx, move |v, w, cx| {
                if let Some((address, username, password, nickname)) =
                    pending_for_modal.borrow_mut().take()
                {
                    v.start_seerr_login(
                        address, username, password, nickname, local, true, generation, w, cx,
                    );
                }
            }) {
                return;
            }
        }
        self.start_seerr_login(
            address, username, password, nickname, local, stay, generation, w, cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn start_seerr_login(
        &mut self,
        address: String,
        username: String,
        password: String,
        nickname: String,
        local: bool,
        stay: bool,
        generation: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy
            || self.quitting
            || self.waiting_for_auth_quit
            || self.catalog.restoring
            || self.catalog.saving
            || self.auth.has_mutation()
            || !self.can_manage_accounts()
            || self.catalog.generation != generation
        {
            return;
        }
        let Some(lease) = self.auth.begin_mutation() else {
            if self.catalog.panel == Some(SEERR) {
                self.settings_notice(
                    "Credential storage is busy. Wait a moment and try connecting again.",
                    cx,
                );
            }
            return;
        };
        let form_user = username.clone();
        let form_nick = nickname.clone();
        self.busy = true;
        self.settings_notice("Connecting…", cx);
        let epoch = self.epoch;
        let bg = cx.background_executor().clone();
        let login_task =
            bg.spawn_blocking(move || Seerr::login(&address, &username, &password, local));
        cx.spawn_in(w, async move |this, cx| {
            let result = login_task.await;
            let bg_for_logout = bg.clone();
            let mut result_slot = Some(result);
            let mut lease_slot = Some(lease);
            let _ = cx.update(|w, cx| {
                this.update(cx, |v, cx| {
                    let result = result_slot.take().unwrap();
                    let lease = lease_slot.take().unwrap();
                    if v.epoch == epoch {
                        v.busy = false;
                    }
                    if v.quitting
                        || v.waiting_for_auth_quit
                        || v.epoch != epoch
                        || v.catalog.generation != generation
                    {
                        if let Ok(client) = result {
                            bg_for_logout
                                .spawn_blocking(move || {
                                    let _lease = lease;
                                    client.logout();
                                })
                                .detach();
                        } else {
                            drop(lease);
                        }
                        cx.notify();
                        return;
                    }
                    let client = match result {
                        Ok(client) => client,
                        Err(message) => {
                            drop(lease);
                            return v.settings_notice(message, cx);
                        }
                    };
                    let username = form_user;
                    let nickname = form_nick;
                    let existing = v
                        .catalog
                        .connections
                        .iter()
                        .position(|c| c.client.same_account(&client));
                    let needs_update = stay
                        || v.auth.store.vault_supported()
                        || v.catalog.vault_error
                        || v.catalog.unavailable.contains(&client.account_key())
                        || existing.is_some_and(|i| v.catalog.connections[i].client.saved)
                        || v.auth
                            .store
                            .vault()
                            .has_local_file_artifacts()
                            .unwrap_or(true);
                    if !needs_update {
                        drop(lease);
                        v.accept_seerr(client, username, nickname, false, w, cx);
                        return;
                    }
                    let vault = v.auth.store.vault();
                    let mut client = client;
                    v.catalog.saving = true;
                    let bg_for_save_logout = bg_for_logout.clone();
                    let task = cx.background_executor().spawn_blocking(move || {
                        let result = saved::update_with_nickname(
                            vault.as_ref(),
                            &client,
                            stay.then_some((username.as_str(), nickname.as_str())),
                        );
                        client.saved = result.is_ok() && stay;
                        (client, username, nickname, result)
                    });
                    cx.spawn_in(w, async move |this, cx| {
                        let (client, username, nickname, result) = task.await;
                        let mut client_slot = Some(client);
                        let mut lease_slot = Some(lease);
                        let updated = cx
                            .update(|w, cx| {
                                this.update(cx, |v, cx| {
                                    let client = client_slot.take().unwrap();
                                    let lease = lease_slot.take().unwrap();
                                    v.catalog.saving = false;
                                    if v.quitting || v.waiting_for_auth_quit {
                                        if !client.saved {
                                            bg_for_save_logout
                                                .spawn_blocking(move || {
                                                    let _lease = lease;
                                                    client.logout();
                                                })
                                                .detach();
                                        } else {
                                            drop(lease);
                                        }
                                        cx.notify();
                                        return;
                                    }
                                    v.catalog.vault_error = result.is_err();
                                    let existing_idx = v
                                        .catalog
                                        .connections
                                        .iter()
                                        .position(|c| c.client.same_account(&client));
                                    if result.is_ok() {
                                        let account = client.account_key();
                                        v.catalog.unavailable.retain(|k| k != &account);
                                    } else if let Some(i) = existing_idx
                                        && v.catalog.connections[i].client.saved
                                    {
                                        if !v.catalog.connections[i].client.same_session(&client) {
                                            bg_for_save_logout
                                                .spawn_blocking(move || {
                                                    let _lease = lease;
                                                    client.logout();
                                                })
                                                .detach();
                                        } else {
                                            drop(lease);
                                        }
                                        if v.catalog.panel == Some(SEERR) {
                                            v.settings_notice(
                                                "Could not change the saved session. Your previous connection is still active.",
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                        return;
                                    }
                                    drop(lease);
                                    v.accept_seerr(
                                        client,
                                        username,
                                        nickname,
                                        result.is_err(),
                                        w,
                                        cx,
                                    );
                                })
                            })
                            .ok()
                            .and_then(|r| r.ok())
                            .is_some();
                        if !updated
                            && let (Some(client), Some(lease)) =
                                (client_slot.take(), lease_slot.take())
                            && !client.saved
                        {
                            bg_for_save_logout
                                .spawn_blocking(move || {
                                    let _lease = lease;
                                    client.logout();
                                })
                                .detach();
                        }
                    })
                    .detach();
                })
            });
            if let (Some(Ok(client)), Some(lease)) = (result_slot.take(), lease_slot.take()) {
                bg_for_logout
                    .spawn_blocking(move || {
                        let _lease = lease;
                        client.logout();
                    })
                    .detach();
            }
        })
        .detach();
    }

    fn commit_jellyfin_nickname(
        &mut self,
        account_id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.catalog.jf_rename_input.read(cx).text().to_owned();
        match self.auth.store.set_nickname(account_id, &raw) {
            Ok(clean) => {
                self.library.rename_account(account_id, &clean);
                self.library.refresh_server_selector(w, cx, false);
                self.sync_jellyfin_settings(w, cx);
                self.catalog.jf_rename_id = None;
                self.catalog.changed = true;
                self.settings_notice(
                    if clean.is_empty() {
                        "Reset server nickname."
                    } else {
                        "Updated server nickname."
                    },
                    cx,
                );
                cx.notify();
            }
            Err(err) => self.settings_notice(err, cx),
        }
    }

    fn disconnect_jellyfin_account(
        &mut self,
        account_id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy
            || self.auth.restoring
            || self.auth.has_mutation()
            || !self.can_manage_accounts()
        {
            return;
        }
        let Some((removed_pos, removed)) = self.library.remove_account(account_id, w, cx) else {
            return;
        };
        self.epoch += 1;
        if self.catalog.jf_rename_id.as_deref() == Some(account_id) {
            self.catalog.jf_rename_id = None;
        }
        let active_detail_removed = self.details.on_jellyfin_account_removed(removed_pos, cx);
        self.history
            .on_jellyfin_account_removed(removed_pos, &removed.id);
        let active_series_removed = self.tv.active_account() == Some(removed.id.as_str());
        if active_series_removed {
            self.tv.clear(cx);
        }
        let active_playback_removed = self.watch.is_playing_account(&removed.id);
        if active_playback_removed || self.library.servers().is_empty() {
            self.stop_playback(w, cx);
        } else {
            self.watch.retry.on_jellyfin_account_removed(&removed.id);
        }
        if !self.auth.is_session_saved(&removed) {
            cx.background_executor()
                .spawn(async move { removed.logout() })
                .detach();
        }
        self.library.refresh_server_selector(w, cx, true);
        self.sync_jellyfin_settings(w, cx);
        self.sync_discovery_selectors(w, cx);
        self.discovery.invalidate_connections(cx);
        self.catalog.changed = true;
        if self.library.servers().is_empty() {
            self.details.clear(cx);
            self.tv.clear(cx);
            self.settings.update(cx, |sheet, cx| sheet.close(w, cx));
            self.go(PageId::Connect, cx);
        } else {
            if self.page == PageId::Player && active_playback_removed {
                self.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("library", cx));
                self.go(PageId::Library, cx);
            } else if (self.page == PageId::Details && active_detail_removed)
                || (self.page == PageId::Series && active_series_removed)
            {
                self.go(PageId::Library, cx);
            }
            self.settings_notice("Disconnected Jellyfin server.", cx);
        }
        cx.notify();
    }

    fn commit_seerr_nickname(&mut self, idx: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.catalog.saving || self.auth.has_mutation() {
            return;
        }
        let raw = self.catalog.seerr_rename_input.read(cx).text().to_owned();
        let clean: String = raw
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        let Some(conn) = self.catalog.connections.get_mut(idx) else {
            self.catalog.seerr_rename_idx = None;
            return;
        };
        conn.apply_nickname(clean.clone());
        let saved_client = conn.client.saved.then(|| conn.client.clone());
        self.catalog.seerr_rename_idx = None;
        self.catalog.changed = true;
        self.sync_seerr_accounts(w, cx);
        if let Some(client) = saved_client {
            let Some(lease) = self.auth.begin_mutation() else {
                self.settings_notice(
                    "Updated nickname for now; credential storage is busy.",
                    cx,
                );
                cx.notify();
                return;
            };
            let vault = self.auth.store.vault();
            let nick_copy = clean.clone();
            self.catalog.saving = true;
            let task = cx
                .background_executor()
                .spawn(async move { saved::set_nickname(vault.as_ref(), &client, &nick_copy) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |v, cx| {
                    let _lease = lease;
                    v.catalog.saving = false;
                    if v.quitting {
                        return;
                    }
                    if result.is_err() {
                        v.catalog.vault_error = true;
                        if v.catalog.panel == Some(SEERR) {
                            v.settings_notice(
                                "Updated nickname for now, but couldn’t save it to your credential store.",
                                cx,
                            );
                        }
                    } else if v.catalog.panel == Some(SEERR) {
                        v.settings_notice(
                            if clean.is_empty() {
                                "Reset Seerr nickname."
                            } else {
                                "Updated Seerr nickname."
                            },
                            cx,
                        );
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        self.settings_notice(
            if clean.is_empty() {
                "Reset Seerr nickname."
            } else {
                "Updated Seerr nickname."
            },
            cx,
        );
        cx.notify();
    }

    fn accept_seerr(
        &mut self,
        client: Seerr,
        username: String,
        nickname: String,
        failed: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idx = self
            .catalog
            .connections
            .iter()
            .position(|c| c.client.same_account(&client))
            .unwrap_or(self.catalog.connections.len());
        let final_nick = if nickname.trim().is_empty() {
            self.catalog
                .connections
                .get(idx)
                .map(|c| c.nickname.clone())
                .unwrap_or_default()
        } else {
            nickname
        };
        let entry = Connection::new(client, username, final_nick);
        self.details.forget_catalog_history(cx);
        self.requests.invalidate(cx);
        if self.page == PageId::Request {
            self.finish_request_review(w, cx);
        }
        if idx == self.catalog.connections.len() {
            self.catalog.connections.push(entry);
        } else {
            let old = std::mem::replace(&mut self.catalog.connections[idx], entry);
            if !old
                .client
                .same_session(&self.catalog.connections[idx].client)
            {
                cx.background_executor()
                    .spawn(async move { old.client.logout() })
                    .detach();
            }
        }
        self.catalog.active = idx;
        self.refresh_alerts(cx);
        self.catalog.changed = true;
        self.sync_seerr_accounts(w, cx);
        for field in [
            &self.catalog.address,
            &self.catalog.user,
            &self.catalog.nickname,
        ] {
            field.update(cx, |s, cx| s.set_text("", cx));
        }

        self.catalog.stay.update(cx, |s, cx| s.set_value(false, cx));
        if self.catalog.panel != Some(SEERR) {
            self.refresh_after_seerr_change(w, cx);
            cx.notify();
            return;
        }
        if failed {
            self.settings_notice("Connected for now. Could not update saved Seerr sessions. Check your credential store.",cx);
            return;
        }
        self.settings_notice("Connected to Seerr.", cx);
        if matches!(
            self.page,
            PageId::Details | PageId::Discovery | PageId::Requests
        ) {
            self.settings.update(cx, |sheet, cx| sheet.close(w, cx));
            if self.page == PageId::Requests {
                self.refresh_requests(w, cx);
            }
        } else {
            w.focus(&self.catalog.address.focus_handle(cx), cx);
        }
    }

    fn quick_connect_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.auth.restoring
            || self.auth.has_mutation()
            || !(self.can_manage_accounts() || self.recovery_sign_in())
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        self.catalog.jellyfin.erase_password(cx);
        if self.catalog.jellyfin.pair.take().is_some() {
            self.settings_notice("", cx);
            return;
        }
        let address = self
            .catalog
            .jellyfin
            .address
            .read(cx)
            .text()
            .trim()
            .to_owned();
        if address.is_empty() {
            return self.settings_notice("Enter your Jellyfin server address.", cx);
        }
        let generation = self.catalog.generation;
        self.settings_notice("Getting code…", cx);
        self.run(
            w,
            cx,
            move || Ok(Pairing::begin(&address)),
            move |v, result, _, cx| {
                if v.catalog.generation != generation {
                    return;
                }
                match result {
                    Ok(pair) => {
                        v.catalog.jellyfin.pair = Some(pair);
                        v.settings_notice("", cx);
                    }
                    Err(message) => v.settings_notice(message, cx),
                }
            },
        );
    }

    fn sign_in_jellyfin(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.quitting
            || self.auth.restoring
            || !(self.can_manage_accounts() || self.recovery_sign_in())
            || self.catalog.panel != Some(JELLYFIN)
        {
            return;
        }
        let form = &self.catalog.jellyfin;
        let stay_signed_in = form.stay_signed_in(cx);
        if self.auth.has_mutation()
            || self.waiting_for_auth_quit
            || (self.needs_mac_storage_prompt(stay_signed_in) && self.mac_storage_switch_blocked())
        {
            return self.settings_notice(
                "Finishing account setup — try signing in again in a moment.",
                cx,
            );
        }
        let address = form.address.read(cx).text().trim().to_owned();
        let username = form.username.read(cx).text().trim().to_owned();
        let password = form.password.read(cx).text().to_owned();
        form.erase_password(cx);
        let pair = form.pair.clone();
        if pair.is_none() && (address.is_empty() || username.is_empty()) {
            return self.settings_notice("Enter your Jellyfin server address and username.", cx);
        }
        self.settings_notice("Connecting…", cx);
        self.run_jellyfin_connect(stay_signed_in, true, w, cx, move || match pair {
            Some(pair) => pair.complete(),
            None => Server::login(&address, &username, &password).map(Some),
        });
    }
}

#[cfg(test)]
#[gpui::test]
fn seerr_settings_remember_restore_and_disconnect(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    let (url, server) = crate::seerr::tests::mock(vec![
        (200, "", json!({"initialized":true})),
        (
            200,
            "Set-Cookie: connect.sid=s%3Asample\r\n",
            json!({"id":1}),
        ),
        (200, "", json!({"id":1})),
        (200, "", json!({"initialized":true})),
        (200, "", json!({"id":1})),
        (200, "", json!({})),
    ]);
    let (view, cx) = crate::tests::setup(cx);
    cx.run_until_parked();
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.connection_panel_changed(Some(SEERR), w, cx);
            assert!(!v.catalog.stay.read(cx).value());
            v.catalog.stay.update(cx, |s, cx| s.set_value(true, cx));
            v.catalog.address.update(cx, |s, cx| s.set_text(url, cx));
            v.catalog.user.update(cx, |s, cx| s.set_text("demo", cx));
            v.catalog
                .password
                .update(cx, |s, cx| s.set_text("disposable", cx));
            v.connect_seerr(w, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.catalog.current().unwrap().client.saved);
            assert!(v.catalog.password.read(cx).text().is_empty());
            v.catalog.connections.clear();
            v.restore_seerr(w, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert_eq!(v.catalog.connections.len(), 1);
            assert!(v.catalog.current().unwrap().client.saved);
            v.disconnect_seerr(w, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.catalog.connections.is_empty());
            assert!(
                v.auth
                    .store
                    .vault()
                    .load_token(&connect::vault::VaultKey::Seerr)
                    .unwrap()
                    .is_none()
            );
        })
    });
    assert!(server.join().unwrap()[5].0.contains("auth/logout"));
}

#[test]
fn settings_helpers_format_host_and_credentials_summary() {
    assert_eq!(
        display_host("https://seer.example.com:4433/"),
        "seer.example.com:4433"
    );
    assert_eq!(display_host("http://10.0.0.5:8096"), "10.0.0.5:8096");
    assert_eq!(credentials_summary(0, 0), "");
    assert_eq!(credentials_summary(1, 0), "1 saved");
    assert_eq!(credentials_summary(0, 1), "1 server");
    assert_eq!(credentials_summary(2, 1), "2 saved · 1 server");
    assert_eq!(credentials_summary(1, 3), "1 saved · 3 servers");
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn sign_in_jellyfin_blocked_by_active_mutation_preserves_password_and_reports_notice(
    cx: &mut gpui::TestAppContext,
) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.catalog.panel = Some(JELLYFIN);
            v.catalog
                .jellyfin
                .address
                .update(cx, |s, cx| s.set_text("https://jf.example", cx));
            v.catalog
                .jellyfin
                .username
                .update(cx, |s, cx| s.set_text("alex", cx));
            v.catalog
                .jellyfin
                .password
                .update(cx, |s, cx| s.set_text("keep-me", cx));
            let _lease = v.auth.begin_mutation().expect("acquire mutation lease");

            v.sign_in_jellyfin(w, cx);

            assert_eq!(v.catalog.jellyfin.password.read(cx).text(), "keep-me");
            assert!(v.catalog.message.contains("Finishing account setup"));
            assert!(!v.busy);
        });
    });
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn unsaved_seerr_disconnect_clears_inactive_local_copy_and_preserves_other_accounts(
    cx: &mut gpui::TestAppContext,
) {
    use crate::connect::vault::{Vault, VaultKey};
    struct DualSeerrDisconnectVault {
        local: crate::connect::vault::local_file_vault::LocalFileVault,
        keychain: crate::connect::vault::MemoryVault,
    }
    impl Vault for DualSeerrDisconnectVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn forget_seerr_accounts(&self, targets: &[(String, u64)]) -> std::io::Result<()> {
            let mut first_err = saved::remove_accounts_from_store(&self.keychain, targets).err();
            if let Err(err) = saved::remove_accounts_from_store(&self.local, targets)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if let Err(err) = self.local.cleanup_staging_files()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
        fn has_local_file_artifacts(&self) -> std::io::Result<bool> {
            self.local.has_artifacts()
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
    }

    let tmp = std::env::temp_dir().join(format!(
        "finseerr-seerr-disc-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::create_dir_all(&tmp);
    let dual = std::sync::Arc::new(DualSeerrDisconnectVault {
        local: crate::connect::vault::local_file_vault::LocalFileVault::new(Some(tmp.clone())),
        keychain: crate::connect::vault::MemoryVault::new(),
    });
    let (url_a, server_a) = crate::seerr::tests::mock(vec![
        (200, "", serde_json::json!({"initialized":true})),
        (200, "Set-Cookie: connect.sid=s%3Aa-sess\r\n", serde_json::json!({"id":1})),
        (200, "", serde_json::json!({"id":1})),
        (200, "", serde_json::json!({"status":"ok"})),
    ]);
    let client_a = crate::seerr::Seerr::login(&url_a, "alice", "pw", true).unwrap();
    assert!(!client_a.saved);
    let local_raw = serde_json::to_string(&serde_json::json!([
        {"address":url_a,"user_id":1,"username":"alice","sid":"s%3Aa-local","nickname":"A"},
        {"address":"https://seerr-b.example","user_id":2,"username":"bob","sid":"s%3Ab-local","nickname":"B"}
    ]))
    .unwrap();
    dual.local
        .save_token(&VaultKey::Seerr, "Seerr", &local_raw)
        .unwrap();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = crate::connect::store::AuthStore::open_at(Some(tmp.clone()), dual.clone());
            v.catalog.connections.push(Connection::new(client_a, "alice".into(), "A".into()));
            v.catalog.active = 0;
            v.disconnect_seerr(w, cx);
        });
    });
    vcx.run_until_parked();
    let remaining = dual.local.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(!remaining.contains("s%3Aa-local"));
    assert!(remaining.contains("s%3Ab-local"));
    let _ = server_a.join();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn settings_jellyfin_exposes_cleanup_action_with_empty_metadata(cx: &mut gpui::TestAppContext) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.simulate_resize(crate::WindowSpec::DESKTOP_SIZE);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.auth.store.saved_accounts().is_empty());
            assert!(v.auth.store.remembered_addresses().is_empty());
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
            v.settings.update(cx, |sheet, cx| {
                let _ = sheet.select(JELLYFIN, w, cx);
            });
        });
    });
    vcx.update(|w, app| w.draw(app).clear(app));
    assert!(vcx.debug_bounds("forget-all-jellyfin-saved").is_some());
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn post_migration_unsaved_seerr_login_and_disconnect_do_not_resurrect_account(
    cx: &mut gpui::TestAppContext,
) {
    use crate::connect::vault::{Vault, VaultKey};

    let tmp = std::env::temp_dir().join(format!(
        "finseerr-seerr-postmig-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::create_dir_all(&tmp);
    let local = crate::connect::vault::local_file_vault::LocalFileVault::new(Some(tmp.clone()));
    let keychain = std::sync::Arc::new(crate::connect::vault::MemoryVault::new());

    let (url_a, server_a) = crate::seerr::tests::mock(vec![
        (200, "", serde_json::json!({"initialized":true})),
        (200, "Set-Cookie: connect.sid=s%3Aa-temp\r\n", serde_json::json!({"id":1})),
        (200, "", serde_json::json!({"id":1})),
        (200, "", serde_json::json!({"status":"ok"})),
    ]);
    let (url_b, server_b) = crate::seerr::tests::mock(vec![
        (200, "", serde_json::json!({"initialized":true})),
        (200, "", serde_json::json!({"id":2,"permissions":17})),
    ]);

    // 1. Start in Ask mode with Seerr accounts [A, B] saved only in the local file.
    let local_raw = serde_json::to_string(&serde_json::json!([
        {"address":url_a,"user_id":1,"username":"alice","sid":"s%3Aa-old","nickname":"A"},
        {"address":url_b,"user_id":2,"username":"bob","sid":"s%3Ab-saved","nickname":"B"}
    ]))
    .unwrap();
    local
        .save_token(&VaultKey::Seerr, "Seerr", &local_raw)
        .unwrap();

    // 2. Migrate Ask -> Keychain (copies [A, B] into Keychain and empties local file).
    let mig = crate::connect::vault::prepare_stale_local_to_keychain(
        &local,
        keychain.as_ref(),
        &[VaultKey::Seerr],
    )
    .unwrap();
    crate::connect::vault::cleanup_migrated_source(&local, &mig.copied).unwrap();
    assert!(local.is_empty().unwrap());
    assert!(keychain.load_token(&VaultKey::Seerr).unwrap().is_some());

    // 3. Sign into A with Stay signed in disabled (`stay = false`), then Disconnect A.
    //    Notice `connections`, `unavailable`, `vault_error`, and local artifacts are all empty/false!
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store =
                crate::connect::store::AuthStore::open_at(Some(tmp.clone()), keychain.clone());
            v.catalog.panel = Some(SEERR);
            v.catalog
                .address
                .update(cx, |s, cx| s.set_text(&url_a, cx));
            v.catalog.user.update(cx, |s, cx| s.set_text("alice", cx));
            v.catalog
                .password
                .update(cx, |s, cx| s.set_text("pw", cx));
            v.catalog.stay.update(cx, |s, cx| s.set_value(false, cx));
            v.connect_seerr(w, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert_eq!(v.catalog.connections.len(), 1);
            assert!(!v.catalog.connections[0].client.saved);
            v.disconnect_seerr(w, cx);
        });
    });
    vcx.run_until_parked();

    // 4. Restart restore reads Keychain: B restores cleanly and forgotten A NEVER returns.
    let restored = saved::restore(keychain.as_ref());
    assert_eq!(restored.accounts.len(), 1);
    assert_eq!(restored.accounts[0].0.account_key().1, 2);
    assert!(restored.unavailable.is_empty());
    let _ = server_a.join();
    let _ = server_b.join();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn orderly_quit_waits_for_delayed_seerr_login_logout(cx: &mut gpui::TestAppContext) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (auth_hit_tx, auth_hit_rx) = std::sync::mpsc::channel::<()>();
    let (allow_auth_tx, allow_auth_rx) = std::sync::mpsc::channel::<()>();
    let (logout_hit_tx, logout_hit_rx) = std::sync::mpsc::channel::<()>();
    let (allow_logout_tx, allow_logout_rx) = std::sync::mpsc::channel::<()>();
    let logout_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let logout_done_bg = logout_done.clone();

    let worker = std::thread::spawn(move || {
        let respond = |listener: &std::net::TcpListener,
                       extra_headers: &str,
                       body: &str,
                       hit_tx: Option<std::sync::mpsc::Sender<()>>,
                       wait_rx: Option<std::sync::mpsc::Receiver<()>>| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            if let Some(tx) = hit_tx {
                let _ = tx.send(());
            }
            if let Some(rx) = wait_rx {
                let _ = rx.recv();
            }
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
        };
        respond(
            &listener,
            "",
            r#"{"initialized":true}"#,
            Some(auth_hit_tx),
            Some(allow_auth_rx),
        );
        respond(
            &listener,
            "Set-Cookie: connect.sid=s%3Aquit-test\r\n",
            r#"{"id":9}"#,
            None,
            None,
        );
        respond(&listener, "", r#"{"id":9}"#, None, None);
        respond(
            &listener,
            "",
            r#"{"status":"ok"}"#,
            Some(logout_hit_tx),
            Some(allow_logout_rx),
        );
        logout_done_bg.store(true, std::sync::atomic::Ordering::Release);
    });

    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    let pump_until = |vcx: &mut gpui::VisualTestContext,
                      cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if cond(vcx) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for async condition"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.catalog.panel = Some(SEERR);
            v.catalog.address.update(cx, |s, cx| s.set_text(&url, cx));
            v.catalog.user.update(cx, |s, cx| s.set_text("alice", cx));
            v.catalog.password.update(cx, |s, cx| s.set_text("pw", cx));
            v.catalog.stay.update(cx, |s, cx| s.set_value(false, cx));
            v.connect_seerr(w, cx);
        });
    });
    pump_until(vcx, &mut |_| auth_hit_rx.try_recv().is_ok());
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            assert!(!v.prepare_quit(cx));
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
        });
    });
    allow_auth_tx.send(()).unwrap();
    pump_until(vcx, &mut |_| logout_hit_rx.try_recv().is_ok());
    std::thread::sleep(std::time::Duration::from_millis(30));
    vcx.run_until_parked();
    assert!(!logout_done.load(std::sync::atomic::Ordering::Acquire));
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
        });
    });
    allow_logout_tx.send(()).unwrap();
    worker.join().unwrap();
    assert!(logout_done.load(std::sync::atomic::Ordering::Acquire));
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| !v.waiting_for_auth_quit && v.ready_to_quit)
    });
    vcx.background_executor.forbid_blocking_threads();
}
