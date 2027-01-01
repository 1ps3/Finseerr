use super::*;
use gpui::{TestAppContext, VisualTestContext};

#[gpui::test]
fn launch_opens_one_window_with_the_reviewed_identity(cx: &mut TestAppContext) {
    let planned = hik_gpui::identity::setup::new_product_id(TITLE, Some(ID.product), &[]).unwrap();
    assert_eq!(planned, ID.product);
    cx.update(|cx| {
        ID.apply(TITLE, cx).unwrap();
        hik_gpui::init(cx, Default::default());
        open(
            &HikApp::new(ID, TITLE),
            cx,
            preferences::Profile::temporary(),
        )
        .unwrap();
        assert_eq!(cx.global::<AppIdentity>().product, "com.1ps3.finseerr");
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
}

pub(crate) fn setup(cx: &mut TestAppContext) -> (Entity<Session>, &mut VisualTestContext) {
    cx.update(|cx| {
        hik_gpui::init(
            cx,
            hik_gpui::HikConfig {
                reduced_motion: true,
                ..Default::default()
            },
        )
    });
    let (view, cx) = cx.add_window_view(Session::new);
    cx.update(|window, _| window.activate_window());
    cx.simulate_accessibility_activation();
    cx.update(|window, app| window.draw(app).clear(app));
    (view, cx)
}

#[gpui::test]
fn connect_is_first_and_empty_submission_clears_password(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    cx.update(|w, app| {
        let tree = w.debug_a11y_tree_json().unwrap();
        for text in ["Sign in", "Username", "Server address", "Use Quick Connect"] {
            assert!(tree.contains(text));
        }
        assert!(!tree.contains("Set task"));
        view.update(app, |v, cx| {
            assert!(v.form.address.focus_handle(cx).is_focused(w));
            assert!(!v.shell.is_pinned());
            assert!(!v.shell.available(ShellAction::Sidebar, cx));
            v.form
                .password
                .update(cx, |p, cx| p.set_text("disposable", cx));
            v.connect(false, w, cx);
            assert!(v.form.password.read(cx).text().is_empty());
            assert!(v.error.is_some() && !v.busy && v.library.is_empty());
        });
    });
}

#[gpui::test]
fn close_can_be_cancelled_and_compact_preserves_the_form(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    #[cfg(debug_assertions)]
    assert_eq!(cx.debug_bounds("window-app-icon").is_some(), cfg!(windows));
    #[cfg(all(target_os = "macos", debug_assertions))]
    assert!(cx.debug_bounds("window-toolbar").is_some());
    cx.simulate_input("https://my-server.local");
    cx.update(|w, app| {
        assert!(!Lifecycle::should_close(w, app));
        w.draw(app).clear(app);
        let tree = w.debug_a11y_tree_json().unwrap();
        for label in ["Minimise", "Quit", "Cancel"] {
            assert!(tree.contains(label));
        }
        assert!(!view.update(app, |v, cx| v.dispatch_shell_action(
            ShellAction::Compact,
            w,
            cx
        )));
    });
    cx.simulate_keystrokes("escape");
    cx.update(|w, app| {
        assert!(view.update(app, |v, cx| v.dispatch_shell_action(
            ShellAction::Compact,
            w,
            cx
        )));
    });
    cx.simulate_resize(COMPACT_SIZE);
    cx.update(|w, app| {
        w.draw(app).clear(app);
        let v = view.read(app);
        assert!(v.shell.is_compact() && !v.shell.is_pinned());
        assert_eq!(v.form.address.read(app).text(), "https://my-server.local");
        assert!(!v.shell.overlays().has_modal(app));
    });
    #[cfg(debug_assertions)]
    assert!(cx.debug_bounds("window-app-icon").is_none());
}

#[test]
fn playback_time_handles_long_movies() {
    assert_eq!(watch::time(7379.9), "2:02:59");
    assert_eq!(watch::time(f64::NAN), "0:00");
}

#[cfg(debug_assertions)]
#[gpui::test]
fn connections_settings_open_seerr_and_cancel_clears_the_password(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        });
    });
    draw(cx);
    let button = cx.debug_bounds("settings-cat-jellyfin").unwrap().center();
    cx.simulate_click(button, Default::default());
    draw(cx);
    assert!(cx.debug_bounds("add-jellyfin").is_some());
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            assert!(v.page == PageId::Connect && v.settings.read(cx).is_open());
            v.catalog
                .jellyfin
                .password
                .update(cx, |f, cx| f.set_text("fixture", cx));
        })
    });
    let button = cx
        .debug_bounds("settings-cat-connections")
        .unwrap()
        .center();
    cx.simulate_click(button, Default::default());
    draw(cx);
    assert!(cx.debug_bounds("seerr-submit").is_some());
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.page == PageId::Connect && v.settings.read(cx).is_open());
            assert!(v.catalog.jellyfin.password.read(cx).text().is_empty());
            w.focus(&v.catalog.password.read(cx).eye.clone(), cx);
            v.catalog
                .password
                .update(cx, |field, cx| field.set_text("fixture", cx));
        });
    });
    draw(cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    draw(cx);
    cx.update(|w, app| {
        let field = &view.read(app).catalog.password;
        assert_eq!(field.read(app).text(), "fixture");
        assert!(field.focus_handle(app).is_focused(w));
        let tree = w.debug_a11y_tree_json().unwrap();
        assert!(tree.contains("Hide password") && !tree.contains("fixture"));
    });
    cx.simulate_keystrokes("enter");
    draw(cx);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            assert!(v.settings.read(cx).is_open());
            assert!(v.catalog.password.read(cx).text().is_empty());
            assert!(v.error.is_none() && !v.busy);
            v.catalog
                .password
                .update(cx, |f, cx| f.set_text("fixture", cx));
        })
    });
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(view.read_with(cx, |v, cx| v.page == PageId::Connect
        && !v.settings.read(cx).is_open()
        && v.catalog.password.read(cx).text().is_empty()));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn diagnostics_require_session_logging_and_manual_review(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx))
        })
    });
    draw(cx);
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .center();
        cx.simulate_click(at, Default::default());
        draw(cx);
    };
    click(cx, "stats-enabled");
    assert!(view.read_with(cx, |v, _| v.preferences.snapshot().stats_enabled));
    click(cx, "stream-quality");
    click(cx, "select-item-1");
    assert!(view.read_with(cx, |v, _| v.preferences.snapshot().original_quality));
    click(cx, "settings-cat-diagnostics");
    assert!(cx.debug_bounds("review-report").is_none());
    click(cx, "logging-enabled");
    assert!(cx.debug_bounds("save-report").is_none());
    click(cx, "review-report");
    assert!(cx.debug_bounds("save-report").is_some());
    click(cx, "logging-enabled");
    assert!(cx.debug_bounds("save-report").is_none());
    assert!(cx.debug_bounds("review-report").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn player_glow_switches_between_all_three_modes(cx: &mut TestAppContext) {
    use preferences::Glow;
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        })
    });
    draw(cx);
    for (index, mode) in [Glow::Off, Glow::Light, Glow::Heavy]
        .into_iter()
        .enumerate()
    {
        let picker = cx.debug_bounds("player-glow").unwrap().center();
        cx.simulate_click(picker, Default::default());
        draw(cx);
        let option = cx
            .debug_bounds(["select-item-0", "select-item-1", "select-item-2"][index])
            .unwrap()
            .center();
        cx.simulate_click(option, Default::default());
        draw(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.preferences.snapshot().glow, mode);
            assert_eq!(v.watch.glow, mode);
        });
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn play_while_hidden_requires_an_explicit_settings_change(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(!v.preferences.snapshot().play_hidden);
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        });
    });
    draw(cx);
    let toggle = cx.debug_bounds("play-hidden").unwrap().center();
    cx.simulate_click(toggle, Default::default());
    draw(cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.preferences.snapshot().play_hidden));
    assert!(cx.debug_bounds("play-hidden").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn settings_search_opens_subtitles_by_alias(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        });
    });
    draw(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    draw(cx);
    cx.simulate_input("captions");
    draw(cx);
    draw(cx);
    let result = cx.debug_bounds("settings-result-subtitle-enabled").unwrap();
    cx.simulate_click(result.center(), Default::default());
    draw(cx);
    assert!(cx.debug_bounds("subtitle-enabled").is_some());
    assert!(view.read_with(cx, |v, app| v.settings.read(app).selected()
        == Some("subtitles")));
    assert!(cx.debug_bounds("settings-highlight").is_some());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn settings_switches_all_hik_themes_and_restores_saved_theme(cx: &mut TestAppContext) {
    use hik_gpui::tokens::ThemeId;

    let available: Vec<ThemeId> = ThemeId::available().collect();
    let expected = *available.last().unwrap();
    let store = {
        let (view, vcx) = setup(cx);
        let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        draw(vcx);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
            });
        });
        draw(vcx);
        let tab = vcx
            .debug_bounds("settings-cat-appearance")
            .unwrap()
            .center();
        vcx.simulate_click(tab, Default::default());
        draw(vcx);
        let picker = vcx.debug_bounds("theme").unwrap().center();
        vcx.simulate_click(picker, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("selectMenuCard").is_some());
        vcx.simulate_keystrokes("escape");
        draw(vcx);
        assert!(vcx.debug_bounds("selectMenuCard").is_none());
        assert!(view.read_with(vcx, |v, app| v.settings.read(app).is_open()));

        // Custom appears as the current value. The first preset on macOS is
        // Liquid Glass, while other platforms start with Obsidian.
        vcx.update(|_, app| {
            let spec = hik_gpui::tokens::CustomThemeSpec::new(true, 0xfafafa, 0x265ac9);
            HikUiState::set_custom_theme(app, spec);
            view.update(app, |v, cx| {
                v.edit_preferences(|p| p.custom_theme = Some(spec), cx);
            });
        });
        draw(vcx);
        for (index, &theme) in available.iter().enumerate() {
            let picker = vcx.debug_bounds("theme").unwrap().center();
            vcx.simulate_click(picker, Default::default());
            draw(vcx);
            vcx.simulate_keystrokes(if index == 0 {
                "home enter"
            } else {
                "down enter"
            });
            draw(vcx);
            vcx.update(|_, app| {
                let ui = HikUiState::snapshot(app);
                let saved = view.read(app).preferences.snapshot();
                assert_eq!(ui.theme_id, theme);
                assert_eq!(saved.theme, theme.id_str());
                assert!(ui.custom_theme.is_none() && saved.custom_theme.is_none());
            });
        }
        vcx.simulate_keystrokes("escape");
        draw(vcx);
        let store = view.read_with(vcx, |v, _| v.preferences.clone());
        vcx.update(|w, _| w.remove_window());
        store
    };
    cx.run_until_parked();
    cx.update(|app| {
        HikUiState::set_theme(app, ThemeId::Obsidian);
        assert_eq!(HikUiState::snapshot(app).theme_id, ThemeId::Obsidian);
    });
    let (_reopened, vcx) = cx.add_window_view(|w, cx| Session::with_settings(w, store, cx));
    vcx.update(|_, app| {
        assert_eq!(HikUiState::snapshot(app).theme_id, expected);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn settings_preferred_rating_defaults_to_imdb_and_toggles(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.preferences.snapshot().rotten_tomatoes));
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        });
    });
    draw(cx);
    let tab = cx.debug_bounds("settings-cat-browsing").unwrap().center();
    cx.simulate_click(tab, Default::default());
    draw(cx);
    let picker = cx.debug_bounds("preferred-rating").unwrap().center();
    cx.simulate_click(picker, Default::default());
    draw(cx);
    let rt = cx.debug_bounds("select-item-1").unwrap().center();
    cx.simulate_click(rt, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.preferences.snapshot().rotten_tomatoes));

    let picker = cx.debug_bounds("preferred-rating").unwrap().center();
    cx.simulate_click(picker, Default::default());
    draw(cx);
    let imdb = cx.debug_bounds("select-item-0").unwrap().center();
    cx.simulate_click(imdb, Default::default());
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.preferences.snapshot().rotten_tomatoes));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn close_action_remembers_minimize_keeps_cancel_harmless_and_respects_settings(
    cx: &mut TestAppContext,
) {
    use preferences::CloseAction;

    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let hides = Rc::new(Cell::new(0usize));
    let hide_count = hides.clone();
    let fail_hide = Rc::new(Cell::new(false));
    let should_fail = fail_hide.clone();
    let quits = view.read_with(cx, |v, _| v.quit_requests.clone());
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let hook: HideOverride = Rc::new(move |_, _| {
                if should_fail.get() {
                    Err(std::io::Error::other("tray unavailable"))
                } else {
                    hide_count.set(hide_count.get() + 1);
                    Ok(())
                }
            });
            v.hide_override = Some(hook);
            v.form
                .password
                .update(cx, |p, cx| p.set_text("disposable", cx));
        });
    });
    draw(cx);

    // Cancel leaves Ask unchanged and leaves form secrets intact.
    cx.update(|w, app| assert!(!Lifecycle::should_close(w, app)));
    draw(cx);
    let cancel = cx
        .debug_bounds("hik-close-action-dialog-cancel")
        .unwrap()
        .center();
    cx.simulate_click(cancel, Default::default());
    draw(cx);
    cx.update(|_, app| {
        let v = view.read(app);
        assert_eq!(v.preferences.snapshot().close_action, CloseAction::AskOnce);
        assert_eq!(v.form.password.read(app).text(), "disposable");
        assert!(!v.shell.overlays().has_modal(app));
    });
    assert_eq!((hides.get(), quits.get()), (0, 0));

    // A failed minimise reports an error without saving Minimize.
    fail_hide.set(true);
    cx.update(|w, app| assert!(!Lifecycle::should_close(w, app)));
    draw(cx);
    let minimize = cx
        .debug_bounds("hik-close-action-dialog-minimize")
        .unwrap()
        .center();
    cx.simulate_click(minimize, Default::default());
    draw(cx);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            assert_eq!(v.preferences.snapshot().close_action, CloseAction::AskOnce);
            assert!(v.error.is_some());
            v.error = None;
            v.form
                .password
                .update(cx, |p, cx| p.set_text("disposable", cx));
        });
    });

    // Confirming Minimise remembers it and hides subsequent closes without asking,
    // even when triggered while Session is borrowed (caption/compact close).
    fail_hide.set(false);
    cx.update(|w, app| assert!(!Lifecycle::should_close(w, app)));
    draw(cx);
    let minimize = cx
        .debug_bounds("hik-close-action-dialog-minimize")
        .unwrap()
        .center();
    cx.simulate_click(minimize, Default::default());
    draw(cx);
    cx.update(|_, app| {
        let v = view.read(app);
        assert_eq!(v.preferences.snapshot().close_action, CloseAction::Minimize);
        assert_eq!(
            v.close_select.read(app).selected().unwrap().value,
            "minimize"
        );
        assert!(v.form.password.read(app).text().is_empty());
        assert!(!v.shell.overlays().has_modal(app));
    });
    assert_eq!((hides.get(), quits.get()), (1, 0));

    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.form.password.update(cx, |p, cx| p.set_text("again", cx));
            assert!(!Lifecycle::should_close(w, cx));
        });
    });
    cx.run_until_parked();
    draw(cx);
    cx.update(|_, app| {
        let v = view.read(app);
        assert!(!v.shell.overlays().has_modal(app));
        assert!(v.form.password.read(app).text().is_empty());
    });
    assert_eq!((hides.get(), quits.get()), (2, 0));

    // Explicit Quit still quits without overwriting the remembered Minimize choice.
    cx.update(|_, app| Lifecycle::request_quit(app).unwrap());
    cx.run_until_parked();
    assert_eq!(quits.get(), 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.preferences.snapshot().close_action),
        CloseAction::Minimize
    );

    // Settings can switch back to Ask every time.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        });
    });
    draw(cx);
    let tab = cx.debug_bounds("settings-cat-general").unwrap().center();
    cx.simulate_click(tab, Default::default());
    draw(cx);
    let picker = cx.debug_bounds("close-action").unwrap().center();
    cx.simulate_click(picker, Default::default());
    draw(cx);
    let ask = cx.debug_bounds("select-item-0").unwrap().center();
    cx.simulate_click(ask, Default::default());
    draw(cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.preferences.snapshot().close_action),
        CloseAction::Ask
    );
    cx.update(|w, app| assert!(!Lifecycle::should_close(w, app)));
    draw(cx);
    cx.update(|_, app| assert!(view.read(app).shell.overlays().has_modal(app)));
    let minimize = cx
        .debug_bounds("hik-close-action-dialog-minimize")
        .unwrap()
        .center();
    cx.simulate_click(minimize, Default::default());
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.preferences.snapshot().close_action),
        CloseAction::Ask
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn close_action_remembers_quit_and_closes_without_prompting_again(cx: &mut TestAppContext) {
    use preferences::CloseAction;

    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let quits = view.read_with(cx, |v, _| v.quit_requests.clone());
    draw(cx);

    cx.update(|w, app| assert!(!Lifecycle::should_close(w, app)));
    draw(cx);
    let quit = cx
        .debug_bounds("hik-close-action-dialog-quit")
        .unwrap()
        .center();
    cx.simulate_click(quit, Default::default());
    cx.run_until_parked();
    draw(cx);
    cx.update(|_, app| {
        let v = view.read(app);
        assert_eq!(v.preferences.snapshot().close_action, CloseAction::Quit);
        assert_eq!(v.close_select.read(app).selected().unwrap().value, "quit");
        assert!(!v.shell.overlays().has_modal(app));
    });
    assert_eq!(quits.get(), 1);

    // Subsequent close (including inside a Session borrow) quits via Lifecycle without asking.
    cx.update(|w, app| {
        view.update(app, |_, cx| {
            assert!(!Lifecycle::should_close(w, cx));
        });
    });
    cx.run_until_parked();
    draw(cx);
    cx.update(|_, app| assert!(!view.read(app).shell.overlays().has_modal(app)));
    assert_eq!(quits.get(), 2);
}

#[cfg(all(debug_assertions, any(windows, target_os = "macos")))]
#[gpui::test]
fn compact_movie_reveals_hik_actions_above_the_transport(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|w, app| {
            w.draw(app).clear(app);
            w.simulate_next_frame(app);
        });
        cx.run_until_parked();
    };
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Player;
            v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(image::RgbaImage::new(16, 9))
            ])));
            v.watch.state.paused = true;
            v.watch.state.duration = 120.;
            v.watch.state.seekable = true;
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        });
    });
    cx.simulate_resize(COMPACT_SIZE);
    draw(cx);
    assert!(cx.debug_bounds("play-pause").is_none());
    assert!(cx.debug_bounds("back-ten").is_none());
    assert!(cx.debug_bounds("ahead-thirty").is_none());
    let play = cx.debug_bounds("lower-play").unwrap();
    let video_center = gpui::point(COMPACT_SIZE.width / 2., COMPACT_SIZE.height / 2.);
    cx.simulate_mouse_move(video_center, None, Default::default());
    draw(cx);
    let pin = cx.debug_bounds("btnWinPin").unwrap();
    let expand = cx.debug_bounds("btnWinCompact").unwrap();
    let close = cx.debug_bounds("win-close").unwrap();
    assert!(pin.right() <= expand.left() && expand.right() <= close.left());
    assert!(pin.left() >= COMPACT_SIZE.width - px(144.) && close.bottom() <= px(48.));
    assert!(close.bottom() < play.top());
    if cx.update(|w, _| w.is_minimizable()) {
        let min = cx.debug_bounds("win-min").unwrap();
        assert!(expand.right() <= min.left() && min.right() <= close.left());
    }
    cx.simulate_click(close.center(), Default::default());
    draw(cx);
    cx.update(|_, app| assert!(view.read(app).shell.overlays().has_modal(app)));
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_move(gpui::point(px(-1.), px(20.)), None, Default::default());
    draw(cx);
    assert!(cx.debug_bounds("win-close").is_none());
    cx.simulate_keystrokes("f6");
    draw(cx);
    assert!(cx.debug_bounds("win-close").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("win-close").is_none());
    cx.update(|_, app| assert!(view.read(app).page == PageId::Player));
    cx.simulate_keystrokes("f6");
    draw(cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_resize(gpui::size(px(1024.), px(720.)));
    draw(cx);
    cx.update(|_, app| {
        let v = view.read(app);
        assert!(!v.shell.is_compact() && v.page == PageId::Player);
    });
}

#[cfg(all(debug_assertions, any(windows, target_os = "macos")))]
#[gpui::test]
fn compact_mode_always_shows_player_and_restores_browsing_page(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|w, app| {
            w.draw(app).clear(app);
            w.simulate_next_frame(app);
        });
        cx.run_until_parked();
    };
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Library;
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        });
    });
    cx.simulate_resize(COMPACT_SIZE);
    draw(cx);
    // Compact mode from Library with nothing playing renders the idle mini-player text,
    // without a Browse Library button or aspect-lock button.
    assert!(cx.debug_bounds("player-empty").is_some());
    assert!(cx.debug_bounds("no-playback").is_some());
    assert!(cx.debug_bounds("player-library").is_none());
    assert!(cx.debug_bounds("btnWinAspect").is_none());

    // Expanding returns cleanly to Library without losing page state.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        });
    });
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    cx.update(|_, app| {
        let v = view.read(app);
        assert!(!v.shell.is_compact() && v.page == PageId::Library);
    });

    // Entering compact mode from Library while a frame is loaded shows the active player.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(image::RgbaImage::new(16, 9))
            ])));
            v.watch.state.paused = true;
            v.watch.state.duration = 120.;
            v.watch.state.seekable = true;
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        });
    });
    cx.simulate_resize(COMPACT_SIZE);
    draw(cx);
    assert!(cx.debug_bounds("cinema-player").is_some());
    assert!(cx.debug_bounds("lower-play").is_some());
    assert!(cx.debug_bounds("play-pause").is_none());
    assert!(cx.debug_bounds("player-empty").is_none());
}

// This separate executable is never linked into a shipping build. Use the
// project fixture and a real desktop renderer to inspect the composed scenes.
#[cfg(windows)]
#[test]
#[ignore = "requires a Windows desktop, scripts/mock_jellyfin.py and the staged native player"]
fn native_review() {
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/review");
    std::fs::create_dir_all(&out).unwrap();
    if std::env::var_os("FINSEERR_REVIEW_RELAUNCH").is_some() {
        assert!(preferences::Profile::load().unwrap().is_none());
        return;
    }
    let profile_dir = out.join(format!("profile-{}", uuid::Uuid::new_v4()));
    let root = profile_dir.clone();
    let placement = Lifecycle::open(&root.join(ID.product)).unwrap();

    HikApp::new(ID, TITLE)
        .run(move |app, cx| {
            app.open_window(cx, WindowSpec::desktop(TITLE), move |w, cx| {
                placement.attach(w, cx, || Ok(()));
                platform::register_main_window(w);
                cx.new(|cx| {
                    let v = Session::new(w, cx);
                    let timer = cx.background_executor().clone();
                    cx.spawn_in(w, async move |this, cx| {
                        let mut stage = 0;
                        for _ in 0..185 {
                            timer.timer(Duration::from_millis(350)).await;
                            if stage == 16 {
                                use std::os::windows::process::CommandExt;
                                let path = root.clone();
                                let status = timer
                                    .spawn(async move {
                                        std::process::Command::new(std::env::current_exe().unwrap())
                                            .args(["--ignored", "--exact", "tests::native_review"])
                                            .env("FINSEERR_REVIEW_RELAUNCH", "1")
                                            .env("LOCALAPPDATA", path)
                                            .creation_flags(0x08000000) // CREATE_NO_WINDOW
                                            .status()
                                            .unwrap()
                                    })
                                    .await;
                                assert!(status.success());
                            }
                            let done = cx
                                .update(|w, cx| {
                                    // Exercise HIK's real reveal path without moving the OS pointer.
                                    if stage == 11 {
                                        w.simulate_mouse_move(gpui::point(px(132.), px(108.)), cx);
                                    } else if stage == 13 {
                                        w.simulate_mouse_move(gpui::point(px(-1.), px(108.)), cx);
                                    }
                                    this.update(cx, |v, cx| review_step(&mut stage, &out, v, w, cx))
                                })
                                .unwrap()
                                .unwrap();
                            if done {
                                cx.update(|_, cx| {
                                    let _ = Lifecycle::request_quit(cx);
                                })
                                .unwrap();
                                return;
                            }
                        }
                        panic!("Timed out waiting for native review stage {stage}");
                    })
                    .detach();
                    v
                })
            })?;
            cx.activate(true);
            Ok(())
        })
        .unwrap();
    std::fs::remove_dir_all(profile_dir).unwrap();
}

#[cfg(windows)]
pub(crate) fn save_review_image(window: &Window, path: std::path::PathBuf) {
    let frame = window.render_to_image().unwrap();
    let size = frame.size();
    let mut rgba = frame.into_bytes();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    image::save_buffer(
        path,
        &rgba,
        size.width.0 as u32,
        size.height.0 as u32,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

#[cfg(windows)]
fn review_step(
    stage: &mut usize,
    out: &std::path::Path,
    v: &mut Session,
    w: &mut Window,
    cx: &mut Context<Session>,
) -> bool {
    if v.busy {
        return false;
    }
    let capture = |label: &str| {
        if std::env::var_os("FINSEERR_REVIEW_IMAGES").is_none() {
            return;
        }
        crate::tests::save_review_image(w, out.join(format!("{label}.png")))
    };
    let sign_in =
        |v: &mut Session, url: &str, pw: &str, w: &mut Window, cx: &mut Context<Session>| {
            for (entity, value) in [(&v.form.address, url), (&v.form.username, "test")] {
                entity.update(cx, |s, cx| s.set_text(value, cx));
            }
            v.form.password.update(cx, |s, cx| s.set_text(pw, cx));
            v.connect(false, w, cx);
            assert!(v.form.password.read(cx).text().is_empty());
        };
    const URL: &str = "http://127.0.0.1:18954";
    match *stage {
        0 => {
            capture("connection");
            sign_in(v, URL, "invalid", w, cx);
        }
        1 => {
            assert!(v.error.is_some());
            capture("retry");
            sign_in(v, URL, "test", w, cx);
        }
        2 => {
            assert!(v.page == PageId::Library, "{:?}", v.error);
            v.go(PageId::Connect, cx);
            sign_in(v, &format!("{URL}/second"), "test", w, cx);
        }
        3 => {
            assert_eq!(v.library.servers().len(), 2);
        }
        4 => {
            if !v.sources_open() {
                capture("library");
                v.show_sources(6, w, cx);
            }
            // Slim library rows load playback sources asynchronously. Exercise
            // the same ready state the Play action requires.
            if v.library.source(0, 0).is_none() {
                return false;
            }
            v.start(0, 0, w, cx);
        }
        5 => {
            assert!(
                v.error
                    .as_deref()
                    .is_some_and(|e| e.contains("Direct Play"))
            );
            assert!(v.sources_open() && v.displayed_page() == PageId::Library);
            v.close_sources(w, cx);
            v.show_sources(0, w, cx);
        }
        6 => {
            assert!(v.sources_open());
            if v.library.source(0, 0).is_none() || v.library.source(1, 0).is_none() {
                return false;
            }
        }
        7 => {
            capture("sources");
            assert!(v.watch.redacted_stats().is_none());
            v.edit_preferences(|s| s.logging_enabled = true, cx);
            v.choose_source(0, 0, w, cx);
            assert!(v.sources_open());
            v.start_screening(0, 0, true, w, cx);
        }
        8 => {
            assert!(v.page == PageId::Player, "{:?}", v.error);
            if v.watch.image.is_none() || !v.watch.feature_started() {
                return false;
            }
            if w.is_fullscreen() {
                w.toggle_fullscreen();
            }
            capture("playing");
            let report = v
                .watch
                .redacted_stats()
                .expect("diagnostic sample during native playback");
            assert!(report.contains("Direct Play"), "missing source information");
            assert!(
                !report.contains("127.0.0.1")
                    && !report.contains("http")
                    && !report.contains("After Midnight")
            );
            v.edit_preferences(|s| s.logging_enabled = false, cx);
            assert_eq!(v.discovery.nav.read(cx).selected(), "player");
            v.discovery.nav.update(cx, |nav, cx| {
                nav.set_selected("tickets", cx);
                cx.emit(SegmentedChanged {
                    id: "tickets".into(),
                });
            });
        }
        9 => {
            assert!(v.page == PageId::Tickets && v.watch.state.paused && v.watch.image.is_some());
            assert!(v.watch.redacted_stats().is_none());
            v.watch.engine.as_ref().unwrap().seek(15.);
            v.discovery.nav.update(cx, |nav, cx| {
                nav.set_selected("player", cx);
                cx.emit(SegmentedChanged {
                    id: "player".into(),
                });
            });
        }
        10 => {
            assert!(v.page == PageId::Player && v.watch.state.paused);
            if (v.watch.state.position - 15.).abs() > 0.2 {
                return false;
            }
            capture("paused");
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        }
        11 => {
            if !v.shell.is_compact() {
                return false;
            }
        }
        12 => {
            capture("compact");
            v.locked = true;
            assert!(!v.shell.is_pinned());
            assert!(v.dispatch_shell_action(ShellAction::Pin, w, cx));
            v.watch.engine.as_ref().unwrap().toggle();
        }
        13 => {
            if v.watch.state.position <= 20. {
                return false;
            }
            assert!(v.shell.is_pinned());
            assert!(v.error.is_none());
            capture("compact-rest");
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        }
        14 => {
            if v.shell.is_compact() {
                return false;
            }
            assert!(!v.shell.is_pinned());
            assert!(!v.watch.state.paused);
            v.hide_to_tray(w, cx);
            assert!(hik_gpui::backend::system::resident(cx));
        }
        15 => {
            if !v.watch.state.paused {
                return false;
            }
        }
        16 => {}
        17 => {
            if !w.is_visible() || hik_gpui::backend::system::resident(cx) {
                return false;
            }
            assert!(v.watch.state.paused);
            v.back_to_library(w, cx);
            // Check the selected copy before the first pointer event in the
            // newly restored gallery can change which title is highlighted.
            let movie = v.library.source(0, 0).unwrap().1;
            assert_eq!(movie.title, "The Last Tram");
            assert!(movie.resume >= 15.);
        }
        18 => {
            assert!(v.page == PageId::Library);
            capture("return");
            assert!(!v.preferences.snapshot().sidebar_collapsed);
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        }
        19 => {
            if !v.preferences.snapshot().sidebar_collapsed {
                return false;
            }
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        }
        20 => {
            if v.preferences.snapshot().sidebar_collapsed {
                return false;
            }
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        }
        21 => {
            capture("playback-settings");
            v.shell.overlays().dismiss(w, cx);
        }
        22..=50 => v.review_details(*stage, w, cx, out),
        51..=60 | 69..=83 => {
            if !v.review_discovery(*stage, w, cx) {
                return false;
            }
        }
        61..=64 => {
            if !v.review_scrolling(*stage, w, cx) {
                return false;
            }
        }
        65..=68 => {
            if !v.review_library_search(*stage, w, cx) {
                return false;
            }
        }
        84 => {
            platform::hide(w, cx).unwrap();
            assert!(hik_gpui::backend::system::resident(cx));
            return true;
        }
        _ => unreachable!(),
    }
    *stage += 1;
    cx.notify();
    false
}

#[cfg(all(target_os = "macos", debug_assertions))]
#[gpui::test]
fn mac_title_bar_mark_follows_appearance_and_window_size(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    assert!(cx.debug_bounds("mac-title-bar-mark").is_none());
    for enabled in [true, false] {
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
            });
        });
        draw(cx);
        let tab = cx.debug_bounds("settings-cat-appearance").unwrap().center();
        cx.simulate_click(tab, Default::default());
        draw(cx);
        let toggle = cx.debug_bounds("mac-title-bar-icon").unwrap().center();
        cx.simulate_click(toggle, Default::default());
        draw(cx);
        assert!(cx.debug_bounds("mac-title-bar-mark").is_none());
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.preferences.snapshot().mac_title_bar_icon),
            enabled
        );
        for width in [719., 720., 1100.] {
            cx.simulate_resize(gpui::size(px(width), px(760.)));
            draw(cx);
            assert_eq!(
                cx.debug_bounds("mac-title-bar-mark").is_some(),
                enabled && width >= 720.
            );
        }
    }
}

#[gpui::test]
fn quit_action_and_mac_cmd_q_trigger_guarded_quit_across_focus_contexts(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|_, app| {
        #[cfg(not(target_os = "macos"))]
        {
            assert!(app.get_menus().is_none());
            install_mac_menus(app);
        }
        assert!(app.is_action_available(&Quit));
        let menus = app.get_menus().expect("native app menu installed");
        let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(names, [TITLE, "File", "Edit", "View", "Window", "Help"]);
        let has_action = |menu: &gpui::Menu, label: &str| {
            menu.items.iter().any(|item| {
                matches!(
                    item,
                    gpui::MenuItem::Action { name, .. } if name.as_ref() == label
                )
            })
        };
        for label in [
            "Settings…",
            "Hide FinSeerr",
            "Hide Others",
            "Show All",
            "Quit FinSeerr",
        ] {
            assert!(
                has_action(&menus[0], label),
                "missing app menu item {label}"
            );
        }
        assert!(menus[0].items.iter().any(|item| matches!(
            item,
            gpui::MenuItem::SystemMenu(os)
                if os.name.as_ref() == "Services"
                    && matches!(os.menu_type, gpui::SystemMenuType::Services)
        )));
        assert!(has_action(&menus[1], "Close Window"));
        for label in ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"] {
            assert!(has_action(&menus[2], label), "missing Edit item {label}");
        }
        for label in [
            "Quick Search…",
            "Toggle Sidebar",
            "Reload Page",
            "Back",
            "Forward",
            "Toggle Compact Mode",
            "Toggle Full Screen",
        ] {
            assert!(has_action(&menus[3], label), "missing View item {label}");
        }
        for label in ["Minimize", "Zoom", "Bring All to Front"] {
            assert!(has_action(&menus[4], label), "missing Window item {label}");
        }
        assert!(has_action(&menus[5], "Keyboard Shortcuts"));
    });
    let quits = view.read_with(cx, |v, _| v.quit_requests.clone());

    // 1) Cmd+Q while focus is inside the password input triggers guarded quit without typing 'q'.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.form.password.update(cx, |p, cx| p.set_text("secret", cx));
            let handle = v.form.password.focus_handle(cx);
            w.focus(&handle, cx);
        });
    });
    draw(cx);
    cx.simulate_keystrokes("cmd-q");
    cx.run_until_parked();
    assert_eq!(quits.get(), 1);
    view.read_with(cx, |v, app| {
        assert!(v.ready_to_quit);
        assert_eq!(v.form.password.read(app).text(), "secret");
    });

    // 2) Cmd+Q while focus is inside a live HikTextInput routes through guarded quit (and surfaces flush failure).
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.ready_to_quit = false;
            v.quitting = false;
            v.quitting_flag.set(false);
            v.fail_quit_flush_for_test = true;
            v.go(PageId::Library, cx);
            w.focus(&v.library.search.focus_handle(cx), cx);
        });
    });
    draw(cx);
    cx.update(|w, _| {
        assert!(
            w.context_stack()
                .iter()
                .any(|ctx| ctx.contains("HikTextInput"))
        );
    });
    cx.simulate_keystrokes("cmd-q");
    cx.run_until_parked();
    assert_eq!(quits.get(), 2);
    view.read_with(cx, |v, app| {
        assert!(!v.ready_to_quit);
        assert!(v.library.search.read(app).text().is_empty());
        assert!(
            v.error
                .as_deref()
                .is_some_and(|e| e.contains("Could not save your preferences before quitting."))
        );
    });

    // 3) Cmd+Q while a modal overlay (Settings) is open still triggers guarded quit.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.fail_quit_flush_for_test = false;
            v.error = None;
            assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
        });
    });
    draw(cx);
    assert!(view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));
    cx.simulate_keystrokes("cmd-q");
    cx.run_until_parked();
    assert_eq!(quits.get(), 3);
    assert!(view.read_with(cx, |v, _| v.ready_to_quit));

    // 4) Direct menu-bar dispatch of `Quit` routes through `QuitTarget` -> `Session::finish_quit_request`.
    cx.update(|_, app| {
        view.update(app, |v, _| {
            v.ready_to_quit = false;
            v.quitting = false;
            v.quitting_flag.set(false);
        });
    });
    (**cx).update(|app| app.dispatch_action(&Quit));
    cx.run_until_parked();
    assert_eq!(quits.get(), 4);
    assert!(view.read_with(cx, |v, _| v.ready_to_quit));
}

#[gpui::test]
fn mac_menu_commands_cover_window_view_edit_and_close_policy(cx: &mut TestAppContext) {
    use hik_gpui::widgets::text_input as text_keys;
    use preferences::CloseAction;

    let (view, cx) = setup(cx);
    let draw = |cx: &mut VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    #[cfg(not(target_os = "macos"))]
    cx.update(|_, app| install_mac_menus(app));
    let counts = view.read_with(cx, |v, _| v.mac_commands.clone());
    let quits = view.read_with(cx, |v, _| v.quit_requests.clone());
    let hides = Rc::new(Cell::new(0usize));
    let hide_count = hides.clone();
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.hide_override = Some(Rc::new(move |_, _| {
                hide_count.set(hide_count.get() + 1);
                Ok(())
            }));
            v.form.password.update(cx, |p, cx| p.set_text("secret", cx));
            let handle = v.form.password.focus_handle(cx);
            w.focus(&handle, cx);
        });
    });
    draw(cx);

    // 1) Cmd+W respects CloseAction::AskOnce while focused in PasswordField without leaking 'w'.
    cx.simulate_keystrokes("cmd-w");
    cx.run_until_parked();
    draw(cx);
    cx.update(|w, app| {
        let tree = w.debug_a11y_tree_json().unwrap();
        for label in ["Minimise", "Quit", "Cancel"] {
            assert!(tree.contains(label), "close dialog missing {label}");
        }
        assert_eq!(view.read(app).form.password.read(app).text(), "secret");
    });
    cx.simulate_keystrokes("escape");
    draw(cx);

    // CloseWindow honors CloseAction::Minimize and CloseAction::Quit.
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.edit_preferences(|s| s.close_action = CloseAction::Minimize, cx);
        });
    });
    cx.simulate_keystrokes("cmd-w");
    cx.run_until_parked();
    assert_eq!(hides.get(), 1);
    assert_eq!(quits.get(), 0);

    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.edit_preferences(|s| s.close_action = CloseAction::Quit, cx);
        });
    });
    (**cx).update(|app| app.dispatch_action(&CloseWindow));
    cx.run_until_parked();
    assert_eq!(quits.get(), 1);
    assert!(view.read_with(cx, |v, _| v.ready_to_quit));

    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.ready_to_quit = false;
            v.quitting = false;
            v.quitting_flag.set(false);
            v.edit_preferences(|s| s.close_action = CloseAction::AskOnce, cx);
            v.form.password.update(cx, |p, cx| p.set_text("secret", cx));
            let handle = v.form.password.focus_handle(cx);
            w.focus(&handle, cx);
        });
    });
    draw(cx);

    // 2) App/Window commands work across focused inputs without typing characters.
    cx.simulate_keystrokes("cmd-h");
    cx.simulate_keystrokes("cmd-alt-h");
    cx.simulate_keystrokes("cmd-m");
    cx.simulate_keystrokes("ctrl-cmd-f");
    cx.run_until_parked();
    assert_eq!(counts.get().hide, 1);
    assert_eq!(counts.get().hide_others, 1);
    assert_eq!(counts.get().minimize, 1);
    cx.update(|w, app| {
        assert!(platform::fullscreen(w));
        assert_eq!(view.read(app).form.password.read(app).text(), "secret");
    });

    // Fullscreen blocks Minimize and Zoom cleanly until exiting fullscreen.
    cx.simulate_keystrokes("cmd-m");
    (**cx).update(|app| app.dispatch_action(&Zoom));
    cx.run_until_parked();
    assert_eq!(counts.get().minimize, 1);
    assert_eq!(counts.get().zoom, 0);

    cx.simulate_keystrokes("ctrl-cmd-f");
    cx.run_until_parked();
    assert!(!cx.update(|w, _| platform::fullscreen(w)));

    (**cx).update(|app| {
        app.dispatch_action(&Zoom);
        app.dispatch_action(&ShowAll);
        app.dispatch_action(&BringAllToFront);
    });
    cx.run_until_parked();
    assert_eq!(counts.get().zoom, 1);
    assert_eq!(counts.get().show_all, 1);
    assert_eq!(counts.get().bring_all_to_front, 1);

    // 3) View & Help commands: navigation, sidebar, reload, settings, search, shortcuts, compact.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            v.go(PageId::Tickets, cx);
            w.focus(&v.shell.focus_handle(cx), cx);
        });
    });
    draw(cx);

    // Outside text inputs, Edit->Undo is unavailable so Showdown's Cmd+Z stays unblocked.
    cx.update(|w, app| {
        assert!(!w.is_action_available(&text_keys::Undo, app));
    });

    cx.simulate_keystrokes("cmd-[");
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Library));
    cx.simulate_keystrokes("cmd-]");
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Tickets));

    let sidebar_before = view.read_with(cx, |v, _| v.preferences.snapshot().sidebar_collapsed);
    cx.simulate_keystrokes("cmd-b");
    draw(cx);
    assert_ne!(
        view.read_with(cx, |v, _| v.preferences.snapshot().sidebar_collapsed),
        sidebar_before
    );
    cx.simulate_keystrokes("cmd-b");
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.preferences.snapshot().sidebar_collapsed),
        sidebar_before
    );

    cx.simulate_keystrokes("cmd-[");
    draw(cx);
    let epoch_before = view.read_with(cx, |v, _| v.epoch);
    cx.simulate_keystrokes("cmd-r");
    assert_eq!(view.read_with(cx, |v, _| v.epoch), epoch_before + 1);

    cx.simulate_keystrokes("cmd-,");
    draw(cx);
    assert!(view.read_with(cx, |v, app| v.settings.read(app).is_open()));
    cx.simulate_keystrokes("cmd-,");
    draw(cx);
    assert!(!view.read_with(cx, |v, app| v.settings.read(app).is_open()));

    cx.simulate_keystrokes("cmd-k");
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, app| v.shell.overlays().top(app)),
        Some(hik_gpui::foundation::overlay::OverlayKind::CommandPalette)
    );
    cx.simulate_keystrokes("cmd-k");
    draw(cx);
    assert!(!view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));

    (**cx).update(|app| app.dispatch_action(&ShowShortcuts));
    draw(cx);
    assert!(view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));

    // Compact mode works via Cmd+Shift+C and blocks Zoom & Fullscreen while compact.
    cx.simulate_keystrokes("cmd-shift-c");
    cx.simulate_resize(COMPACT_SIZE);
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.shell.is_compact()));
    (**cx).update(|app| app.dispatch_action(&Zoom));
    cx.simulate_keystrokes("ctrl-cmd-f");
    cx.run_until_parked();
    assert_eq!(counts.get().zoom, 1);
    assert!(!cx.update(|w, _| platform::fullscreen(w)));
    cx.simulate_keystrokes("cmd-shift-c");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.shell.is_compact()));

    // 4) Edit menu actions work in HikTextInput without double-pasting and never leak PasswordField.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.library.search.update(cx, |s, cx| s.set_text("hello", cx));
            w.focus(&v.library.search.focus_handle(cx), cx);
        });
    });
    draw(cx);
    cx.update(|w, app| {
        assert!(w.is_action_available(&text_keys::Undo, app));
        assert!(w.is_action_available(&text_keys::Copy, app));
    });
    cx.simulate_keystrokes("cmd-a cmd-c cmd-v");
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, app| v.library.search.read(app).text().to_owned()),
        "hello"
    );
    cx.simulate_input("!");
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, app| v.library.search.read(app).text().to_owned()),
        "hello!"
    );
    (**cx).update(|app| app.dispatch_action(&text_keys::Undo));
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, app| v.library.search.read(app).text().to_owned()),
        "hello"
    );
    (**cx).update(|app| app.dispatch_action(&text_keys::Redo));
    draw(cx);
    assert_eq!(
        view.read_with(cx, |v, app| v.library.search.read(app).text().to_owned()),
        "hello!"
    );

    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Connect, cx);
            v.form
                .password
                .update(cx, |p, cx| p.set_text("top-secret", cx));
            let handle = v.form.password.focus_handle(cx);
            w.focus(&handle, cx);
        });
    });
    draw(cx);
    cx.simulate_keystrokes("cmd-a cmd-c");
    draw(cx);
    assert_eq!(
        cx.update(|_, app| app.read_from_clipboard().and_then(|i| i.text())),
        Some("hello".into())
    );
}
