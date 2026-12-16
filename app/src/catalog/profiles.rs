//! Per-destination English Radarr/Sonarr profile selection for a pending Seerr request.
//!
//! Seerr has no direct download-language field on `POST /api/v1/request`. When the
//! preference is enabled and the selected Seerr account is authorised to override
//! request profiles, this module inspects the default standard (non-4K) Radarr or
//! Sonarr server read-only and lets the user explicitly confirm an existing English
//! profile, or explains clearly when server settings control the language.
use super::*;
use crate::seerr::profiles::{ProfileLookup, RequestOverride, ServerProfiles};

#[cfg(all(test, debug_assertions))]
mod tests;

const DEFAULT_OPTION: &str = "default";

fn suggested_profile(server: &ServerProfiles) -> (String, String) {
    use crate::seerr::profiles::is_english_profile_name;
    let already_english = [
        &server.default_profile_name,
        &server.default_language_profile_name,
    ]
    .into_iter()
    .any(|name| name.as_deref().is_some_and(is_english_profile_name));
    match (
        already_english,
        server.english_quality_profiles.as_slice(),
        server.english_language_profiles.as_slice(),
    ) {
        (false, _, [lang]) => (DEFAULT_OPTION.into(), format!("language:{}", lang.id)),
        (false, [quality], []) => (format!("profile:{}", quality.id), DEFAULT_OPTION.into()),
        _ => (DEFAULT_OPTION.into(), DEFAULT_OPTION.into()),
    }
}

fn service_name(tv: bool) -> &'static str {
    if tv { "Sonarr" } else { "Radarr" }
}

fn parse_prefixed_id(value: &str, prefix: &str) -> Option<u64> {
    value
        .strip_prefix(prefix)?
        .parse::<u64>()
        .ok()
        .filter(|&id| id > 0)
}

enum ProfileState {
    Idle,
    Loading {
        destination: usize,
        tv: bool,
        id: u64,
    },
    Unauthorized {
        destination: usize,
        tv: bool,
        id: u64,
    },
    NoStandardServer {
        destination: usize,
        tv: bool,
        id: u64,
    },
    AmbiguousServer {
        destination: usize,
        tv: bool,
        id: u64,
    },
    NoEnglishProfile {
        destination: usize,
        tv: bool,
        id: u64,
        server_name: String,
        default_profile_name: Option<String>,
    },
    AlreadyEnglishDefault {
        destination: usize,
        tv: bool,
        id: u64,
        server_name: String,
        profile_name: String,
        language_profile: bool,
    },
    Unavailable {
        destination: usize,
        tv: bool,
        id: u64,
    },
    Ready {
        destination: usize,
        tv: bool,
        id: u64,
        server: ServerProfiles,
    },
}

impl ProfileState {
    fn matches(&self, destination: usize, tv: bool, id: u64) -> bool {
        match self {
            Self::Idle => false,
            Self::Loading {
                destination: d,
                tv: t,
                id: m,
            }
            | Self::Unauthorized {
                destination: d,
                tv: t,
                id: m,
            }
            | Self::NoStandardServer {
                destination: d,
                tv: t,
                id: m,
            }
            | Self::AmbiguousServer {
                destination: d,
                tv: t,
                id: m,
            }
            | Self::NoEnglishProfile {
                destination: d,
                tv: t,
                id: m,
                ..
            }
            | Self::AlreadyEnglishDefault {
                destination: d,
                tv: t,
                id: m,
                ..
            }
            | Self::Unavailable {
                destination: d,
                tv: t,
                id: m,
            }
            | Self::Ready {
                destination: d,
                tv: t,
                id: m,
                ..
            } => (*d, *t, *m) == (destination, tv, id),
        }
    }
}

pub(super) struct ProfileControls {
    quality: Entity<HikSelect>,
    language: Entity<HikSelect>,
    epoch: u64,
    state: ProfileState,
}

impl ProfileControls {
    pub fn new(shell: &HikAppShell<Session>, cx: &mut Context<Session>) -> Self {
        let quality = cx.new(|cx| {
            HikSelect::new(
                "request-profile",
                "Quality profile",
                SelectState::new(vec![], 0),
                shell.overlays(),
                cx,
            )
        });
        cx.subscribe(&quality, |_, _, _: &SelectChanged, cx| {
            cx.notify();
        })
        .detach();
        let language = cx.new(|cx| {
            HikSelect::new(
                "request-language-profile",
                "Language profile",
                SelectState::new(vec![], 0),
                shell.overlays(),
                cx,
            )
        });
        cx.subscribe(&language, |_, _, _: &SelectChanged, cx| {
            cx.notify();
        })
        .detach();
        Self {
            quality,
            language,
            epoch: 0,
            state: ProfileState::Idle,
        }
    }

    pub(super) fn append_focus(&self, order: &mut Vec<FocusHandle>, retry: &FocusHandle, cx: &App) {
        match &self.state {
            ProfileState::Ready { server, tv, .. } => {
                if !server.english_quality_profiles.is_empty() {
                    order.push(self.quality.focus_handle(cx));
                }
                if *tv && !server.english_language_profiles.is_empty() {
                    order.push(self.language.focus_handle(cx));
                }
            }
            ProfileState::Unavailable { .. } => order.push(retry.clone()),
            _ => {}
        }
    }

    pub fn reset(&mut self) {
        self.epoch += 1;
        self.state = ProfileState::Idle;
    }

    pub fn set_busy(&self, busy: bool, w: &mut Window, cx: &mut Context<Session>) {
        self.quality.update(cx, |s, cx| {
            s.set_disabled(busy, w, cx);
        });
        self.language.update(cx, |s, cx| {
            s.set_disabled(busy, w, cx);
        });
    }

    fn clear_pickers(&self, w: &mut Window, cx: &mut Context<Session>) {
        self.quality.update(cx, |s, cx| {
            let _ = s.replace_items(vec![], w, cx);
            s.set_disabled(false, w, cx);
        });
        self.language.update(cx, |s, cx| {
            let _ = s.replace_items(vec![], w, cx);
            s.set_disabled(false, w, cx);
        });
    }

    pub fn selected_override(
        &self,
        destination: usize,
        tv: bool,
        id: u64,
        cx: &App,
    ) -> Option<RequestOverride> {
        let ProfileState::Ready {
            destination: d,
            tv: t,
            id: m,
            server,
        } = &self.state
        else {
            return None;
        };
        if (*d, *t, *m) != (destination, tv, id) {
            return None;
        }
        let profile_id = (!server.english_quality_profiles.is_empty())
            .then(|| self.quality.read(cx).selected())
            .flatten()
            .and_then(|item| parse_prefixed_id(&item.value, "profile:"))
            .filter(|pid| server.english_quality_profiles.iter().any(|p| p.id == *pid));
        let language_profile_id = (tv && !server.english_language_profiles.is_empty())
            .then(|| self.language.read(cx).selected())
            .flatten()
            .and_then(|item| parse_prefixed_id(&item.value, "language:"))
            .filter(|lid| {
                server
                    .english_language_profiles
                    .iter()
                    .any(|p| p.id == *lid)
            });
        let choice = RequestOverride {
            server_id: server.server_id,
            profile_id,
            language_profile_id,
        };
        (!choice.is_empty()).then_some(choice)
    }

    pub fn confirmation_summary(
        &self,
        destination: usize,
        tv: bool,
        id: u64,
        cx: &App,
    ) -> Option<String> {
        let choice = self.selected_override(destination, tv, id, cx)?;
        let ProfileState::Ready { server, .. } = &self.state else {
            return None;
        };
        let mut parts = Vec::new();
        if let Some(pid) = choice.profile_id
            && let Some(profile) = server.english_quality_profiles.iter().find(|p| p.id == pid)
        {
            parts.push(profile.name.clone());
        }
        if let Some(lid) = choice.language_profile_id
            && let Some(lang) = server
                .english_language_profiles
                .iter()
                .find(|p| p.id == lid)
        {
            parts.push(format!("{} language", lang.name));
        }
        (!parts.is_empty()).then(|| format!("{}: {}", server.server_name, parts.join(", ")))
    }
}

impl Session {
    pub(super) fn refresh_profiles(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Request || (self.busy && !self.catalog.needs_seasons()) {
            return;
        }
        self.catalog.profiles.epoch += 1;
        self.catalog.profiles.clear_pickers(w, cx);

        if !self.preferences.snapshot().prefer_english_downloads {
            self.catalog.profiles.state = ProfileState::Idle;
            cx.notify();
            return;
        }
        let Some(r) = self.catalog.pending.as_ref() else {
            self.catalog.profiles.state = ProfileState::Idle;
            cx.notify();
            return;
        };
        let (tv, id) = (r.tv, r.id);
        let Some(index) = self.catalog.destination_index(cx) else {
            self.catalog.profiles.state = ProfileState::Idle;
            cx.notify();
            return;
        };
        let Some(connection) = self.catalog.connections.get(index) else {
            self.catalog.profiles.state = ProfileState::Idle;
            cx.notify();
            return;
        };
        let client = connection.client.clone();
        if !client.can_override_profiles() {
            self.catalog.profiles.state = ProfileState::Unauthorized {
                destination: index,
                tv,
                id,
            };
            cx.notify();
            return;
        }

        let epoch = self.catalog.profiles.epoch;
        self.catalog.profiles.state = ProfileState::Loading {
            destination: index,
            tv,
            id,
        };
        cx.notify();

        // Run independently of Session::run so optional profile failures or slow
        // lookups never collide with season loading or block normal requests.
        let task = cx
            .background_executor()
            .spawn(async move { client.english_profile_options(tv) });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |v, cx| {
                    if v.page != PageId::Request
                        || v.catalog.profiles.epoch != epoch
                        || v.catalog.destination_index(cx) != Some(index)
                        || !v
                            .catalog
                            .pending
                            .as_ref()
                            .is_some_and(|p| p.tv == tv && p.id == id)
                        || !v.preferences.snapshot().prefer_english_downloads
                    {
                        return;
                    }
                    let sending = v.busy && !v.catalog.needs_seasons();
                    match result {
                        Ok(ProfileLookup::Unauthorized) => {
                            v.catalog.profiles.state = ProfileState::Unauthorized {
                                destination: index,
                                tv,
                                id,
                            };
                        }
                        Ok(ProfileLookup::NoStandardServer) => {
                            v.catalog.profiles.state = ProfileState::NoStandardServer {
                                destination: index,
                                tv,
                                id,
                            };
                        }
                        Ok(ProfileLookup::AmbiguousServer) => {
                            v.catalog.profiles.state = ProfileState::AmbiguousServer {
                                destination: index,
                                tv,
                                id,
                            };
                        }
                        Ok(ProfileLookup::NoEnglishProfile {
                            server_name,
                            default_profile_name,
                        }) => {
                            v.catalog.profiles.state = ProfileState::NoEnglishProfile {
                                destination: index,
                                tv,
                                id,
                                server_name,
                                default_profile_name,
                            };
                        }
                        Ok(ProfileLookup::AlreadyEnglishDefault {
                            server_name,
                            profile_name,
                            language_profile,
                        }) => {
                            v.catalog.profiles.state = ProfileState::AlreadyEnglishDefault {
                                destination: index,
                                tv,
                                id,
                                server_name,
                                profile_name,
                                language_profile,
                            };
                        }
                        Ok(ProfileLookup::Ready(server)) => {
                            let (quality, language) = suggested_profile(&server);
                            if !server.english_quality_profiles.is_empty() {
                                let default_label = match &server.default_profile_name {
                                    Some(name) => format!("Server default ({name})"),
                                    None => "Server default".into(),
                                };
                                let mut items =
                                    Vec::with_capacity(1 + server.english_quality_profiles.len());
                                items.push(SelectItem::new(DEFAULT_OPTION, default_label));
                                for profile in &server.english_quality_profiles {
                                    items.push(SelectItem::new(
                                        format!("profile:{}", profile.id),
                                        profile.name.clone(),
                                    ));
                                }
                                v.catalog.profiles.quality.update(cx, |s, cx| {
                                    s.replace_items(items, w, cx)
                                        .expect("Unique English quality profiles");
                                    s.set_by_value(&quality, cx);
                                    s.set_disabled(sending, w, cx);
                                });
                            }
                            if tv && !server.english_language_profiles.is_empty() {
                                let default_label = match &server.default_language_profile_name {
                                    Some(name) => format!("Server default ({name})"),
                                    None => "Server default".into(),
                                };
                                let mut items =
                                    Vec::with_capacity(1 + server.english_language_profiles.len());
                                items.push(SelectItem::new(DEFAULT_OPTION, default_label));
                                for lang in &server.english_language_profiles {
                                    items.push(SelectItem::new(
                                        format!("language:{}", lang.id),
                                        lang.name.clone(),
                                    ));
                                }
                                v.catalog.profiles.language.update(cx, |s, cx| {
                                    s.replace_items(items, w, cx)
                                        .expect("Unique English language profiles");
                                    s.set_by_value(&language, cx);
                                    s.set_disabled(sending, w, cx);
                                });
                            }
                            v.catalog.profiles.state = ProfileState::Ready {
                                destination: index,
                                tv,
                                id,
                                server,
                            };
                        }
                        Err(_) => {
                            v.catalog.profiles.state = ProfileState::Unavailable {
                                destination: index,
                                tv,
                                id,
                            };
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn profile_choices(
        &self,
        t: &HikTheme,
        retry: &FocusHandle,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        if !self.preferences.snapshot().prefer_english_downloads {
            return None;
        }
        let r = self.catalog.pending.as_ref()?;
        let index = self.catalog.destination_index(cx)?;
        if !self.catalog.profiles.state.matches(index, r.tv, r.id) {
            return None;
        }
        let service = service_name(r.tv);
        let sending = self.busy && !self.catalog.needs_seasons();
        let section = div().w_full().flex().flex_col().gap(px(10.));

        match &self.catalog.profiles.state {
            ProfileState::Idle => None,
            ProfileState::Loading { .. } => Some(section.child(
                div()
                    .text_color(t.text_secondary)
                    .child(format!("Checking {service} quality profiles…")),
            )),
            ProfileState::Unauthorized { .. } => Some(
                section.child(
                    HikBanner::new("request-language-note", "English download preference")
                        .tone(BannerTone::Info)
                        .description(format!(
                            "Seerr has no per-request language option, and this account can’t override {service} profiles. Audio language follows server settings and isn’t guaranteed."
                        )),
                ),
            ),
            ProfileState::NoStandardServer { .. } => Some(
                section.child(
                    HikBanner::new("request-language-note", "Using server default profile")
                        .tone(BannerTone::Info)
                        .description(format!(
                            "No standard (non-4K) {service} server is configured in Seerr. Download language follows server settings and isn’t guaranteed."
                        )),
                ),
            ),
            ProfileState::AmbiguousServer { .. } => Some(
                section.child(
                    HikBanner::new("request-language-note", "Using server default profile")
                        .tone(BannerTone::Info)
                        .description(format!(
                            "No single default standard (non-4K) {service} server is set in Seerr, so FinSeerr won’t pick one. Set a default in Seerr; language isn’t guaranteed."
                        )),
                ),
            ),
            ProfileState::NoEnglishProfile {
                server_name,
                default_profile_name,
                ..
            } => {
                let server_desc = match default_profile_name {
                    Some(default_name) => format!("{server_name} (default: {default_name})"),
                    None => server_name.clone(),
                };
                Some(
                    section.child(
                        HikBanner::new(
                            "request-language-note",
                            format!("No English {service} profile found"),
                        )
                        .tone(BannerTone::Info)
                        .description(format!(
                            "Seerr has no per-request language option, and {server_desc} has no English profile. Set one in {service} on the server; FinSeerr won’t change server settings or guarantee language."
                        )),
                    ),
                )
            }
            ProfileState::AlreadyEnglishDefault {
                server_name,
                profile_name,
                language_profile,
                ..
            } => {
                let kind = if *language_profile {
                    "language profile"
                } else {
                    "quality profile"
                };
                Some(
                    section.child(
                        HikBanner::new(
                            "request-language-note",
                            "Server default profile looks English",
                        )
                        .tone(BannerTone::Info)
                        .description(format!(
                            "“{profile_name}” is already the default {service} {kind} on {server_name}. Audio language depends on {service} rules and releases and isn’t guaranteed."
                        )),
                    ),
                )
            }
            ProfileState::Unavailable { .. } => Some(
                section.child(
                    HikBanner::new("request-language-note", "Using server default profile")
                        .tone(BannerTone::Info)
                        .description(format!(
                            "Couldn’t load {service} profiles. You can still submit with Seerr’s default settings, or retry. Audio language follows server settings and isn’t guaranteed."
                        ))
                        .action(
                            HikButton::new("retry-profiles", "Retry").track_focus(retry)
                                .small(true)
                                .disabled(sending)
                                .on_click(cx.listener(|v, _, w, cx| v.refresh_profiles(w, cx))),
                        ),
                ),
            ),
            ProfileState::Ready { server, .. } => {
                let has_quality = !server.english_quality_profiles.is_empty();
                let has_language = r.tv && !server.english_language_profiles.is_empty();
                Some(
                    section
                        .when(has_quality, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(format!("Quality profile ({})", server.server_name))
                                    .child(self.catalog.profiles.quality.clone()),
                            )
                        })
                        .when(has_language, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(format!("Language profile ({})", server.server_name))
                                    .child(self.catalog.profiles.language.clone()),
                            )
                        })
                        .child(div().text_size(px(12.)).text_color(t.text_secondary).child(
                            format!(
                                "Review the {service} profile before confirming. It can affect quality as well as language. English audio isn’t guaranteed."
                            ),
                        )),
                )
            }
        }
    }
}
