use super::*;
use hik_gpui::backend::system;
use std::io::Write;

mod updates;
pub(super) use updates::update_controller;

pub(crate) struct Tools {
    pub(crate) trailers: crate::trailers::Diagnostics,
    report: Option<String>,
    message: String,
    saving: bool,
    updates: Entity<hik_gpui::settings::UpdateController>,
}

impl Tools {
    pub(crate) fn new(updates: Entity<hik_gpui::settings::UpdateController>) -> Self {
        Self {
            trailers: Default::default(),
            report: None,
            message: String::new(),
            saving: false,
            updates,
        }
    }
}

pub(super) fn quality(
    shell: &HikAppShell<Session>,
    choices: &Choices,
    cx: &mut Context<Session>,
) -> SettingsRow {
    let field = cx.new(|cx| {
        HikSelect::new(
            "stream-quality",
            "Streaming quality",
            SelectState::new(
                vec![
                    SelectItem::new("auto", "Auto"),
                    SelectItem::new("original", "Original Quality"),
                ],
                usize::from(choices.original_quality),
            ),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&field, |v, _, e: &SelectChanged, cx| {
        let original = e.0.value == "original";
        v.edit_preferences(|s| s.original_quality = original, cx);
        if v.watch.engine.is_none() && v.watch.retry.active_target().is_none() {
            v.media.sync_default_quality(original, cx);
        }
        cx.notify();
    })
    .detach();
    select_row("stream-quality","Streaming quality",field)
        .description("Auto uses your connection speed. Original Quality favours the source file and may buffer. Applies to the next movie.")
}

pub(super) fn english(choices: &Choices, cx: &mut Context<Session>) -> SettingsRow {
    let field = cx.new(|cx| {
        HikSwitch::new(
            "english-downloads",
            "Prefer English downloads",
            SwitchState::new(choices.prefer_english_downloads),
            cx,
        )
    });
    cx.subscribe(&field, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|s| s.prefer_english_downloads = e.on, cx);
        cx.notify();
    })
    .detach();
    SettingsRow::new("english-downloads","Prefer English downloads",move|_,_,cx|SettingsControl::focusable(field.clone(),cx))
        .description("Preselect an English profile for review when there’s a single match. The server controls which release is downloaded.")
}

pub(super) fn stats(choices: &Choices, cx: &mut Context<Session>) -> SettingsRow {
    let field = cx.new(|cx| {
        HikSwitch::new(
            "stats-enabled",
            "Stats for Nerds",
            SwitchState::new(choices.stats_enabled),
            cx,
        )
    });
    cx.subscribe(&field, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|s| s.stats_enabled = e.on, cx);
        v.sync_diagnostics();
        cx.notify();
    })
    .detach();
    SettingsRow::new("stats-enabled", "Stats for Nerds", move |_, _, cx| {
        SettingsControl::focusable(field.clone(), cx)
    })
    .description("Show technical playback information in Player.")
}

pub(super) fn notifications(
    choices: &Choices,
    w: &mut Window,
    cx: &mut Context<Session>,
) -> SettingsRow {
    let field = cx.new(|cx| {
        HikSwitch::new(
            "request-alerts",
            "Seerr request notifications",
            SwitchState::new(choices.request_notifications),
            cx,
        )
    });
    cx.subscribe_in(&field,w,|v,_,e:&SwitchChanged,_w,cx|{
        v.edit_preferences(|s|s.request_notifications=e.on,cx);
        v.refresh_alerts(cx);
        #[cfg(target_os="macos")]
        if e.on && system::set_resident(true,TITLE,_w,cx).is_ok(){
            let permission=system::request_notification_permission(cx);
            cx.spawn_in(_w,async move|weak,cx|{
                let allowed=matches!(permission.await,Ok(true));
                let _=cx.update(|w,cx|{
                    if w.is_visible(){let _=system::set_resident(false,TITLE,w,cx);}
                    if !allowed{let _=weak.update(cx,|v,cx|v.fail("macOS notifications are unavailable. In-app alerts remain enabled.",cx));}
                });
            }).detach();
        }
        cx.notify();
    }).detach();
    SettingsRow::new("request-alerts","Seerr request notifications",move|_,_,cx|SettingsControl::focusable(field.clone(),cx))
        .description("Check your 50 most recently changed requests per account every two minutes while FinSeerr is running. Alerts omit titles.")
}

pub(super) fn diagnostics(choices: &Choices, cx: &mut Context<Session>) -> SettingsCategory {
    let toggle = cx.new(|cx| {
        HikSwitch::new(
            "logging-enabled",
            "Diagnostic logging",
            SwitchState::new(choices.logging_enabled),
            cx,
        )
    });
    cx.subscribe(&toggle, |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|s| s.logging_enabled = e.on, cx);
        v.sync_diagnostics();
        v.tools.report = None;
        v.tools.message.clear();
        v.refresh_tools(cx);
    })
    .detach();
    let owner = cx.weak_entity();
    SettingsCategory::new("diagnostics","Diagnostics")
    .row(SettingsRow::new("logging-enabled","Diagnostic logging",move|_,_,cx|SettingsControl::focusable(toggle.clone(),cx))
        .initial_focus().description("For this session only. Keep playback metrics in memory. Nothing is written until you review and save a report."))
    .row(SettingsRow::new("report","Redacted report",move|_,_,cx|{
        let owner=owner.clone();
        let review=cx.focus_handle().tab_stop(true);
        let save=cx.focus_handle().tab_stop(true);
        SettingsControl::custom([review.clone(),save.clone()],move|_,cx|{
            let mut el=div().flex().flex_col().items_end().w(px(295.)).max_w_full().gap(px(8.));
            let Some(view)=owner.upgrade() else{return el};
            let v=view.read(cx);
            if !v.preferences.snapshot().logging_enabled{return el.child("Enable diagnostic logging to review a report.");}
            let handle=owner.clone();
            el=el.child(HikButton::new("review-report","Review report").track_focus(&review).disabled(v.tools.saving)
                .on_click(move|_,_,cx|{let _=handle.update(cx,|v,cx|v.review_report(cx));}));
            if let Some(text)=v.tools.report.clone(){
                let handle=owner.clone();
                el=el.child(div().w_full().text_size(px(12.)).child(text))
                    .child(HikButton::new("save-report","Save report").track_focus(&save).disabled(v.tools.saving)
                    .on_click(move|_,_,cx|{let _=handle.update(cx,|v,cx|v.save_report(cx));}));
            }
            el.child(v.tools.message.clone())
        })
    }).description("Includes the app version, platform, playback metrics and trailer failure counts. Excludes accounts, addresses, titles and credentials."))
}

impl Session {
    // Settings can also be changed after pausing the player to browse.
    fn sync_diagnostics(&mut self) {
        let prefs = self.preferences.snapshot();
        self.tools.trailers.enable(prefs.logging_enabled);
        let enabled = prefs.logging_enabled || (self.page == PageId::Player && prefs.stats_enabled);
        if let Some(player) = &self.watch.engine {
            player.set_stats_enabled(enabled);
        }
        if !enabled {
            self.watch.state.stats = None;
        }
    }
    fn refresh_tools(&mut self, cx: &mut Context<Self>) {
        self.settings.update(cx, |_, cx| cx.notify());
        cx.notify();
    }
    fn review_report(&mut self, cx: &mut Context<Self>) {
        if !self.preferences.snapshot().logging_enabled || self.tools.saving {
            return;
        }
        let state = &self.watch.state;
        let metrics = if let Some(summary) = self.watch.redacted_stats() {
            summary
        } else if self.watch.engine.is_some() {
            format!(
                "Buffering {}\nPaused {}\nSeekable {}\nReturn to Player to collect detailed stats.",
                state.buffering, state.paused, state.seekable
            )
        } else {
            "No active playback sample".into()
        };
        self.tools.report = Some(format!(
            "FinSeerr {}\n{} {}\n{}{}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            metrics,
            self.tools.trailers.report()
        ));
        self.tools.message.clear();
        self.refresh_tools(cx);
    }
    fn save_report(&mut self, cx: &mut Context<Self>) {
        if !self.preferences.snapshot().logging_enabled
            || self.tools.saving
            || self.tools.report.is_none()
        {
            return;
        }
        let folder = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
        let choose = system::save_file(&folder, "FinSeerr-report.txt", cx);
        self.tools.saving = true;
        self.refresh_tools(cx);
        cx.spawn(async move |weak, cx| {
            let choice = choose.await;
            let Ok(Some(text)) = weak.update(cx, |v, cx| {
                if !v.preferences.snapshot().logging_enabled || v.tools.report.is_none() {
                    v.tools.saving = false;
                    v.refresh_tools(cx);
                    return None;
                }
                v.tools.report.clone()
            }) else {
                return;
            };
            let message = match choice {
                Ok(Some(path)) => {
                    cx.background_executor()
                        .spawn(async move {
                            match std::fs::File::create_new(path)
                                .and_then(|mut f| f.write_all(text.as_bytes()))
                            {
                                Ok(()) => "Report saved.",
                                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                                    "Choose a new file name."
                                }
                                Err(_) => "Could not save the report.",
                            }
                        })
                        .await
                }
                Ok(None) => "",
                Err(_) => "Could not open the save dialog.",
            };
            let _ = weak.update(cx, |v, cx| {
                v.tools.saving = false;
                v.tools.message = message.into();
                v.refresh_tools(cx);
            });
        })
        .detach();
    }
}
