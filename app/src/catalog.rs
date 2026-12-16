//! Independent Seerr connections. A request is only posted from its confirmation page.
use super::*;
use crate::seerr::Seerr;
use hik_gpui::settings::{SettingsCategory, SettingsControl, SettingsRow};
use std::collections::HashMap;
mod profiles;
mod seasons;
use profiles::ProfileControls;
use seasons::SeasonPicker;

pub mod settings;
pub struct Connection {
    pub client: Seerr,
    pub label: String,
    key: (String, String, bool),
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
            client,
            label: "Fixture".into(),
            key: (url, "tester".into(), false),
        }
    }
}
#[derive(Clone)]
pub struct Request {
    pub title: String,
    pub id: u64,
    pub tv: bool,
}

pub struct Catalog {
    pub connections: Vec<Connection>,
    pub active: usize,
    pub address: Entity<HikTextInput>,
    pub user: Entity<HikTextInput>,
    pub password: Entity<HikTextInput>,
    auth: Entity<HikSelect>,
    destination: Entity<HikSelect>,
    pub jellyfin: connect::Form,
    active_server: Entity<HikSelect>,
    generation: u64,
    panel: Option<&'static str>,
    message: String,
    changed: bool,
    pending: Option<Request>,
    from_series: bool,
    seasons: Option<SeasonPicker>,
    profiles: ProfileControls,
    sent: HashMap<(usize, bool, u64), Vec<u32>>,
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
            seasons: None,
            profiles: ProfileControls::new(shell, cx),
            sent: HashMap::new(),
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
            password: cx.new(|cx| {
                HikTextInput::new(
                    "seerr-password",
                    "Password, visible as you type",
                    "",
                    "Password",
                    cx,
                )
            }),
            auth,
            destination,
        }
    }
    pub fn clear_secret(&self, cx: &mut Context<Session>) {
        self.password.update(cx, |s, cx| s.set_text("", cx));
        self.jellyfin.erase_password(cx);
    }
    pub fn current(&self) -> Option<&Connection> {
        self.connections.get(self.active)
    }
    pub fn requested_everywhere(&self, r: &Request) -> bool {
        !self.connections.is_empty()
            && (0..self.connections.len()).all(|i| self.sent.contains_key(&(i, r.tv, r.id)))
    }
    pub fn requested(&self, r: &Request) -> Option<String> {
        let messages = self
            .connections
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let sent = self.sent.get(&(i, r.tv, r.id))?;
                Some(if r.tv {
                    format!("{} requested from {}", seasons::label(sent), c.label)
                } else {
                    format!("Requested from {}", c.label)
                })
            })
            .collect::<Vec<_>>();
        (!messages.is_empty()).then(|| messages.join("\n"))
    }
    fn destination_index(&self, cx: &App) -> Option<usize> {
        self.destination.read(cx).selected()?.value.parse().ok()
    }
    pub fn needs_seasons(&self) -> bool {
        self.pending.as_ref().is_some_and(|r| r.tv) && self.seasons.is_none()
    }
    pub fn clear_review(&mut self) {
        self.pending = None;
        self.from_series = false;
        self.seasons = None;
        self.profiles.reset();
    }
}

impl Session {
    pub fn review_request(&mut self, r: Request, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || !(self.page == PageId::Details || (self.page == PageId::Series && r.tv))
            || self.catalog.connections.is_empty()
        {
            return;
        }
        let items = self
            .catalog
            .connections
            .iter()
            .enumerate()
            .map(|(i, c)| SelectItem::new(i.to_string(), c.label.clone()))
            .collect();
        let mut selected = self.catalog.active;
        if !r.tv && self.catalog.sent.contains_key(&(selected, false, r.id)) {
            selected = (0..self.catalog.connections.len())
                .find(|&i| !self.catalog.sent.contains_key(&(i, false, r.id)))
                .unwrap_or(selected);
        }
        let selected = selected.to_string();
        self.catalog.destination.update(cx, |s, cx| {
            s.replace_items(items, w, cx)
                .expect("Unique request accounts");
            s.set_by_value(&selected, cx);
        });
        self.catalog.pending = Some(r);
        self.catalog.from_series = self.page == PageId::Series;
        if self.catalog.from_series {
            self.remember_series_request(w, cx);
        } else {
            self.remember_scene(w, cx);
        }
        self.go(PageId::Request, cx);
        w.focus(&self.catalog.destination.focus_handle(cx), cx);
        self.refresh_seasons(w, cx);
        self.refresh_profiles(w, cx);
    }
    pub(crate) fn finish_request_review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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
        if self.busy || self.page != PageId::Request {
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
                    v.fail(error, cx);
                    return;
                }
                let sent = v.catalog.sent.entry(key).or_default();
                sent.extend(selected.unwrap_or_default());
                sent.sort_unstable();
                v.finish_request_review(w, cx);
            },
        );
    }

    pub fn request_screen(&self, t: &HikTheme, cx: &Context<Self>) -> impl IntoElement + use<> {
        let r = self
            .catalog
            .pending
            .as_ref()
            .expect("A request has a title");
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
        let review = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .max_w(px(500.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(22.))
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
            .when(r.tv, |el| el.child(self.season_choices(t, cx)))
            .children(self.profile_choices(t, cx))
            .when_some(summary, |el, summary| {
                el.child(div().font_weight(FontWeight::MEDIUM).child(summary))
            })
            .children(self.warning(cx))
            .child(
                Page::row()
                    .child(
                        HikButton::new("request-cancel", "Cancel")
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
                        .disabled(
                            self.busy
                                || (r.tv && count == 0)
                                || (!r.tv
                                    && destination_index.is_none_or(|i| {
                                        self.catalog.sent.contains_key(&(i, false, r.id))
                                    })),
                        )
                        .on_click(cx.listener(|v, _, w, cx| v.send_request(w, cx))),
                    ),
            );
        Page::new(
            "review-request",
            "Review request",
            PageHeader::new("Review request"),
        )
        .content(review, t)
    }
}
