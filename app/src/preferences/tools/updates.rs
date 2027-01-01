//! FinSeerr adapter over HIK's opt-in `updater` + `settings-ui` module.
use super::*;
use hik_gpui::{
    backend::self_update::UpdateConfig,
    settings::{UpdateController, UpdateControllerOptions},
};

fn update_config() -> io::Result<UpdateConfig> {
    UpdateConfig::from_github_url(
        ID.product,
        TITLE,
        env!("CARGO_PKG_REPOSITORY"),
        TITLE,
        env!("CARGO_PKG_VERSION"),
        include_str!("../../../update-public-key.hex"),
    )
}

pub(crate) fn update_controller(
    choices: &Choices,
    cx: &mut Context<Session>,
) -> Entity<UpdateController> {
    let owner = cx.weak_entity();
    let auto_updates = choices.auto_updates;
    let last_update_check = choices.last_update_check;
    let make_opts = || {
        let owner_auto = owner.clone();
        let owner_checked = owner.clone();
        let owner_avail = owner.clone();
        let owner_restart = owner.clone();
        UpdateControllerOptions::default()
            .auto_check(auto_updates)
            .last_checked_unix(last_update_check)
            .on_auto_check_changed(move |on, cx| {
                let owner_auto = owner_auto.clone();
                cx.defer(move |cx| {
                    let _ = owner_auto.update(cx, |v, cx| {
                        v.edit_preferences(|s| s.auto_updates = on, cx);
                        cx.notify();
                    });
                });
            })
            .on_checked_at(move |ts, cx| {
                let owner_checked = owner_checked.clone();
                cx.defer(move |cx| {
                    let _ = owner_checked.update(cx, |v, cx| {
                        v.edit_preferences(|s| s.last_update_check = ts, cx);
                    });
                });
            })
            .on_update_available(move |avail, cx| {
                let version = avail.version().to_owned();
                let owner_avail = owner_avail.clone();
                cx.defer(move |cx| {
                    let _ = owner_avail.update(cx, |v, cx| {
                        if v.quitting || v.waiting_for_auth_quit || v.ready_to_quit {
                            return;
                        }
                        if v.preferences.snapshot().auto_updates && !v.settings.read(cx).is_open() {
                            v.alerts.host.update(cx, |host, cx| {
                                host.push_with_options(
                                    Some("update-available".into()),
                                    format!(
                                        "FinSeerr {version} is available. Open Settings → General to review."
                                    ),
                                    ToastTone::Neutral,
                                    6000,
                                    cx,
                                );
                            });
                        }
                    });
                });
            })
            .on_restart_requested(move |cx| {
                let owner_restart = owner_restart.clone();
                cx.defer(move |cx| {
                    Session::finish_quit_request(owner_restart, cx);
                });
            })
    };
    cx.new(|_| match update_config() {
        Ok(config) => UpdateController::new(config, make_opts()).unwrap_or_else(|_| {
            UpdateController::unconfigured(TITLE, env!("CARGO_PKG_VERSION"), make_opts())
        }),
        Err(_) => UpdateController::unconfigured(TITLE, env!("CARGO_PKG_VERSION"), make_opts()),
    })
}

impl Session {
    pub(crate) fn start_update_check(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        // Defer past Session::with_settings (and any active Session update) so
        // UpdateController::maybe_auto_check cannot synchronously re-enter Session
        // through its callbacks.
        let owner = cx.weak_entity();
        let updates = self.tools.updates.clone();
        gpui::App::defer(cx, move |cx| {
            let quitting = owner.read_with(cx, |v, _| v.quitting).unwrap_or(true);
            if quitting {
                return;
            }
            updates.update(cx, |controller, cx| {
                controller.maybe_auto_check(cx);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use hik_gpui::backend::distribution::Package;

    #[test]
    fn finseerr_update_config_pins_repo_identity_and_public_key() {
        let config = update_config().expect("FinSeerr update config must parse cleanly");
        assert_eq!(config.product, "com.1ps3.finseerr");
        assert_eq!(config.display_name, "FinSeerr");
        assert_eq!(config.owner, "1ps3");
        assert_eq!(config.repo, "Finseerr");
        assert_eq!(config.asset_stem, "FinSeerr");
        assert_eq!(config.macos_bundle_name(), "FinSeerr.app");
        assert_eq!(
            config.releases_page_url(),
            "https://github.com/1ps3/Finseerr/releases"
        );
        for (pkg, asset_name) in [
            (Package::WindowsX64, "FinSeerr.exe"),
            (Package::MacArm64, "FinSeerr.dmg"),
        ] {
            let channel = config.channel_for(pkg).unwrap();
            assert_eq!(channel.asset_name(), asset_name);
            assert_eq!(channel.feed_name(), "update.json");
            assert!(config.verifier_for(pkg).is_ok());
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn settings_updater_rows_persist_opt_in_and_open_releases(cx: &mut TestAppContext) {
        {
            let (view, vcx) = crate::tests::setup(cx);
            let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
            vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);

            // Auto-check defaults off: startup check does not stamp last_update_check.
            vcx.update(|_, app| {
                view.update(app, |v, cx| {
                    assert!(!v.preferences.snapshot().auto_updates);
                    assert_eq!(v.preferences.snapshot().last_update_check, 0);
                    v.start_update_check(cx);
                });
            });
            vcx.run_until_parked();
            view.read_with(vcx, |v, _| {
                assert_eq!(v.preferences.snapshot().last_update_check, 0);
            });

            // Open Settings → General and verify HIK's drop-in updater rows work end-to-end.
            vcx.update(|w, app| {
                view.update(app, |v, cx| {
                    v.settings.update(cx, |sheet, cx| {
                        sheet.select("general", w, cx);
                        assert!(sheet.open(w, cx));
                    });
                });
            });
            draw(vcx);

            // Scroll the General settings body to reveal the bottom Updates rows.
            let body_center = vcx.debug_bounds("settings-body").unwrap().center();
            for _ in 0..4 {
                vcx.simulate_event(gpui::ScrollEvent {
                    position: body_center,
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-200.))),
                    ..Default::default()
                });
                draw(vcx);
            }

            let toggle = vcx.debug_bounds("auto-updates").unwrap().center();
            vcx.simulate_click(toggle, Default::default());
            draw(vcx);
            assert!(view.read_with(vcx, |v, _| v.preferences.snapshot().auto_updates));
            assert!(view.read_with(vcx, |v, cx| v.tools.updates.read(cx).auto_check()));
            assert!(vcx.debug_bounds("release-notes").is_none());
            assert!(vcx.debug_bounds("open-release").is_none());

            let open_releases = vcx.debug_bounds("open-releases").unwrap().center();
            vcx.simulate_click(open_releases, Default::default());
            draw(vcx);
        }
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/1ps3/Finseerr/releases")
        );
    }

    #[gpui::test]
    fn startup_auto_update_check_does_not_reenter_session(cx: &mut TestAppContext) {
        cx.update(|cx| {
            hik_gpui::init(
                cx,
                hik_gpui::HikConfig {
                    reduced_motion: true,
                    ..Default::default()
                },
            );
        });
        let profile = preferences::Profile::temporary();
        let mut choices = profile.store.snapshot();
        choices.auto_updates = true;
        choices.last_update_check = 1;
        profile.store.save(choices).unwrap();
        let store = profile.store;

        // Regression test: Session::with_settings runs inside cx.new(...) while
        // Session is being created. When auto_updates is enabled and >=24h have
        // elapsed, maybe_auto_check invokes on_checked_at synchronously; deferring
        // avoids panicking with "cannot update finseerr::Session while it is
        // already being updated".
        let handle = cx.add_window(|w, cx| Session::with_settings(w, store, cx));
        let view = handle.entity(cx).unwrap();
        view.read_with(cx, |v, cx| {
            assert!(v.preferences.snapshot().auto_updates);
            assert!(v.preferences.snapshot().last_update_check > 1);
            assert!(v.tools.updates.read(cx).is_busy());
        });
        // Drop queued background work before #[gpui::test]'s teardown runs
        // `run_until_parked()`, so the spawned SystemCurl task never hits GitHub.
        cx.dispatcher.drain_tasks();
    }

    #[gpui::test]
    fn direct_maybe_auto_check_inside_session_update_does_not_reenter(cx: &mut TestAppContext) {
        let (view, vcx) = crate::tests::setup(cx);
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.tools.updates.update(cx, |controller, cx| {
                    controller.set_auto_check(true, cx);
                    controller.maybe_auto_check_at(1_700_000_000, cx);
                });
            });
        });
        view.read_with(vcx, |v, cx| {
            assert!(v.preferences.snapshot().auto_updates);
            assert_eq!(v.preferences.snapshot().last_update_check, 1_700_000_000);
            assert!(v.tools.updates.read(cx).is_busy());
        });
        vcx.dispatcher.drain_tasks();
    }
}
