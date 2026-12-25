use super::{
    store::{AuthStore, restore_accounts},
    vault::{MemoryVault, Vault, VaultKey},
    *,
};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    sync::Arc,
    thread,
};

struct TempProfile(PathBuf);

#[gpui::test]
fn leaving_settings_during_login_does_not_lock_the_page(cx: &mut TestAppContext) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.connection_panel_changed(Some("jellyfin"), w, cx);
            v.run_jellyfin_connect(false, true, w, cx, || Err("Late error".into()));
            assert!(v.busy);
            v.connection_panel_changed(None, w, cx);
        })
    });
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert!(!v.busy && v.error.is_none()));
}

impl TempProfile {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("finseerr-auth-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mock_jellyfin(replies: Vec<(u16, Value)>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/base", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for (code, reply) in replies {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut connection);
            let mut length = 0usize;
            let mut head = String::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0u8; length];
            std::io::Read::read_exact(&mut reader, &mut body).unwrap();
            requests.push((head, serde_json::from_slice(&body).unwrap_or_default()));
            let text = reply.to_string();
            write!(
                connection,
                "HTTP/1.1 {code} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
        requests
    });
    (address, worker)
}

#[test]
fn os_vault_is_blocked_during_tests_and_keys_are_validated() {
    assert!(VaultKey::new("", "me").is_err());
    assert!(VaultKey::new("main", "../other").is_err());
    let key = VaultKey::new("main", "me").unwrap();
    assert_eq!(key.account_id(), "main:me");
    assert_eq!(key.windows_target(), "com.1ps3.finseerr:jellyfin:main:me");
    assert_eq!(key.macos_service(), "com.1ps3.finseerr");
    assert_eq!(key.macos_account(), "jellyfin:main:me");

    let mem = MemoryVault::new();
    assert!(mem.save_token(&key, "Alex", "").is_err());
    assert!(mem.save_token(&key, "Alex", "not a valid token!").is_err());
    mem.save_token(&key, "Alex", "valid-token-123").unwrap();
    assert_eq!(
        mem.load_token(&key).unwrap().as_deref(),
        Some("valid-token-123")
    );
    mem.delete_token(&key).unwrap();
    assert_eq!(mem.load_token(&key).unwrap(), None);

    #[cfg(windows)]
    {
        let os = vault::windows_vault::WindowsVault;
        assert_eq!(
            os.save_token(&key, "Alex", "tok").unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            os.load_token(&key).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            os.delete_token(&key).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[cfg(target_os = "macos")]
    {
        let os = vault::macos_vault::MacKeychainVault;
        assert_eq!(
            os.save_token(&key, "Alex", "tok").unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            os.load_token(&key).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            os.delete_token(&key).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}

#[test]
fn metadata_stores_addresses_and_account_ids_never_passwords_or_tokens() {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (address, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"me","Name":"Alex"}, "ServerId":"main", "AccessToken":"tok-secret-42"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
    ]);
    let server = Server::login(&address, "Alex", "my-raw-password-!@#").unwrap();
    worker.join().unwrap();

    let key = VaultKey::new(server.server_id(), server.user_id()).unwrap();
    vault
        .save_token(&key, server.username(), server.token())
        .unwrap();
    let mut store = AuthStore::open_at(Some(dir.path()), vault.clone());
    store.commit_saved_connection(&server).unwrap();

    let raw = fs::read_to_string(dir.path().join("jellyfin-accounts-v1.json")).unwrap();
    assert!(raw.contains(&address));
    assert!(raw.contains("\"server_id\": \"main\""));
    assert!(raw.contains("\"user_id\": \"me\""));
    assert!(!raw.contains("my-raw-password"));
    assert!(!raw.contains("tok-secret-42"));

    // Reopen from disk to confirm persistence across restart.
    let mut reopened = AuthStore::open_at(Some(dir.path()), vault);
    assert!(reopened.take_load_error().is_none());
    assert_eq!(reopened.remembered_addresses().len(), 1);
    assert_eq!(reopened.remembered_addresses()[0].address, address);
    assert_eq!(reopened.saved_accounts().len(), 1);
    assert!(reopened.is_session_saved(&server));

    // Reject files containing unknown secret fields like password or token.
    fs::write(
        dir.path().join("jellyfin-accounts-v1.json"),
        r#"{"version":1,"addresses":[],"accounts":[],"password":"bad"}"#,
    )
    .unwrap();
    let mut rejected = AuthStore::open_at(Some(dir.path()), Arc::new(MemoryVault::new()));
    assert!(rejected.take_load_error().is_some());
    assert!(rejected.remembered_addresses().is_empty());
    assert!(rejected.saved_accounts().is_empty());
}

#[test]
fn restore_verifies_server_identity_first_and_distinguishes_revoked_from_unavailable() {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (address, worker) = mock_jellyfin(vec![
        // 1. Server login to seed metadata
        (
            200,
            json!({"User":{"Id":"me","Name":"Alex"}, "ServerId":"main", "AccessToken":"tok-valid"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
        // 2. Restore with wrong server ID -> must NOT send token
        (200, json!({"Id":"different","ServerName":"Stranger"})),
        // 3. Restore with valid server + valid user
        (200, json!({"Id":"main","ServerName":"Home Updated"})),
        (200, json!({"Id":"me","Name":"Alex","ServerId":"main"})),
        // 4. Restore with revoked 401 -> deletes token from vault
        (200, json!({"Id":"main","ServerName":"Home Updated"})),
        (401, json!({})),
    ]);
    let server = Server::login(&address, "Alex", "pw").unwrap();
    let key = VaultKey::new(server.server_id(), server.user_id()).unwrap();
    vault.save_token(&key, "Alex", server.token()).unwrap();

    let mut store = AuthStore::open_at(Some(dir.path()), vault.clone());
    store.commit_saved_connection(&server).unwrap();
    let saved = store.saved_accounts().to_vec();

    // Wrong server ID: unavailable, token kept in vault and never sent on wire.
    let mismatch = restore_accounts(saved.clone(), vault.clone());
    assert!(mismatch.connected.is_empty());
    assert!(mismatch.revoked.is_empty());
    assert_eq!(mismatch.unavailable.len(), 1);
    assert_eq!(vault.get_raw(&key).as_deref(), Some("tok-valid"));

    // Valid restore: connects with matching DeviceId and refreshes server name.
    let ok = restore_accounts(saved.clone(), vault.clone());
    assert_eq!(ok.connected.len(), 1);
    assert_eq!(ok.connected[0].name, "Home Updated");
    assert_eq!(ok.connected[0].device_id(), server.device_id());
    assert!(store.is_session_saved(&ok.connected[0]));
    store.refresh_restored(&ok.connected[0]);
    assert_eq!(store.saved_accounts()[0].server_name, "Home Updated");

    // Revoked token (401): pruned from vault & saved accounts, address still remembered.
    let mut revoked = restore_accounts(saved.clone(), vault.clone());
    assert_eq!(vault.len(), 1, "background restore must be read-only");
    store::clear_rejected(&mut revoked, &saved, vault.as_ref());
    assert!(revoked.connected.is_empty());
    assert_eq!(revoked.revoked, vec!["main:me".to_string()]);
    assert_eq!(vault.len(), 0);
    store.prune_revoked(&revoked.revoked);
    assert!(store.saved_accounts().is_empty());
    assert_eq!(store.remembered_addresses().len(), 1);

    // Corrupt token in vault is deleted and pruned without network traffic.
    vault.insert_raw(key.clone(), "corrupt token with spaces!".into());
    let mut corrupt = restore_accounts(saved.clone(), vault.clone());
    store::clear_rejected(&mut corrupt, &saved, vault.as_ref());
    assert_eq!(corrupt.revoked, vec!["main:me".to_string()]);
    assert_eq!(vault.len(), 0);

    let requests = worker.join().unwrap();
    assert!(requests[2].0.starts_with("GET /base/System/Info/Public "));
    assert!(!requests[2].0.contains("tok-valid"));
    assert!(requests[4].0.starts_with("GET /base/Users/Me "));
    assert!(requests[4].0.contains("tok-valid"));
    assert!(
        requests[4]
            .0
            .contains(&format!("DeviceId=\"{}\"", server.device_id()))
    );
}

#[test]
fn cancelled_relogin_restores_prior_token_and_failed_delete_keeps_it() {
    let vault = MemoryVault::new();
    let (address, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"me","Name":"Alex"},"ServerId":"main","AccessToken":"tok-new"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
    ]);
    let server = Server::login(&address, "Alex", "pw").unwrap();
    worker.join().unwrap();
    let key = VaultKey::new("main", "me").unwrap();
    vault.save_token(&key, "Alex", "tok-prior").unwrap();
    for save in [true, false] {
        let change = TokenChange::apply(&vault, &server, save, true)
            .unwrap()
            .unwrap();
        let stored = vault
            .get_raw(&key)
            .map(|raw| vault::decode_jellyfin_secret(&raw).unwrap());
        assert_eq!(
            stored,
            save.then(|| (Some(address.clone()), "tok-new".to_owned()))
        );
        change.rollback(&vault).unwrap();
        assert_eq!(vault.get_raw(&key).as_deref(), Some("tok-prior"));
    }
    vault.set_fail_deletes(true);
    assert!(TokenChange::apply(&vault, &server, false, true).is_err());
    assert_eq!(vault.get_raw(&key).as_deref(), Some("tok-prior"));
}

#[test]
fn logout_filter_targets_only_unsaved_sessions() {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (address, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"saved","Name":"Sam"}, "ServerId":"s1", "AccessToken":"tok-saved"}),
        ),
        (200, json!({"Id":"s1","ServerName":"Home"})),
        (
            200,
            json!({"User":{"Id":"temp","Name":"Guest"}, "ServerId":"s1", "AccessToken":"tok-temp"}),
        ),
        (200, json!({"Id":"s1","ServerName":"Home"})),
    ]);
    let saved_server = Server::login(&address, "Sam", "pw1").unwrap();
    let unsaved_server = Server::login(&address, "Guest", "pw2").unwrap();
    worker.join().unwrap();

    let key = VaultKey::new(saved_server.server_id(), saved_server.user_id()).unwrap();
    vault.save_token(&key, "Sam", saved_server.token()).unwrap();
    let mut store = AuthStore::open_at(Some(dir.path()), vault.clone());
    store.commit_saved_connection(&saved_server).unwrap();
    store.commit_unsaved_connection(&unsaved_server).unwrap();

    assert!(store.is_session_saved(&saved_server));
    assert!(!store.is_session_saved(&unsaved_server));

    // After forgetting the saved account, both sessions become unsaved for logout.
    vault.delete_token(&key).unwrap();
    store
        .remove_accounts_metadata(std::slice::from_ref(&saved_server.id))
        .unwrap();
    assert!(!store.is_session_saved(&saved_server));
    assert!(!store.is_session_saved(&unsaved_server));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn connect_stay_signed_in_restores_on_startup_and_forgets_cleanly(cx: &mut TestAppContext) {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (address, worker) = mock_jellyfin(vec![
        // Initial password sign-in with Stay signed in checked
        (
            200,
            json!({"User":{"Id":"me","Name":"Alex"}, "ServerId":"main", "AccessToken":"tok-persist-9"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
        // Initial library load (Items + Resume)
        (200, json!({"Items":[]})),
        (200, json!({"Items":[]})),
        // Startup restore verification (System/Info/Public + Users/Me)
        (200, json!({"Id":"main","ServerName":"Home"})),
        (200, json!({"Id":"me","Name":"Alex","ServerId":"main"})),
        // Restored library load (Items + Resume)
        (200, json!({"Items":[]})),
        (200, json!({"Items":[]})),
        // Second unsaved account added in the same session
        (
            200,
            json!({"User":{"Id":"guest","Name":"Guest"}, "ServerId":"main", "AccessToken":"tok-temp-1"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
        // Combined library reload (2 servers x Items + Resume)
        (200, json!({"Items":[]})),
        (200, json!({"Items":[]})),
        (200, json!({"Items":[]})),
        (200, json!({"Items":[]})),
        // Quit must log out ONLY the unsaved guest session (never tok-persist-9)
        (200, json!({})),
    ]);

    let settle = |vcx: &mut VisualTestContext| {
        for _ in 0..5 {
            vcx.run_until_parked();
            vcx.update(|w, app| w.draw(app).clear(app));
        }
    };

    // 1. Sign in with opt-in Stay signed in checked on the Connect screen.
    {
        let (view, vcx) = crate::tests::setup(cx);
        vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let initial_store = AuthStore::open_at(Some(dir.path()), vault.clone());
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.reset_auth_for_test(initial_store, w, cx);
                assert!(!v.form.stay_signed_in(cx));
            });
        });
        settle(vcx);

        let checkbox = vcx.debug_bounds("stay-signed-in").unwrap().center();
        vcx.simulate_click(checkbox, Default::default());
        settle(vcx);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.form.stay_signed_in(cx));
                v.form.address.update(cx, |f, cx| f.set_text(&address, cx));
                v.form.username.update(cx, |f, cx| f.set_text("Alex", cx));
                v.form
                    .password
                    .update(cx, |f, cx| f.set_text("disposable-pw", cx));
                v.connect(false, w, cx);
                assert!(v.form.password.read(cx).text().is_empty());
            });
        });
        settle(vcx);

        view.read_with(vcx, |v, _| {
            assert!(v.page == PageId::Library);
            assert_eq!(v.library.servers().len(), 1);
            assert!(v.auth.is_session_saved(&v.library.servers()[0]));
            assert!(v.auth.unsaved_servers(v.library.servers()).is_empty());
        });
        let key = VaultKey::new("main", "me").unwrap();
        let stored = vault::decode_jellyfin_secret(&vault.get_raw(&key).unwrap()).unwrap();
        assert_eq!(stored, (Some(address.clone()), "tok-persist-9".to_owned()));
        vcx.update(|w, _| w.remove_window());
    }
    cx.run_until_parked();

    // 2. Simulate a fresh launch: startup restores the saved session automatically,
    //    adds an unsaved session, verifies Settings rows, and quits logging out ONLY unsaved.
    {
        let restarted_store = AuthStore::open_at(Some(dir.path()), vault.clone());
        assert_eq!(restarted_store.saved_accounts().len(), 1);
        let (view, vcx) = crate::tests::setup(cx);
        vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.reset_auth_for_test(restarted_store, w, cx);
            });
        });
        settle(vcx);

        view.read_with(vcx, |v, _| {
            assert!(v.page == PageId::Library);
            assert!(!v.auth.restoring);
            assert_eq!(v.library.servers().len(), 1);
            assert!(v.auth.is_session_saved(&v.library.servers()[0]));
        });

        // Add a second session WITHOUT Stay signed in.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Connect, cx);
                assert!(!v.form.stay_signed_in(cx));
                v.form.address.update(cx, |f, cx| f.set_text(&address, cx));
                v.form.username.update(cx, |f, cx| f.set_text("Guest", cx));
                v.form
                    .password
                    .update(cx, |f, cx| f.set_text("guest-pw", cx));
                v.connect(false, w, cx);
            });
        });
        settle(vcx);

        view.read_with(vcx, |v, _| {
            assert_eq!(v.library.servers().len(), 2);
            let unsaved = v.auth.unsaved_servers(v.library.servers());
            assert_eq!(unsaved.len(), 1);
            assert_eq!(unsaved[0].id, "main:guest");
        });

        // Open Settings -> Jellyfin and verify controls are mounted and default off.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
            });
        });
        settle(vcx);
        vcx.update(|_, app| HikUiState::set_reduced_motion(app, true));
        let tab = vcx.debug_bounds("settings-cat-jellyfin").unwrap().center();
        vcx.simulate_click(tab, Default::default());
        settle(vcx);
        assert!(vcx.debug_bounds("jf-stay-signed-in").is_some());
        assert!(vcx.debug_bounds("forget-jellyfin-saved").is_none());
        assert!(vcx.debug_bounds("forget-jellyfin-address").is_none());
        let body = vcx.debug_bounds("settings-body").unwrap().center();
        vcx.simulate_event(gpui::ScrollEvent {
            position: body,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
            ..Default::default()
        });
        settle(vcx);
        let disclosure = vcx.debug_bounds("jf-saved-credentials").unwrap().center();
        vcx.simulate_click(disclosure, Default::default());
        settle(vcx);
        assert!(vcx.debug_bounds("forget-jellyfin-saved").is_some());
        assert!(vcx.debug_bounds("forget-jellyfin-address").is_some());

        // Vault delete failure must preserve metadata so no secret is orphaned.
        vault.set_fail_deletes(true);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.forget_saved_account("main:me".into(), true, w, cx);
            });
        });
        settle(vcx);
        assert_eq!(vault.len(), 1);
        view.read_with(vcx, |v, _| {
            assert_eq!(v.auth.store.saved_accounts().len(), 1);
        });
        vault.set_fail_deletes(false);

        // Quit logs out ONLY the unsaved guest session, keeping Alex's saved token alive.
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                assert!(!v.prepare_quit(cx));
            });
        });
        settle(vcx);
        vcx.update(|w, _| w.remove_window());
    }
    cx.run_until_parked();

    // 3. Verify forget controls remove vault token & remembered address cleanly.
    {
        let (view, vcx) = crate::tests::setup(cx);
        vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let store = AuthStore::open_at(Some(dir.path()), vault.clone());
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.auth.store = store;
                v.sync_jellyfin_settings(w, cx);
                cx.notify();
            });
        });
        settle(vcx);

        let forget_saved = vcx.debug_bounds("forget-saved-0").unwrap().center();
        vcx.simulate_click(forget_saved, Default::default());
        settle(vcx);
        assert_eq!(vault.len(), 0);
        view.read_with(vcx, |v, _| {
            assert!(v.auth.store.saved_accounts().is_empty());
            assert_eq!(v.auth.store.remembered_addresses().len(), 1);
        });

        let use_addr = vcx.debug_bounds("use-remembered-0").unwrap().center();
        vcx.simulate_click(use_addr, Default::default());
        settle(vcx);
        assert_eq!(
            view.read_with(vcx, |v, app| v.form.address.read(app).text().to_owned()),
            address
        );

        let forget_addr = vcx.debug_bounds("forget-remembered-0").unwrap().center();
        vcx.simulate_click(forget_addr, Default::default());
        settle(vcx);
        view.read_with(vcx, |v, app| {
            assert!(v.auth.store.remembered_addresses().is_empty());
            assert!(v.form.address.read(app).text().is_empty());
        });
    }

    let requests = worker.join().unwrap();
    assert_eq!(requests.len(), 15);
    assert!(requests[14].0.starts_with("POST /base/Sessions/Logout "));
    assert!(requests[14].0.contains("tok-temp-1"));
    assert!(!requests[14].0.contains("tok-persist-9"));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn vault_write_failure_keeps_connection_in_memory_and_warns(cx: &mut TestAppContext) {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    vault.set_fail_writes(true);
    let (address, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"me","Name":"Alex"}, "ServerId":"main", "AccessToken":"tok-fail-save"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
        (200, json!({"Items":[]})),
        (200, json!({"Items":[]})),
    ]);

    let (view, vcx) = crate::tests::setup(cx);
    vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let store = AuthStore::open_at(Some(dir.path()), vault.clone());
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.reset_auth_for_test(store, w, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|w, app| w.draw(app).clear(app));

    let checkbox = vcx.debug_bounds("stay-signed-in").unwrap().center();
    vcx.simulate_click(checkbox, Default::default());
    vcx.run_until_parked();
    vcx.update(|w, app| w.draw(app).clear(app));

    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.form.address.update(cx, |f, cx| f.set_text(&address, cx));
            v.form.username.update(cx, |f, cx| f.set_text("Alex", cx));
            v.form.password.update(cx, |f, cx| f.set_text("pw", cx));
            v.connect(false, w, cx);
        });
    });
    for _ in 0..5 {
        vcx.run_until_parked();
        vcx.update(|w, app| w.draw(app).clear(app));
    }

    view.read_with(vcx, |v, _| {
        assert!(v.page == PageId::Library);
        assert_eq!(v.library.servers().len(), 1);
        assert!(!v.auth.is_session_saved(&v.library.servers()[0]));
        assert_eq!(v.auth.store.remembered_addresses().len(), 1);
        assert!(v.auth.store.saved_accounts().is_empty());
        assert!(v.error.is_some());
    });
    assert_eq!(vault.len(), 0);
    worker.join().unwrap();
}

#[test]
fn local_file_vault_round_trip_permissions_and_symlink_safety() {
    let dir = TempProfile::new();
    let vault = vault::local_file_vault::LocalFileVault::new(Some(dir.path()));
    assert!(vault.supported());

    let jf = VaultKey::new("server-a", "user-1").unwrap();
    let seerr_payload = r#"[{"address":"https://seerr.example.com","user_id":1,"username":"alex","sid":"sid-123"}]"#;

    assert_eq!(vault.load_token(&jf).unwrap(), None);
    assert!(vault.save_token(&jf, "Alex", "not valid!").is_err());

    vault.save_token(&jf, "Alex", "tok-alpha-123").unwrap();
    vault
        .save_token(&VaultKey::Seerr, "Seerr", seerr_payload)
        .unwrap();
    assert_eq!(
        vault.load_token(&jf).unwrap().as_deref(),
        Some("tok-alpha-123")
    );
    assert_eq!(
        vault.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(seerr_payload)
    );

    let token_file = dir.path().join("sessions-v1.json");
    assert!(token_file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&token_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Update existing token and confirm persistence on a fresh instance.
    vault.save_token(&jf, "Alex", "tok-beta-456").unwrap();
    let reopened = vault::local_file_vault::LocalFileVault::new(Some(dir.path()));
    assert_eq!(
        reopened.load_token(&jf).unwrap().as_deref(),
        Some("tok-beta-456")
    );

    // Deleting all tokens removes the file completely.
    reopened.delete_token(&jf).unwrap();
    assert!(token_file.exists());
    reopened.delete_token(&VaultKey::Seerr).unwrap();
    assert!(!token_file.exists());
    assert_eq!(reopened.load_token(&jf).unwrap(), None);

    // Symlinked token file must be rejected on both load and save.
    #[cfg(unix)]
    {
        let target = dir.path().join("outside.json");
        fs::write(&target, "{}").unwrap();
        std::os::unix::fs::symlink(&target, &token_file).unwrap();
        assert!(reopened.load_token(&jf).is_err());
        assert!(reopened.save_token(&jf, "Alex", "tok-gamma-789").is_err());
    }

    // Corrupt token file must fail closed on save/delete instead of wiping existing keys.
    let corrupt_dir = TempProfile::new();
    let corrupt_vault = vault::local_file_vault::LocalFileVault::new(Some(corrupt_dir.path()));
    let corrupt_file = corrupt_dir.path().join("sessions-v1.json");
    fs::write(&corrupt_file, "{corrupt").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&corrupt_file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert!(corrupt_vault.save_token(&jf, "Alex", "tok-1").is_err());
    assert!(corrupt_vault.delete_token(&jf).is_err());
    assert_eq!(fs::read_to_string(&corrupt_file).unwrap(), "{corrupt");
}

#[test]
fn jellyfin_vault_origin_binding_rejects_tampered_address_without_network() {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let key = VaultKey::new("main", "me").unwrap();
    let encoded = vault::encode_jellyfin_secret("https://real.example.com", "tok-bound").unwrap();
    vault.save_token(&key, "Alex", &encoded).unwrap();
    let tampered = store::SavedAccount {
        server_id: "main".into(),
        user_id: "me".into(),
        device_id: "dev-1".into(),
        address: "http://127.0.0.1:1".into(),
        server_name: "Home".into(),
        username: "Alex".into(),
        nickname: String::new(),
    };
    let batch = restore_accounts(vec![tampered], vault.clone());
    assert!(batch.connected.is_empty());
    assert!(batch.revoked.is_empty());
    assert_eq!(batch.unavailable.len(), 1);
    assert!(batch.unavailable[0].1.contains("does not match"));
    assert_eq!(vault.len(), 1);
    drop(dir);
}

#[test]
fn legacy_raw_jellyfin_token_upgrades_to_origin_bound_on_restore() {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (address, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"me","Name":"Alex"}, "ServerId":"main", "AccessToken":"tok-legacy"}),
        ),
        (200, json!({"Id":"main","ServerName":"Home"})),
        (200, json!({"Id":"main","ServerName":"Home"})),
        (200, json!({"Id":"me","Name":"Alex","ServerId":"main"})),
    ]);
    let server = Server::login(&address, "Alex", "pw").unwrap();
    let key = VaultKey::new("main", "me").unwrap();
    // Seed legacy raw token format directly.
    vault.save_token(&key, "Alex", server.token()).unwrap();
    let mut store = AuthStore::open_at(Some(dir.path()), vault.clone());
    store.commit_saved_connection(&server).unwrap();

    let mut batch = restore_accounts(store.saved_accounts().to_vec(), vault.clone());
    assert_eq!(batch.connected.len(), 1);
    assert_eq!(batch.upgrade_tokens.len(), 1);
    // Background restore stays read-only until foreground accepts and upgrades.
    assert_eq!(vault.get_raw(&key).as_deref(), Some("tok-legacy"));

    store::upgrade_legacy_tokens(&mut batch, vault.as_ref());
    assert!(batch.upgrade_failed.is_empty());
    let upgraded = vault::decode_jellyfin_secret(&vault.get_raw(&key).unwrap()).unwrap();
    assert_eq!(upgraded, (Some(address.clone()), "tok-legacy".to_owned()));

    // Write failures during legacy token upgrade must be recorded and surfaced to the user.
    let fail_vault = Arc::new(MemoryVault::new());
    fail_vault.save_token(&key, "Alex", "tok-legacy").unwrap();
    fail_vault.set_fail_writes(true);
    let mut failed_batch = store::RestoreBatch {
        connected: Vec::new(),
        revoked: Vec::new(),
        clear_active_only: Vec::new(),
        expired_labels: Vec::new(),
        unavailable: Vec::new(),
        upgrade_tokens: vec![(
            key.clone(),
            "Alex @ Home".into(),
            vault::encode_jellyfin_secret(&address, "tok-legacy").unwrap(),
        )],
        upgrade_failed: Vec::new(),
    };
    store::upgrade_legacy_tokens(&mut failed_batch, fail_vault.as_ref());
    assert_eq!(failed_batch.upgrade_failed, vec!["Alex @ Home"]);
    let notice = super::format_restore_notice(&failed_batch).unwrap();
    assert!(notice.contains("Alex @ Home"));
    worker.join().unwrap();
}

#[test]
fn credential_migration_preserves_destination_on_rollback_and_cleans_source_on_commit() {
    let src = MemoryVault::new();
    let dst = MemoryVault::new();
    let k1 = VaultKey::new("srv1", "u1").unwrap();
    let k2 = VaultKey::new("srv2", "u2").unwrap();
    let s1 = vault::encode_jellyfin_secret("https://a.example", "tok-1").unwrap();
    let s2 = vault::encode_jellyfin_secret("https://b.example", "tok-2").unwrap();
    let pre_existing_dst = vault::encode_jellyfin_secret("https://old.example", "tok-old").unwrap();
    let stale_seerr = r#"[{"address":"https://stale.example","user_id":1,"username":"old","sid":"sid-stale"}]"#;

    src.save_token(&k1, "u1", &s1).unwrap();
    src.save_token(&k2, "u2", &s2).unwrap();
    dst.save_token(&k1, "u1", &pre_existing_dst).unwrap();
    dst.save_token(&VaultKey::Seerr, "Seerr", stale_seerr)
        .unwrap();

    let keys = [k1.clone(), k2.clone(), VaultKey::Seerr];

    // Failed write mid-migration must leave src untouched and restore pre-existing dst value.
    dst.set_fail_writes(true);
    assert!(vault::prepare_store_migration(&src, &dst, true, &keys).is_err());
    assert_eq!(src.load_token(&k1).unwrap().as_deref(), Some(s1.as_str()));
    assert_eq!(
        dst.load_token(&k1).unwrap().as_deref(),
        Some(pre_existing_dst.as_str())
    );
    assert_eq!(dst.load_token(&k2).unwrap(), None);
    assert_eq!(
        dst.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(stale_seerr)
    );

    // Rollback after Phase 1 (e.g., failed preference flush) restores pre-existing dst,
    // including stale entries that were removed because src had no value for them.
    dst.set_fail_writes(false);
    let prepared = vault::prepare_store_migration(&src, &dst, true, &keys).unwrap();
    assert_eq!(dst.load_token(&k1).unwrap().as_deref(), Some(s1.as_str()));
    assert_eq!(dst.load_token(&k2).unwrap().as_deref(), Some(s2.as_str()));
    assert_eq!(dst.load_token(&VaultKey::Seerr).unwrap(), None);
    // Source still intact before commit!
    assert_eq!(src.load_token(&k1).unwrap().as_deref(), Some(s1.as_str()));
    vault::rollback_store_migration(&dst, &prepared.previous_dst).unwrap();
    assert_eq!(
        dst.load_token(&k1).unwrap().as_deref(),
        Some(pre_existing_dst.as_str())
    );
    assert_eq!(dst.load_token(&k2).unwrap(), None);
    assert_eq!(
        dst.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(stale_seerr)
    );

    // Successful prepare + commit copies all keys, removes stale absent keys from dst,
    // and removes migrated keys from source.
    let prepared = vault::prepare_store_migration(&src, &dst, true, &keys).unwrap();
    vault::cleanup_migrated_source(&src, &prepared.copied).unwrap();
    assert_eq!(src.len(), 0);
    assert_eq!(dst.load_token(&k1).unwrap().as_deref(), Some(s1.as_str()));
    assert_eq!(dst.load_token(&k2).unwrap().as_deref(), Some(s2.as_str()));
    assert_eq!(dst.load_token(&VaultKey::Seerr).unwrap(), None);
}

#[test]
fn migration_surfaces_phase1_rollback_failure_and_journal_reconciles_inactive_store() {
    struct DualStoreVault {
        active_local: std::sync::atomic::AtomicBool,
        local: MemoryVault,
        keychain: MemoryVault,
        fail_cleanup: std::sync::atomic::AtomicBool,
    }

    impl Vault for DualStoreVault {
        fn save_token(&self, _: &VaultKey, _: &str, _: &str) -> std::io::Result<()> {
            Ok(())
        }
        fn load_token(&self, _: &VaultKey) -> std::io::Result<Option<String>> {
            Ok(None)
        }
        fn delete_token(&self, _: &VaultKey) -> std::io::Result<()> {
            Ok(())
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Dual"
        }
        fn cleanup_inactive_store(&self, local: bool, keys: &[VaultKey]) -> std::io::Result<()> {
            if self.active_local.load(std::sync::atomic::Ordering::Acquire) == local {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "active store",
                ));
            }
            if self.fail_cleanup.load(std::sync::atomic::Ordering::Acquire) {
                return Err(std::io::Error::other("cleanup failed"));
            }
            let target = if local { &self.local } else { &self.keychain };
            vault::cleanup_migrated_source(target, keys)
        }
    }

    // 1. Phase 1 failure where internal rollback also fails must report rollback_failed = true.
    let src = MemoryVault::new();
    let dst = MemoryVault::new();
    let k1 = VaultKey::new("srv1", "u1").unwrap();
    let s1 = vault::encode_jellyfin_secret("https://a.example", "tok-1").unwrap();
    let old_dst = vault::encode_jellyfin_secret("https://old.example", "tok-old").unwrap();
    src.save_token(&k1, "u1", &s1).unwrap();
    dst.save_token(&k1, "u1", &old_dst).unwrap();
    dst.set_fail_writes(true);
    let err = vault::prepare_store_migration(&src, &dst, true, std::slice::from_ref(&k1))
        .err()
        .expect("must fail when destination rejects writes");
    assert!(err.rollback_failed);

    // 2. Interrupted migration journal reconciles inactive store and removes journal only on success.
    let dir = TempProfile::new();
    let dir_path = dir.path();
    let dual = DualStoreVault {
        active_local: std::sync::atomic::AtomicBool::new(false),
        local: MemoryVault::new(),
        keychain: MemoryVault::new(),
        fail_cleanup: std::sync::atomic::AtomicBool::new(true),
    };
    dual.keychain.save_token(&k1, "u1", &s1).unwrap();
    dual.local.save_token(&k1, "u1", &s1).unwrap();
    vault::write_migration_journal(
        &dir_path,
        vault::MigrationOp::Switch { target_local: true },
        vault::MigrationPhase::Preparing,
        &[k1.clone(), VaultKey::Seerr],
    )
    .unwrap();
    assert!(vault::has_migration_journal(&dir_path));

    // Failing cleanup must keep the journal on disk for retry on next launch.
    assert!(vault::reconcile_interrupted_migration(&dir_path, false, &dual).is_err());
    assert!(vault::has_migration_journal(&dir_path));
    assert_eq!(dual.local.load_token(&k1).unwrap().as_deref(), Some(s1.as_str()));

    // Succeeding cleanup clears only the inactive store (local) while leaving active (keychain) intact.
    dual.fail_cleanup
        .store(false, std::sync::atomic::Ordering::Release);
    assert!(vault::reconcile_interrupted_migration(&dir_path, false, &dual).unwrap());
    assert!(!vault::has_migration_journal(&dir_path));
    assert_eq!(dual.local.load_token(&k1).unwrap(), None);
    assert_eq!(
        dual.keychain.load_token(&k1).unwrap().as_deref(),
        Some(s1.as_str())
    );
}

#[test]
fn migration_gate_blocks_late_commit_after_timeout_and_preserves_authorized_commit() {
    use std::sync::mpsc;
    use std::time::Duration;

    // 1. Delayed Phase 1 completing after a quit timeout cannot commit the new preference.
    let src = Arc::new(MemoryVault::new());
    let dst = Arc::new(MemoryVault::new());
    let key = VaultKey::new("srv1", "u1").unwrap();
    let secret = vault::encode_jellyfin_secret("https://a.example", "tok-1").unwrap();
    src.save_token(&key, "u1", &secret).unwrap();

    let gate = vault::MigrationGate::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (unblock_tx, unblock_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let worker_src = src.clone();
    let worker_dst = dst.clone();
    let worker_gate = gate.clone();
    let worker_key = key.clone();
    let handle = std::thread::spawn(move || {
        let _done = done_tx;
        let _ = entered_tx.send(());
        let _ = unblock_rx.recv();
        let migration = vault::prepare_store_migration(
            worker_src.as_ref(),
            worker_dst.as_ref(),
            true,
            std::slice::from_ref(&worker_key),
        )
        .unwrap();
        let decision = if worker_gate.is_cancelled() {
            vault::MigrationDecision::Cancel
        } else {
            worker_gate.wait_decision()
        };
        if decision == vault::MigrationDecision::Commit {
            vault::cleanup_migrated_source(worker_src.as_ref(), &migration.copied).unwrap();
        } else {
            vault::rollback_store_migration(worker_dst.as_ref(), &migration.previous_dst).unwrap();
        }
    });

    entered_rx.recv().unwrap();
    // Quit cancels while Phase 1 is blocked; waiting times out deterministically.
    assert!(gate.request_cancel());
    assert!(matches!(
        done_rx.recv_timeout(Duration::from_millis(20)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    // Even after timeout resets foreground `quitting = false`, commit authorization MUST fail.
    let mut pref_flushed = false;
    assert!(!gate.authorize_commit(|| {
        pref_flushed = true;
        true
    }));
    assert!(!pref_flushed);

    // Unblock Phase 1; worker observes cancellation and rolls back destination autonomously.
    unblock_tx.send(()).unwrap();
    handle.join().unwrap();
    assert_eq!(src.load_token(&key).unwrap().as_deref(), Some(secret.as_str()));
    assert_eq!(dst.load_token(&key).unwrap(), None);

    // 2. Cancellation deterministically wakes a worker already blocked inside `wait_decision()`.
    let wait_gate = vault::MigrationGate::new();
    let worker_wait_gate = wait_gate.clone();
    let (decision_tx, decision_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _ = decision_tx.send(worker_wait_gate.wait_decision());
    });
    wait_gate.wait_until_blocked();
    assert!(wait_gate.request_cancel());
    assert_eq!(
        decision_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        vault::MigrationDecision::Cancel
    );
    waiter.join().unwrap();

    // 3. Once commit is authorized, subsequent quit cancellation preserves the commit.
    let commit_gate = vault::MigrationGate::new();
    assert!(commit_gate.authorize_commit(|| true));
    assert!(!commit_gate.request_cancel());
    assert_eq!(commit_gate.wait_decision(), vault::MigrationDecision::Commit);
}

#[test]
fn local_migration_inventory_includes_unindexed_credentials_and_rejects_unaccounted_keys() {
    let dir = TempProfile::new();
    let local = vault::local_file_vault::LocalFileVault::new(Some(dir.path()));
    let dst = MemoryVault::new();
    let indexed = VaultKey::new("srv1", "u1").unwrap();
    let unindexed = VaultKey::new("srv2", "u2").unwrap();
    let s1 = vault::encode_jellyfin_secret("https://a.example", "tok-1").unwrap();
    let s2 = vault::encode_jellyfin_secret("https://b.example", "tok-2").unwrap();
    local.save_token(&indexed, "u1", &s1).unwrap();
    local.save_token(&unindexed, "u2", &s2).unwrap();

    // Metadata only lists `indexed`, yet inventory reconciliation discovers `unindexed` too.
    let expanded =
        vault::reconcile_local_migration_keys(&local, std::slice::from_ref(&indexed)).unwrap();
    assert!(expanded.contains(&indexed));
    assert!(expanded.contains(&unindexed));

    let prepared = vault::prepare_store_migration(&local, &dst, false, &expanded).unwrap();
    vault::cleanup_migrated_source(&local, &prepared.copied).unwrap();
    assert!(local.is_empty().unwrap());
    assert_eq!(dst.load_token(&indexed).unwrap().as_deref(), Some(s1.as_str()));
    assert_eq!(
        dst.load_token(&unindexed).unwrap().as_deref(),
        Some(s2.as_str())
    );

    // Unrecognized entry in local session file must fail closed instead of being left behind silently.
    let bad_dir = TempProfile::new();
    let bad_file = bad_dir.path().join("sessions-v1.json");
    fs::write(&bad_file, r#"{"unknown:entry":"secret"}"#).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bad_file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let bad_local = vault::local_file_vault::LocalFileVault::new(Some(bad_dir.path()));
    assert!(vault::reconcile_local_migration_keys(&bad_local, &[]).is_err());
}

#[test]
fn ask_to_keychain_reconciles_unindexed_local_entry_and_abandoned_staging_files() {
    let dir = TempProfile::new();
    let local = vault::local_file_vault::LocalFileVault::new(Some(dir.path()));
    let keychain = MemoryVault::new();
    let existing_key = VaultKey::new("srv1", "u1").unwrap();
    let unindexed_key = VaultKey::new("srv2", "u2").unwrap();
    let live_kc = vault::encode_jellyfin_secret("https://a.example", "tok-live-kc").unwrap();
    let stale_local = vault::encode_jellyfin_secret("https://a.example", "tok-stale-local").unwrap();
    let only_local = vault::encode_jellyfin_secret("https://b.example", "tok-only-local").unwrap();

    keychain.save_token(&existing_key, "u1", &live_kc).unwrap();
    local.save_token(&existing_key, "u1", &stale_local).unwrap();
    local.save_token(&unindexed_key, "u2", &only_local).unwrap();

    // Simulate an abandoned atomic-write staging file left by an earlier crash.
    let abandoned_tmp = dir.path().join(".sessions-v1.json.abandoned1234.tmp");
    fs::write(&abandoned_tmp, r#"{"jellyfin:srv2:u2":"plaintext"}"#).unwrap();
    assert!(local.has_artifacts().unwrap());
    assert!(!local.is_empty().unwrap());

    // Metadata has no entries (upgraded profile with Ask); inventory reconciliation must find both.
    let expanded = vault::reconcile_local_migration_keys(&local, &[]).unwrap();
    assert!(expanded.contains(&existing_key));
    assert!(expanded.contains(&unindexed_key));

    let prepared = vault::prepare_stale_local_to_keychain(&local, &keychain, &expanded).unwrap();
    // Live Keychain entry is preserved untouched; unindexed local entry is migrated to Keychain.
    assert_eq!(
        keychain.load_token(&existing_key).unwrap().as_deref(),
        Some(live_kc.as_str())
    );
    assert_eq!(
        keychain.load_token(&unindexed_key).unwrap().as_deref(),
        Some(only_local.as_str())
    );

    // Deleting canonical keys alone must NOT count as empty while the abandoned staging file exists.
    vault::cleanup_migrated_source(&local, &prepared.copied).unwrap();
    assert!(!local.is_empty().unwrap());
    assert!(local.has_artifacts().unwrap());

    // Cleaning up staging files completes removal and satisfies emptiness verification.
    local.cleanup_staging_files().unwrap();
    assert!(!abandoned_tmp.exists());
    assert!(local.is_empty().unwrap());
    assert!(!local.has_artifacts().unwrap());

    // Interrupted `ReconcileLocalToKeychain` journal must migrate/verify local-only credentials
    // into Keychain BEFORE deleting local entries (never blindly clearing the only copy).
    struct ReconcilingVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
    }
    impl Vault for ReconcilingVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
        fn has_inactive_local_token(&self, key: &VaultKey) -> bool {
            self.local.load_token(key).ok().flatten().is_some()
        }
        fn reconcile_local_to_keychain(&self, keys: &[VaultKey]) -> std::io::Result<()> {
            let all = vault::reconcile_local_migration_keys(&self.local, keys)?;
            let migration =
                vault::prepare_stale_local_to_keychain(&self.local, &self.keychain, &all)
                    .map_err(|err| err.cause)?;
            vault::cleanup_migrated_source(&self.local, &migration.copied)?;
            self.local.cleanup_staging_files()?;
            assert!(self.local.is_empty()?);
            Ok(())
        }
        fn reconcile_interrupted_ask_to_local(&self, _keys: &[VaultKey]) -> std::io::Result<()> {
            vault::reconcile_interrupted_ask_to_local_vaults(&self.local)
        }
    }

    let rec_dir = TempProfile::new();
    let rec_vault = Arc::new(ReconcilingVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(rec_dir.path())),
        keychain: MemoryVault::new(),
    });
    let only_local_key = VaultKey::new("srv-rec", "u-rec").unwrap();
    let only_local_val =
        vault::encode_jellyfin_secret("https://rec.example", "tok-only-local-rec").unwrap();
    rec_vault
        .local
        .save_token(&only_local_key, "u-rec", &only_local_val)
        .unwrap();

    // 1. Startup restore while `Ask` is active must preserve local-only indexed accounts
    //    as Unavailable (NEVER Revoked / NEVER deleting the local copy).
    let saved_account = store::SavedAccount {
        server_id: "srv-rec".into(),
        user_id: "u-rec".into(),
        device_id: "dev-1".into(),
        address: "https://rec.example".into(),
        server_name: "RecSrv".into(),
        username: "Alex".into(),
        nickname: String::new(),
    };
    let batch = restore_accounts(vec![saved_account], rec_vault.clone());
    assert!(batch.revoked.is_empty());
    assert_eq!(batch.unavailable.len(), 1);
    assert_eq!(
        rec_vault.local.load_token(&only_local_key).unwrap().as_deref(),
        Some(only_local_val.as_str())
    );

    // 2. Interrupted `ReconcileLocalToKeychain` journal during Preparing migrates the
    //    local-only token into Keychain first and only then removes the local file.
    let rec_path = rec_dir.path();
    vault::write_migration_journal(
        &rec_path,
        vault::MigrationOp::ReconcileLocalToKeychain,
        vault::MigrationPhase::Preparing,
        std::slice::from_ref(&only_local_key),
    )
    .unwrap();
    assert!(
        vault::reconcile_interrupted_migration(&rec_path, false, rec_vault.as_ref()).unwrap()
    );
    assert!(!vault::has_migration_journal(&rec_path));
    assert!(rec_vault.local.is_empty().unwrap());
    assert_eq!(
        rec_vault
            .keychain
            .load_token(&only_local_key)
            .unwrap()
            .as_deref(),
        Some(only_local_val.as_str())
    );

    // 3. `Ask -> LocalFile` preserves local-only credentials while copying Keychain
    //    credentials, and rollback restores the exact pre-migration local state.
    let ask_dir = TempProfile::new();
    let ask_vault = Arc::new(ReconcilingVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(ask_dir.path())),
        keychain: MemoryVault::new(),
    });
    let local_only_k = VaultKey::new("srv-loc", "u-loc").unwrap();
    let local_only_v =
        vault::encode_jellyfin_secret("https://loc.example", "tok-local-only").unwrap();
    let kc_k = VaultKey::new("srv-kc", "u-kc").unwrap();
    let kc_v = vault::encode_jellyfin_secret("https://kc.example", "tok-kc-only").unwrap();
    ask_vault
        .local
        .save_token(&local_only_k, "u-loc", &local_only_v)
        .unwrap();
    ask_vault.keychain.save_token(&kc_k, "u-kc", &kc_v).unwrap();

    let ask_keys = vault::reconcile_local_migration_keys(
        &ask_vault.local,
        std::slice::from_ref(&kc_k),
    )
    .unwrap();
    let ask_mig =
        vault::prepare_ask_to_local(&ask_vault.keychain, &ask_vault.local, &ask_keys).unwrap();
    assert_eq!(
        ask_vault.local.load_token(&local_only_k).unwrap().as_deref(),
        Some(local_only_v.as_str())
    );
    assert_eq!(
        ask_vault.local.load_token(&kc_k).unwrap().as_deref(),
        Some(kc_v.as_str())
    );
    // Rollback of Ask -> LocalFile restores the durable pre-migration backup atomically.
    assert!(ask_vault.local.restore_migration_backup().unwrap());
    let _ = ask_mig;
    assert_eq!(ask_vault.local.load_token(&kc_k).unwrap(), None);
    assert_eq!(
        ask_vault.local.load_token(&local_only_k).unwrap().as_deref(),
        Some(local_only_v.as_str())
    );
    // Simulate interruption during Preparing (preference still Ask): recovery restores
    // the pre-migration backup and cleans any abandoned staging file, preserving local-only.
    let _ = vault::prepare_ask_to_local(&ask_vault.keychain, &ask_vault.local, &ask_keys).unwrap();
    let ask_path = ask_dir.path();
    let ask_tmp = ask_path.join(".sessions-v1.json.interrupted.tmp");
    std::fs::write(&ask_tmp, "{}").unwrap();
    vault::write_migration_journal(
        &ask_path,
        vault::MigrationOp::ReconcileAskToLocal,
        vault::MigrationPhase::Preparing,
        &ask_keys,
    )
    .unwrap();
    assert!(
        vault::reconcile_interrupted_migration(&ask_path, false, ask_vault.as_ref()).unwrap()
    );
    assert!(!ask_tmp.exists());
    assert_eq!(ask_vault.local.load_token(&kc_k).unwrap(), None);
    assert_eq!(
        ask_vault.local.load_token(&local_only_k).unwrap().as_deref(),
        Some(local_only_v.as_str())
    );
    assert_eq!(
        ask_vault.keychain.load_token(&kc_k).unwrap().as_deref(),
        Some(kc_v.as_str())
    );
    // Normal commit of Ask -> LocalFile retains local-only, cleans Keychain, and removes backup.
    let ask_mig2 =
        vault::prepare_ask_to_local(&ask_vault.keychain, &ask_vault.local, &ask_keys).unwrap();
    vault::cleanup_migrated_source(&ask_vault.keychain, &ask_mig2.copied).unwrap();
    ask_vault.local.remove_migration_backup().unwrap();
    assert_eq!(ask_vault.keychain.load_token(&kc_k).unwrap(), None);
    assert_eq!(
        ask_vault.local.load_token(&local_only_k).unwrap().as_deref(),
        Some(local_only_v.as_str())
    );
    assert_eq!(
        ask_vault.local.load_token(&kc_k).unwrap().as_deref(),
        Some(kc_v.as_str())
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn failed_final_quit_flush_cleans_unsaved_sessions_and_preserves_saved_bookkeeping(
    cx: &mut TestAppContext,
) {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (addr_unsaved, w_unsaved) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-temp","Name":"Temp"}, "ServerId":"srv-temp", "AccessToken":"tok-temp"}),
        ),
        (200, json!({"Id":"srv-temp","ServerName":"TempSrv"})),
    ]);
    let (addr_saved, w_saved) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-saved","Name":"Saved"}, "ServerId":"srv-saved", "AccessToken":"tok-saved"}),
        ),
        (200, json!({"Id":"srv-saved","ServerName":"SavedSrv"})),
    ]);
    let unsaved_srv = Server::login(&addr_unsaved, "Temp", "pw").unwrap();
    let saved_srv = Server::login(&addr_saved, "Saved", "pw").unwrap();
    let saved_id = saved_srv.id.clone();
    let unsaved_id = unsaved_srv.id.clone();

    let mut store = AuthStore::open_at(Some(dir.path()), vault.clone());
    store.commit_saved_connection(&saved_srv).unwrap();

    let mut unsaved_seerr = crate::catalog::Connection::sample();
    unsaved_seerr.label = "Unsaved Seerr".into();
    unsaved_seerr.client.saved = false;
    let mut saved_seerr = crate::catalog::Connection::sample();
    saved_seerr.label = "Saved Seerr".into();
    saved_seerr.client.saved = true;
    let saved_seerr_id = saved_seerr.id;

    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.library.push_account_for_test(unsaved_srv);
            v.library.push_account_for_test(saved_srv);
            v.catalog.connections.push(unsaved_seerr);
            v.catalog.connections.push(saved_seerr);
            v.catalog.active = 1;
            v.catalog.test_mark_sent(0, false, 100);
            v.catalog.test_mark_sent(1, false, 200);
            let alerts_before = v.alerts.generation();
            v.logged_out_unsaved_on_quit = true;
            v.page = PageId::Player;

            v.handle_quit_persistence_failure(Some(w), cx);

            // Saved Jellyfin + Seerr survive; unsaved ones are removed cleanly without duplicate logouts.
            assert_eq!(v.library.servers().len(), 1);
            assert_eq!(v.library.servers()[0].id, saved_id);
            assert!(!v.library.servers().iter().any(|s| s.id == unsaved_id));
            assert_eq!(v.catalog.connections.len(), 1);
            assert_eq!(v.catalog.connections[0].id, saved_seerr_id);
            assert_eq!(v.catalog.active, 0);

            // Seerr request history was remapped from index 1 -> index 0 and unsaved index 0 was dropped.
            let unsaved_req = crate::catalog::Request {
                title: "Unsaved".into(),
                id: 100,
                tv: false,
            };
            let saved_req = crate::catalog::Request {
                title: "Saved".into(),
                id: 200,
                tv: false,
            };
            assert!(v.catalog.requested(&unsaved_req).is_none());
            assert_eq!(
                v.catalog.requested(&saved_req).as_deref(),
                Some("Requested from Saved Seerr")
            );

            // Alerts polling refreshed, player navigated away, and error banner surfaced.
            assert!(v.alerts.generation() > alerts_before);
            assert!(v.page == PageId::Library);
            assert!(v.error.is_some());
        });
    });
    // Neither Jellyfin mock received a duplicate logout request during failure recovery.
    assert_eq!(w_unsaved.join().unwrap().len(), 2);
    assert_eq!(w_saved.join().unwrap().len(), 2);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn failed_final_quit_with_source_picker_open_over_unsaved_detail_draws_cleanly(
    cx: &mut TestAppContext,
) {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (addr_unsaved, w_unsaved) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-temp","Name":"Temp"}, "ServerId":"srv-temp", "AccessToken":"tok-temp"}),
        ),
        (200, json!({"Id":"srv-temp","ServerName":"TempSrv"})),
    ]);
    let (addr_saved, w_saved) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-saved","Name":"Saved"}, "ServerId":"srv-saved", "AccessToken":"tok-saved"}),
        ),
        (200, json!({"Id":"srv-saved","ServerName":"SavedSrv"})),
    ]);
    let unsaved_srv = Server::login(&addr_unsaved, "Temp", "pw").unwrap();
    let saved_srv = Server::login(&addr_saved, "Saved", "pw").unwrap();
    let saved_id = saved_srv.id.clone();
    let mut store = AuthStore::open_at(Some(dir.path()), vault);
    store.commit_saved_connection(&saved_srv).unwrap();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let movie = Movie::parse(
        &json!({
            "Id": "mov-temp",
            "Type": "Movie",
            "Name": "Temp Movie",
            "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
        }),
        &unsaved_srv.id,
    )
    .unwrap();

    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.library.push_account_for_test(unsaved_srv);
            v.library.push_account_for_test(saved_srv);
            v.go(PageId::Details, cx);
            v.play_detail(0, movie, None, w, cx);
            assert!(v.page == PageId::Sources);
            v.logged_out_unsaved_on_quit = true;

            v.handle_quit_persistence_failure(Some(w), cx);

            assert!(v.page == PageId::Library);
            assert_eq!(v.library.servers().len(), 1);
            assert_eq!(v.library.servers()[0].id, saved_id);
            assert!(v.error.is_some());
        });
    });
    // Drawing the recovered window must succeed without panicking on an empty detail scene stack.
    vcx.run_until_parked();
    vcx.update(|w, app| w.draw(app).clear(app));
    assert_eq!(w_unsaved.join().unwrap().len(), 2);
    assert_eq!(w_saved.join().unwrap().len(), 2);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn explicit_forget_actions_clear_local_credentials_under_ask_and_surface_errors(
    cx: &mut TestAppContext,
) {
    struct AskDualVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
        ask: std::sync::atomic::AtomicBool,
    }
    impl Vault for AskDualVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn forget_token(&self, key: &VaultKey) -> std::io::Result<()> {
            let mut first_err = self.keychain.delete_token(key).err();
            if let Err(err) = self.local.delete_token(key)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
        fn set_mac_storage_ask(&self, ask: bool) {
            self.ask.store(ask, std::sync::atomic::Ordering::Release);
        }
        fn has_inactive_local_token(&self, key: &VaultKey) -> bool {
            self.ask.load(std::sync::atomic::Ordering::Acquire)
                && !matches!(self.local.load_token(key), Ok(None))
        }
    }

    let dir = TempProfile::new();
    let dual = Arc::new(AskDualVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir.path())),
        keychain: MemoryVault::new(),
        ask: std::sync::atomic::AtomicBool::new(true),
    });

    let make_srv = |srv_id: &'static str, user_id: &'static str, name: &'static str| {
        let (addr, worker) = mock_jellyfin(vec![
            (
                200,
                json!({"User":{"Id":user_id,"Name":name}, "ServerId":srv_id, "AccessToken":"tok-local"}),
            ),
            (200, json!({"Id":srv_id,"ServerName":name})),
        ]);
        let srv = Server::login(&addr, name, "pw").unwrap();
        worker.join().unwrap();
        srv
    };
    let s1 = make_srv("srv-f1", "u-f1", "One");
    let s2 = make_srv("srv-f2", "u-f2", "Two");
    let s3 = make_srv("srv-f3", "u-f3", "Three");
    let k1 = VaultKey::new("srv-f1", "u-f1").unwrap();
    let k2 = VaultKey::new("srv-f2", "u-f2").unwrap();
    let k3 = VaultKey::new("srv-f3", "u-f3").unwrap();
    for (srv, key) in [(&s1, &k1), (&s2, &k2), (&s3, &k3)] {
        let sec = vault::encode_jellyfin_secret(&srv.address(), srv.token()).unwrap();
        dual.local.save_token(key, &srv.id, &sec).unwrap();
    }

    let mut store = AuthStore::open_at(Some(dir.path()), dual.clone());
    store.commit_saved_connection(&s1).unwrap();
    store.commit_saved_connection(&s2).unwrap();
    store.commit_saved_connection(&s3).unwrap();
    let s1_id = s1.id.clone();
    let s2_addr = s2.address();
    let s3_id = s3.id.clone();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.auth.store.set_mac_storage_ask(true);
            // 1. Explicit Forget single account clears local plaintext token + metadata.
            v.forget_saved_account(s1_id.clone(), false, w, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(dual.local.load_token(&k1).unwrap(), None);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.auth.store.saved_account(&s1_id).is_none());
            // 2. Explicit Forget remembered address clears linked local token + metadata.
            v.forget_remembered_address(s2_addr.clone(), false, w, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(dual.local.load_token(&k2).unwrap(), None);
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.auth.store.accounts_for_address(&s2_addr).is_empty());
        });
    });

    // 3. If local deletion fails (corrupt local file), Forget MUST fail loudly and keep metadata.
    let corrupt_path = dir.path().join("sessions-v1.json");
    let saved_json = std::fs::read(&corrupt_path).unwrap();
    std::fs::write(&corrupt_path, b"not-valid-json").unwrap();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.forget_saved_account(s3_id.clone(), false, w, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.error.is_some());
            assert!(v.auth.store.saved_account(&s3_id).is_some());
        });
    });

    // Restore valid file and verify Forget All removes the remaining local credential + metadata.
    std::fs::write(&corrupt_path, saved_json).unwrap();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.error = None;
            v.forget_all_saved_accounts(false, w, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(dual.local.load_token(&k3).unwrap(), None);
    assert!(dual.local.is_empty().unwrap());
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.auth.store.saved_accounts().is_empty());
            assert!(v.error.is_none());
        });
    });
}

#[test]
fn ask_migrations_preserve_disjoint_seerr_accounts() {
    let kc_raw = serde_json::to_string(&json!([
        {"address":"https://seerr-a.example","user_id":1,"username":"alice","sid":"sid-a-new","nickname":"A-new"}
    ]))
    .unwrap();
    let local_raw = serde_json::to_string(&json!([
        {"address":"https://seerr-a.example","user_id":1,"username":"alice","sid":"sid-a-old","nickname":"A-old"},
        {"address":"https://seerr-b.example","user_id":2,"username":"bob","sid":"sid-b-local","nickname":"B"}
    ]))
    .unwrap();

    // 1. Ask -> Keychain merges disjoint local account B into Keychain while keeping Keychain's A-new.
    let dir1 = TempProfile::new();
    let local1 = vault::local_file_vault::LocalFileVault::new(Some(dir1.path()));
    let kc1 = MemoryVault::new();
    kc1.save_token(&VaultKey::Seerr, "Seerr", &kc_raw).unwrap();
    local1
        .save_token(&VaultKey::Seerr, "Seerr", &local_raw)
        .unwrap();
    let mig_kc =
        vault::prepare_stale_local_to_keychain(&local1, &kc1, &[VaultKey::Seerr]).unwrap();
    let merged_kc = kc1.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(merged_kc.contains("sid-a-new"));
    assert!(!merged_kc.contains("sid-a-old"));
    assert!(merged_kc.contains("sid-b-local"));
    // Rollback restores Keychain's original [A-new] and leaves Local untouched.
    vault::rollback_store_migration(&kc1, &mig_kc.previous_dst).unwrap();
    assert_eq!(
        kc1.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(kc_raw.as_str())
    );
    assert_eq!(
        local1.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(local_raw.as_str())
    );
    // Commit merges and cleans up local.
    let mig_kc2 =
        vault::prepare_stale_local_to_keychain(&local1, &kc1, &[VaultKey::Seerr]).unwrap();
    vault::cleanup_migrated_source(&local1, &mig_kc2.copied).unwrap();
    assert!(local1.is_empty().unwrap());
    let final_kc = kc1.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(final_kc.contains("sid-a-new") && final_kc.contains("sid-b-local"));

    // 2. Ask -> LocalFile merges [A-new] + [A-old, B] into Local [A-new, B], with exact rollback.
    let dir2 = TempProfile::new();
    let local2 = vault::local_file_vault::LocalFileVault::new(Some(dir2.path()));
    let kc2 = MemoryVault::new();
    kc2.save_token(&VaultKey::Seerr, "Seerr", &kc_raw).unwrap();
    local2
        .save_token(&VaultKey::Seerr, "Seerr", &local_raw)
        .unwrap();
    let mig_loc = vault::prepare_ask_to_local(&kc2, &local2, &[VaultKey::Seerr]).unwrap();
    let merged_loc = local2.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(merged_loc.contains("sid-a-new"));
    assert!(!merged_loc.contains("sid-a-old"));
    assert!(merged_loc.contains("sid-b-local"));
    // Rollback restores Local's prior [A-old, B] atomically from durable backup.
    assert!(local2.restore_migration_backup().unwrap());
    let _ = mig_loc;
    assert_eq!(
        local2.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(local_raw.as_str())
    );

    // 3. Interrupted Ask -> LocalFile recovery (both pre-copy and post-copy) preserves local-only B.
    let local_only_b = serde_json::to_string(&json!([
        {"address":"https://seerr-b.example","user_id":2,"username":"bob","sid":"sid-b-local","nickname":"B"}
    ]))
    .unwrap();
    // 3a. Interrupted BEFORE copying (Keychain=[A-new], Local=[B], no backup yet).
    local2
        .save_token(&VaultKey::Seerr, "Seerr", &local_only_b)
        .unwrap();
    vault::reconcile_interrupted_ask_to_local_vaults(&local2).unwrap();
    let after_pre = local2.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(after_pre.contains("sid-b-local") && !after_pre.contains("sid-a-new"));
    // 3b. Interrupted AFTER copying merged [A-new, B] into Local -> backup restores exact [B]!
    let _ = vault::prepare_ask_to_local(&kc2, &local2, &[VaultKey::Seerr]).unwrap();
    assert!(
        local2
            .load_token(&VaultKey::Seerr)
            .unwrap()
            .unwrap()
            .contains("sid-a-new")
    );
    vault::reconcile_interrupted_ask_to_local_vaults(&local2).unwrap();
    let after_post = local2.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(after_post.contains("sid-b-local") && !after_post.contains("sid-a-new"));
    assert_eq!(
        kc2.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(kc_raw.as_str())
    );
}

#[test]
fn rejected_keychain_entry_preserves_local_credential_and_metadata_under_ask() {
    struct CorruptOrRejectedVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
        force_invalid_key: Option<VaultKey>,
        deleted_active: std::sync::Mutex<Vec<VaultKey>>,
    }
    impl Vault for CorruptOrRejectedVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            if self.force_invalid_key.as_ref() == Some(key) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "corrupt keychain item",
                ));
            }
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.deleted_active.lock().unwrap().push(key.clone());
            self.keychain.delete_token(key)
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
        fn has_inactive_local_token(&self, key: &VaultKey) -> bool {
            !matches!(self.local.load_token(key), Ok(None))
        }
    }

    // 1. Corrupt Keychain entry (`InvalidData`) while valid local token exists.
    let dir1 = TempProfile::new();
    let k1 = VaultKey::new("srv-c", "u-c").unwrap();
    let v1 = Arc::new(CorruptOrRejectedVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir1.path())),
        keychain: MemoryVault::new(),
        force_invalid_key: Some(k1.clone()),
        deleted_active: Default::default(),
    });
    let local_secret1 =
        vault::encode_jellyfin_secret("https://c.example", "tok-valid-local-1").unwrap();
    v1.local.save_token(&k1, "u-c", &local_secret1).unwrap();
    let acc1 = store::SavedAccount {
        server_id: "srv-c".into(),
        user_id: "u-c".into(),
        device_id: "dev-keep-1".into(),
        address: "https://c.example".into(),
        server_name: "CorruptSrv".into(),
        username: "Alex".into(),
        nickname: String::new(),
    };
    let mut batch1 = restore_accounts(vec![acc1.clone()], v1.clone());
    assert!(batch1.revoked.is_empty());
    assert_eq!(batch1.clear_active_only, vec![acc1.account_id()]);
    assert_eq!(batch1.unavailable.len(), 1);
    store::clear_rejected(&mut batch1, &[acc1], v1.as_ref());
    assert_eq!(*v1.deleted_active.lock().unwrap(), vec![k1.clone()]);
    assert_eq!(
        v1.local.load_token(&k1).unwrap().as_deref(),
        Some(local_secret1.as_str())
    );

    // 2. Expired/HTTP 401 Keychain token while valid local token exists.
    let (addr, worker) = mock_jellyfin(vec![
        (200, json!({"Id":"srv-401","ServerName":"RejectedSrv"})),
        (401, json!({})),
    ]);
    let dir2 = TempProfile::new();
    let k2 = VaultKey::new("srv-401", "u-401").unwrap();
    let v2 = Arc::new(CorruptOrRejectedVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir2.path())),
        keychain: MemoryVault::new(),
        force_invalid_key: None,
        deleted_active: Default::default(),
    });
    let expired_kc = vault::encode_jellyfin_secret(&addr, "tok-expired-kc").unwrap();
    let valid_local = vault::encode_jellyfin_secret(&addr, "tok-valid-local-2").unwrap();
    v2.keychain.save_token(&k2, "u-401", &expired_kc).unwrap();
    v2.local.save_token(&k2, "u-401", &valid_local).unwrap();
    let acc2 = store::SavedAccount {
        server_id: "srv-401".into(),
        user_id: "u-401".into(),
        device_id: "dev-keep-2".into(),
        address: addr,
        server_name: "RejectedSrv".into(),
        username: "Sam".into(),
        nickname: String::new(),
    };
    let mut batch2 = restore_accounts(vec![acc2.clone()], v2.clone());
    assert!(batch2.revoked.is_empty());
    assert_eq!(batch2.clear_active_only, vec![acc2.account_id()]);
    assert_eq!(batch2.unavailable.len(), 1);
    store::clear_rejected(&mut batch2, &[acc2], v2.as_ref());
    assert_eq!(v2.keychain.load_token(&k2).unwrap(), None);
    assert_eq!(
        v2.local.load_token(&k2).unwrap().as_deref(),
        Some(valid_local.as_str())
    );
    worker.join().unwrap();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn startup_seerr_restore_waits_for_interrupted_migration_recovery(cx: &mut TestAppContext) {
    struct StartupReconcileVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
    }
    impl Vault for StartupReconcileVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
        fn reconcile_local_to_keychain(&self, keys: &[VaultKey]) -> std::io::Result<()> {
            let all = vault::reconcile_local_migration_keys(&self.local, keys)?;
            let mig = vault::prepare_stale_local_to_keychain(&self.local, &self.keychain, &all)
                .map_err(|e| e.cause)?;
            vault::cleanup_migrated_source(&self.local, &mig.copied)?;
            self.local.cleanup_staging_files()?;
            Ok(())
        }
    }

    let (seerr_url, seerr_worker) = crate::seerr::tests::mock(vec![
        (200, "", json!({"initialized":true})),
        (200, "", json!({"id":7,"permissions":17})),
    ]);
    let dir = TempProfile::new();
    let v_impl = Arc::new(StartupReconcileVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir.path())),
        keychain: MemoryVault::new(),
    });
    let seerr_payload = serde_json::to_string(&json!([
        {"address":seerr_url,"user_id":7,"username":"migrated","sid":"s%3Amigrated","nickname":"Migrated"}
    ]))
    .unwrap();
    v_impl
        .local
        .save_token(&VaultKey::Seerr, "Seerr", &seerr_payload)
        .unwrap();
    vault::write_migration_journal(
        &dir.path(),
        vault::MigrationOp::ReconcileLocalToKeychain,
        vault::MigrationPhase::Preparing,
        &[VaultKey::Seerr],
    )
    .unwrap();

    let store = AuthStore::open_at(Some(dir.path()), v_impl.clone());
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.begin_startup_auth(w, true, cx);
        });
    });
    vcx.run_until_parked();
    assert!(!vault::has_migration_journal(&dir.path()));
    assert!(v_impl.local.is_empty().unwrap());
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert_eq!(v.catalog.connections.len(), 1);
            assert_eq!(v.catalog.connections[0].client.account_key().1, 7);
            assert!(!v.catalog.is_busy());
        });
    });
    seerr_worker.join().unwrap();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn failed_final_quit_reloads_and_draws_surviving_detail_page_cleanly(cx: &mut TestAppContext) {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let (addr_unsaved, w_unsaved) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-temp","Name":"Temp"}, "ServerId":"srv-temp", "AccessToken":"tok-temp"}),
        ),
        (200, json!({"Id":"srv-temp","ServerName":"TempSrv"})),
    ]);
    let detail_json = json!({
        "Id": "mov-saved",
        "Type": "Movie",
        "Name": "Saved Film",
        "ProductionYear": 2024,
        "Overview": "Survives failed quit."
    });
    let (addr_saved, w_saved) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-saved","Name":"Saved"}, "ServerId":"srv-saved", "AccessToken":"tok-saved"}),
        ),
        (200, json!({"Id":"srv-saved","ServerName":"SavedSrv"})),
        (200, detail_json.clone()),
        (200, json!({"Items": []})),
        (200, detail_json),
        (200, json!({"Items": []})),
    ]);
    let unsaved_srv = Server::login(&addr_unsaved, "Temp", "pw").unwrap();
    let saved_srv = Server::login(&addr_saved, "Saved", "pw").unwrap();
    let saved_id = saved_srv.id.clone();
    let saved_movie = Arc::new(
        Movie::parse(
            &json!({"Id":"mov-saved","Type":"Movie","Name":"Saved Film"}),
            &saved_id,
        )
        .unwrap(),
    );
    let mut store = AuthStore::open_at(Some(dir.path()), vault);
    store.commit_saved_connection(&saved_srv).unwrap();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.library.push_account_for_test(unsaved_srv);
            v.library.push_account_for_test(saved_srv);
            v.open_pick(0, false, Some((1, saved_movie)), w, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.page == PageId::Details);
            assert!(v.details.has_loaded_view());
            v.logged_out_unsaved_on_quit = true;

            v.handle_quit_persistence_failure(Some(w), cx);

            assert!(v.page == PageId::Details);
            assert!(v.details.is_open());
            assert_eq!(v.library.servers().len(), 1);
            assert_eq!(v.library.servers()[0].id, saved_id);
            assert!(v.error.is_some());
        });
    });
    vcx.run_until_parked();
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.page == PageId::Details);
            assert!(v.details.has_loaded_view());
            assert!(v.error.is_some());
        });
    });
    vcx.update(|w, app| w.draw(app).clear(app));
    assert_eq!(w_unsaved.join().unwrap().len(), 2);
    assert!(w_saved.join().unwrap().len() >= 4);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn blocked_storage_switch_with_login_callback_reports_error_instead_of_dropping_silently(
    cx: &mut TestAppContext,
) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.catalog.set_restoring_for_test(true);
            assert!(v.mac_storage_switch_blocked());
            v.switch_mac_token_storage_then(
                crate::preferences::MacTokenStorage::Keychain,
                w,
                Some(Box::new(|_, _, _| {})),
                cx,
            );
            assert!(v.error.is_some());
        });
    });
}

#[test]
fn seerr_forget_and_disconnect_clear_both_stores_and_preserve_unrelated_accounts() {
    struct DualSeerrVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
    }
    impl Vault for DualSeerrVault {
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
            let mut first_err =
                crate::seerr::saved::remove_accounts_from_store(&self.keychain, targets).err();
            if let Err(err) =
                crate::seerr::saved::remove_accounts_from_store(&self.local, targets)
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
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
    }

    let dir = TempProfile::new();
    let dual = DualSeerrVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir.path())),
        keychain: MemoryVault::new(),
    };
    let (url_c, worker_c) = crate::seerr::tests::mock(vec![
        (200, "", json!({"initialized":true})),
        (200, "Set-Cookie: connect.sid=s%3Ac-live\r\n", json!({"id":3})),
        (200, "", json!({"id":3})),
    ]);
    let client_c = crate::seerr::Seerr::login(&url_c, "carol", "pw", true).unwrap();
    worker_c.join().unwrap();

    let kc_raw = serde_json::to_string(&json!([
        {"address":"https://seerr-a.example","user_id":1,"username":"alice","sid":"sid-a-kc","nickname":"A"},
        {"address":url_c,"user_id":3,"username":"carol","sid":"s%3Ac-live","nickname":"C"}
    ]))
    .unwrap();
    let local_raw = serde_json::to_string(&json!([
        {"address":"https://seerr-a.example","user_id":1,"username":"alice","sid":"sid-a-local","nickname":"A"},
        {"address":"https://seerr-b.example","user_id":2,"username":"bob","sid":"sid-b-local","nickname":"B"},
        {"address":url_c,"user_id":3,"username":"carol","sid":"s%3Ac-old","nickname":"C"}
    ]))
    .unwrap();
    dual.keychain.save_token(&VaultKey::Seerr, "Seerr", &kc_raw).unwrap();
    dual.local
        .save_token(&VaultKey::Seerr, "Seerr", &local_raw)
        .unwrap();
    let staging = dir.path().join(".sessions-v1.json.abandoned.tmp");
    std::fs::write(&staging, "{}").unwrap();

    // 1. Forget unavailable A removes A from BOTH stores, cleans staging files, and preserves B & C.
    crate::seerr::saved::forget_unavailable(&dual, &[("https://seerr-a.example".into(), 1)])
        .unwrap();
    assert!(!staging.exists());
    let kc_after_a = dual.keychain.load_token(&VaultKey::Seerr).unwrap().unwrap();
    let loc_after_a = dual.local.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(!kc_after_a.contains("seerr-a.example") && kc_after_a.contains("s%3Ac-live"));
    assert!(
        !loc_after_a.contains("seerr-a.example")
            && loc_after_a.contains("sid-b-local")
            && loc_after_a.contains("s%3Ac-old")
    );

    // 2. Disconnect C removes C from BOTH stores while preserving unrelated local account B.
    crate::seerr::saved::update(&dual, &client_c, None).unwrap();
    assert_eq!(dual.keychain.load_token(&VaultKey::Seerr).unwrap(), None);
    let loc_after_c = dual.local.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(loc_after_c.contains("sid-b-local") && !loc_after_c.contains("s%3Ac-old"));

    // 3. Subsequent Ask -> Keychain migration restores ONLY B; forgotten A and C never return.
    let mig =
        vault::prepare_stale_local_to_keychain(&dual.local, &dual.keychain, &[VaultKey::Seerr])
            .unwrap();
    vault::cleanup_migrated_source(&dual.local, &mig.copied).unwrap();
    let final_kc = dual.keychain.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(final_kc.contains("sid-b-local"));
    assert!(!final_kc.contains("seerr-a.example"));
    assert!(!final_kc.contains("s%3Ac-"));
}

#[test]
fn cancelled_or_partial_forget_relogin_restores_both_stores() {
    struct DualSnapshotVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
        fail_local_forget: std::sync::atomic::AtomicBool,
    }
    impl Vault for DualSnapshotVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn forget_token(&self, key: &VaultKey) -> std::io::Result<()> {
            let mut first_err = self.keychain.delete_token(key).err();
            if self
                .fail_local_forget
                .load(std::sync::atomic::Ordering::Acquire)
            {
                if first_err.is_none() {
                    first_err = Some(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "local locked",
                    ));
                }
            } else if let Err(err) = self.local.delete_token(key)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
        fn snapshot_token(
            &self,
            key: &VaultKey,
            include_inactive: bool,
        ) -> std::io::Result<vault::TokenSnapshot> {
            let active = self.keychain.load_token(key)?;
            let inactive_local = if include_inactive {
                self.local.load_token(key)?
            } else {
                None
            };
            Ok(vault::TokenSnapshot {
                active,
                inactive_local,
                inactive_keychain: None,
                inactive_backup: None,
            })
        }
        fn restore_token_snapshot(
            &self,
            key: &VaultKey,
            label: &str,
            snapshot: &vault::TokenSnapshot,
        ) -> std::io::Result<()> {
            let mut first_err = match &snapshot.active {
                Some(prev) => self.keychain.save_token(key, label, prev).err(),
                None => self.keychain.delete_token(key).err(),
            };
            if let Some(old_local) = &snapshot.inactive_local
                && let Err(err) = self.local.save_token(key, label, old_local)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
    }

    let (addr, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-snap","Name":"Alex"}, "ServerId":"srv-snap", "AccessToken":"tok-new"}),
        ),
        (200, json!({"Id":"srv-snap","ServerName":"Home"})),
    ]);
    let srv = Server::login(&addr, "Alex", "pw").unwrap();
    worker.join().unwrap();
    let key = VaultKey::new("srv-snap", "u-snap").unwrap();
    let kc_old = vault::encode_jellyfin_secret(&addr, "tok-kc-old").unwrap();
    let loc_old = vault::encode_jellyfin_secret(&addr, "tok-loc-old").unwrap();

    let dir = TempProfile::new();
    let dual = DualSnapshotVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir.path())),
        keychain: MemoryVault::new(),
        fail_local_forget: std::sync::atomic::AtomicBool::new(false),
    };
    // 1. Local-only under Ask: apply(!save) + rollback restores local credential.
    dual.local.save_token(&key, "Alex", &loc_old).unwrap();
    let change = super::TokenChange::apply(&dual, &srv, false, true)
        .unwrap()
        .unwrap();
    assert_eq!(dual.local.load_token(&key).unwrap(), None);
    change.rollback(&dual).unwrap();
    assert_eq!(
        dual.local.load_token(&key).unwrap().as_deref(),
        Some(loc_old.as_str())
    );
    assert_eq!(dual.keychain.load_token(&key).unwrap(), None);

    // 2. Partial deletion failure (Keychain deleted, Local fails): apply automatically restores Keychain.
    dual.keychain.save_token(&key, "Alex", &kc_old).unwrap();
    dual.fail_local_forget
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(super::TokenChange::apply(&dual, &srv, false, true).is_err());
    assert_eq!(
        dual.keychain.load_token(&key).unwrap().as_deref(),
        Some(kc_old.as_str())
    );
    assert_eq!(
        dual.local.load_token(&key).unwrap().as_deref(),
        Some(loc_old.as_str())
    );
}

#[test]
fn interrupted_ask_to_local_preserves_distinct_valid_local_credentials() {
    let dir = TempProfile::new();
    let local = vault::local_file_vault::LocalFileVault::new(Some(dir.path()));
    let keychain = MemoryVault::new();

    let jf_key = VaultKey::new("srv-diff", "u-diff").unwrap();
    let kc_expired = vault::encode_jellyfin_secret("https://jf.example", "tok-expired-kc").unwrap();
    let loc_valid = vault::encode_jellyfin_secret("https://jf.example", "tok-valid-local").unwrap();
    keychain.save_token(&jf_key, "u-diff", &kc_expired).unwrap();
    local.save_token(&jf_key, "u-diff", &loc_valid).unwrap();

    let seerr_kc = serde_json::to_string(&json!([
        {"address":"https://seerr.example","user_id":1,"username":"alice","sid":"sid-expired-kc","nickname":"A"}
    ]))
    .unwrap();
    let seerr_loc = serde_json::to_string(&json!([
        {"address":"https://seerr.example","user_id":1,"username":"alice","sid":"sid-valid-local","nickname":"A"},
        {"address":"https://seerr-b.example","user_id":2,"username":"bob","sid":"sid-b","nickname":"B"}
    ]))
    .unwrap();
    keychain
        .save_token(&VaultKey::Seerr, "Seerr", &seerr_kc)
        .unwrap();
    local
        .save_token(&VaultKey::Seerr, "Seerr", &seerr_loc)
        .unwrap();

    // Crash BEFORE copying: Keychain has expired values, Local has distinct valid values -> BOTH preserved!
    vault::reconcile_interrupted_ask_to_local_vaults(&local).unwrap();
    assert_eq!(
        local.load_token(&jf_key).unwrap().as_deref(),
        Some(loc_valid.as_str())
    );
    let seerr_after_pre = local.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(seerr_after_pre.contains("sid-valid-local"));
    assert!(seerr_after_pre.contains("sid-b"));

    // Crash AFTER `prepare_ask_to_local` overwrote Local with expired Keychain values:
    // durable pre-migration backup MUST restore BOTH distinct valid Jellyfin AND Seerr credentials!
    let _ = vault::prepare_ask_to_local(&keychain, &local, &[jf_key.clone(), VaultKey::Seerr])
        .unwrap();
    assert_eq!(
        local.load_token(&jf_key).unwrap().as_deref(),
        Some(kc_expired.as_str())
    );
    vault::reconcile_interrupted_ask_to_local_vaults(&local).unwrap();
    assert_eq!(
        local.load_token(&jf_key).unwrap().as_deref(),
        Some(loc_valid.as_str())
    );
    let seerr_after_post = local.load_token(&VaultKey::Seerr).unwrap().unwrap();
    assert!(seerr_after_post.contains("sid-valid-local"));
    assert!(seerr_after_post.contains("sid-b"));
    assert!(!seerr_after_post.contains("sid-expired-kc"));

    // Also verify idempotency if recovery runs a second time after backup was already restored.
    vault::reconcile_interrupted_ask_to_local_vaults(&local).unwrap();
    assert_eq!(
        local.load_token(&jf_key).unwrap().as_deref(),
        Some(loc_valid.as_str())
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn forget_all_clears_unindexed_local_jellyfin_tokens_and_abandoned_staging_files(
    cx: &mut TestAppContext,
) {
    struct LocalInventoryVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
    }
    impl Vault for LocalInventoryVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn forget_token(&self, key: &VaultKey) -> std::io::Result<()> {
            let mut first_err = self.keychain.delete_token(key).err();
            if let Err(err) = self.local.forget_token(key)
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
        fn list_jellyfin_keys(&self) -> std::io::Result<Vec<VaultKey>> {
            let mut keys = self.keychain.list_jellyfin_keys()?;
            for key in self.local.list_jellyfin_keys()? {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            Ok(keys)
        }
        fn cleanup_local_staging_files(&self) -> std::io::Result<()> {
            self.local.cleanup_staging_files()
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
    }

    let dir = TempProfile::new();
    let v_impl = Arc::new(LocalInventoryVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir.path())),
        keychain: MemoryVault::new(),
    });
    let (addr, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-idx","Name":"Indexed"}, "ServerId":"srv-idx", "AccessToken":"tok-idx"}),
        ),
        (200, json!({"Id":"srv-idx","ServerName":"IdxSrv"})),
    ]);
    let srv_idx = Server::login(&addr, "Indexed", "pw").unwrap();
    worker.join().unwrap();

    let indexed_k = VaultKey::new("srv-idx", "u-idx").unwrap();
    let unindexed_local_k = VaultKey::new("srv-old", "u-old").unwrap();
    let unindexed_kc_k = VaultKey::new("srv-migrated", "u-migrated").unwrap();
    let indexed_v = vault::encode_jellyfin_secret(&addr, "tok-idx").unwrap();
    let unindexed_v = vault::encode_jellyfin_secret("https://old.example", "tok-old").unwrap();
    let unindexed_kc_v =
        vault::encode_jellyfin_secret("https://mig.example", "tok-migrated").unwrap();
    let seerr_v = serde_json::to_string(&json!([
        {"address":"https://seerr.example","user_id":1,"username":"alice","sid":"sid-keep","nickname":"Keep"}
    ]))
    .unwrap();
    v_impl.local.save_token(&indexed_k, "idx", &indexed_v).unwrap();
    v_impl
        .local
        .save_token(&unindexed_local_k, "old", &unindexed_v)
        .unwrap();
    v_impl
        .keychain
        .save_token(&unindexed_kc_k, "migrated", &unindexed_kc_v)
        .unwrap();
    v_impl
        .local
        .save_token(&VaultKey::Seerr, "Seerr", &seerr_v)
        .unwrap();
    let staging = dir.path().join(".sessions-v1.json.ordinary-crash.tmp");
    std::fs::write(&staging, "{\"jf:old\":\"plaintext\"}").unwrap();

    let mut store = AuthStore::open_at(Some(dir.path()), v_impl.clone());
    store.commit_saved_connection(&srv_idx).unwrap();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.forget_all_saved_accounts(false, w, cx);
        });
    });
    vcx.run_until_parked();

    assert_eq!(v_impl.local.load_token(&indexed_k).unwrap(), None);
    assert_eq!(v_impl.local.load_token(&unindexed_local_k).unwrap(), None);
    assert_eq!(v_impl.keychain.load_token(&unindexed_kc_k).unwrap(), None);
    assert!(!staging.exists());
    // Unrelated Seerr sessions remain untouched by Jellyfin Forget All.
    assert_eq!(
        v_impl.local.load_token(&VaultKey::Seerr).unwrap().as_deref(),
        Some(seerr_v.as_str())
    );
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.auth.store.saved_accounts().is_empty());
            assert!(v.error.is_none());
        });
    });

    // If staging cleanup fails (non-regular staging directory), Forget All surfaces the error.
    let bad_staging = dir.path().join(".sessions-v1.json.bad-dir.tmp");
    std::fs::create_dir(&bad_staging).unwrap();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.forget_all_saved_accounts(false, w, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.error.is_some());
        });
    });
    std::fs::remove_dir(&bad_staging).unwrap();
}

#[test]
fn cancelled_saved_login_preserves_unindexed_vault_credential() {
    let (addr, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-unidx","Name":"Alex"}, "ServerId":"srv-unidx", "AccessToken":"tok-replacement"}),
        ),
        (200, json!({"Id":"srv-unidx","ServerName":"Home"})),
    ]);
    let srv = Server::login(&addr, "Alex", "pw").unwrap();
    worker.join().unwrap();

    let vault = MemoryVault::new();
    let key = VaultKey::new("srv-unidx", "u-unidx").unwrap();
    let original = vault::encode_jellyfin_secret(&addr, "tok-original-unindexed").unwrap();
    vault.save_token(&key, "Alex", &original).unwrap();

    // `had_saved = false` (missing metadata), yet vault holds `original`:
    // save + rollback MUST restore `original` instead of deleting it.
    let change = super::TokenChange::apply(&vault, &srv, true, false)
        .unwrap()
        .unwrap();
    assert_ne!(
        vault.load_token(&key).unwrap().as_deref(),
        Some(original.as_str())
    );
    change.rollback(&vault).unwrap();
    assert_eq!(
        vault.load_token(&key).unwrap().as_deref(),
        Some(original.as_str())
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn startup_forget_does_not_silently_cancel_restore_while_mutation_active(
    cx: &mut TestAppContext,
) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.restoring = true;
            let _lease = v.auth.begin_mutation().expect("acquire mutation lease");
            v.forget_all_saved_accounts(false, w, cx);
            assert!(v.auth.restoring);
            assert!(
                v.error
                    .as_deref()
                    .is_some_and(|m| m.contains("Finishing credential cleanup"))
            );
        });
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn orderly_quit_waits_for_active_credential_mutation_and_rollback(cx: &mut TestAppContext) {
    let (view, vcx) = crate::tests::setup(cx);
    let lease = vcx.update(|_, app| {
        view.update(app, |v, cx| {
            let lease = v.auth.begin_mutation().expect("acquire mutation lease");
            assert!(!v.prepare_quit(cx));
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
            lease
        })
    });
    // Releasing the credential mutation lease allows orderly quit to proceed cleanly.
    drop(lease);
    vcx.run_until_parked();
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(!v.waiting_for_auth_quit);
            assert!(v.ready_to_quit);
        });
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn failed_source_cleanup_and_backup_scrubbing_during_forget_all(cx: &mut TestAppContext) {
    struct BackupAwareVault {
        local: vault::local_file_vault::LocalFileVault,
        keychain: MemoryVault,
        use_local: std::sync::atomic::AtomicBool,
    }
    impl Vault for BackupAwareVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            if self.use_local.load(std::sync::atomic::Ordering::Acquire) {
                self.local.save_token(key, label, token)
            } else {
                self.keychain.save_token(key, label, token)
            }
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            if self.use_local.load(std::sync::atomic::Ordering::Acquire) {
                self.local.load_token(key)
            } else {
                self.keychain.load_token(key)
            }
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            if self.use_local.load(std::sync::atomic::Ordering::Acquire) {
                self.local.delete_token(key)
            } else {
                self.keychain.delete_token(key)
            }
        }
        fn forget_token(&self, key: &VaultKey) -> std::io::Result<()> {
            let mut first_err = self.keychain.delete_token(key).err();
            if let Err(err) = self.local.delete_token(key)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            let backup_res = if self.use_local.load(std::sync::atomic::Ordering::Acquire) {
                self.local.remove_migration_backup()
            } else {
                self.local.delete_token_from_backup(key)
            };
            if let Err(err) = backup_res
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
        fn forget_seerr_accounts(&self, targets: &[(String, u64)]) -> std::io::Result<()> {
            let mut first_err =
                crate::seerr::saved::remove_accounts_from_store(&self.keychain, targets).err();
            if let Err(err) =
                crate::seerr::saved::remove_accounts_from_store(&self.local, targets)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            let backup_res = if self.use_local.load(std::sync::atomic::Ordering::Acquire) {
                self.local.remove_migration_backup()
            } else {
                self.local.remove_seerr_accounts_from_backup(targets)
            };
            if let Err(err) = backup_res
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
        fn list_jellyfin_keys(&self) -> std::io::Result<Vec<VaultKey>> {
            let mut keys = self.keychain.list_jellyfin_keys()?;
            for key in self.local.list_jellyfin_keys()? {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            Ok(keys)
        }
        fn has_local_file_artifacts(&self) -> std::io::Result<bool> {
            self.local.has_artifacts()
        }
        fn cleanup_local_staging_files(&self) -> std::io::Result<()> {
            self.local.cleanup_staging_files()
        }
        fn commit_local_file_migration(&self, migration: &vault::VaultMigration) -> std::io::Result<()> {
            self.use_local
                .store(migration.to_local, std::sync::atomic::Ordering::Release);
            let mut first_err = self.local.remove_migration_backup().err();
            let src: &dyn Vault = if migration.to_local {
                &self.keychain
            } else {
                &self.local
            };
            if let Err(err) = vault::cleanup_migrated_source(src, &migration.copied)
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
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
    }

    // 1. Committed Ask -> LocalFile where deleting from Keychain fails MUST still remove
    //    `sessions-v1.json.pre-migration.bak` independently, and subsequent Forget All leaves no tokens.
    let dir1 = TempProfile::new();
    let v1 = Arc::new(BackupAwareVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir1.path())),
        keychain: MemoryVault::new(),
        use_local: std::sync::atomic::AtomicBool::new(false),
    });
    let jf_k = VaultKey::new("srv-bak", "u-bak").unwrap();
    let jf_loc = vault::encode_jellyfin_secret("https://bak.example", "tok-local-bak").unwrap();
    let jf_kc = vault::encode_jellyfin_secret("https://bak.example", "tok-kc-bak").unwrap();
    v1.local.save_token(&jf_k, "u-bak", &jf_loc).unwrap();
    v1.keychain.save_token(&jf_k, "u-bak", &jf_kc).unwrap();
    let mig = vault::prepare_ask_to_local(&v1.keychain, &v1.local, std::slice::from_ref(&jf_k))
        .unwrap();
    let backup_path = dir1.path().join("sessions-v1.json.pre-migration.bak");
    assert!(backup_path.exists());
    // Fail Keychain source deletion during commit: backup must STILL be deleted!
    v1.keychain.set_fail_deletes(true);
    assert!(v1.commit_local_file_migration(&mig).is_err());
    assert!(!backup_path.exists());
    // Once Keychain unlocks, Forget All leaves zero plaintext tokens anywhere on disk.
    v1.keychain.set_fail_deletes(false);
    let store1 = AuthStore::open_at(Some(dir1.path()), v1.clone());
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store1;
            v.forget_all_saved_accounts(false, w, cx);
        });
    });
    vcx.run_until_parked();
    assert!(v1.local.is_empty().unwrap());
    assert_eq!(v1.keychain.load_token(&jf_k).unwrap(), None);

    // 2. While uncommitted recovery backup is still on disk (`!is_local()`), Forget All scrubs
    //    Jellyfin keys from the backup and targeted Seerr forget scrubs only the targeted account.
    let dir2 = TempProfile::new();
    let v2 = Arc::new(BackupAwareVault {
        local: vault::local_file_vault::LocalFileVault::new(Some(dir2.path())),
        keychain: MemoryVault::new(),
        use_local: std::sync::atomic::AtomicBool::new(false),
    });
    let seerr_two = serde_json::to_string(&json!([
        {"address":"https://seerr-a.example","user_id":1,"username":"alice","sid":"sid-a","nickname":"A"},
        {"address":"https://seerr-b.example","user_id":2,"username":"bob","sid":"sid-b","nickname":"B"}
    ]))
    .unwrap();
    v2.local.save_token(&jf_k, "u-bak", &jf_loc).unwrap();
    v2.local
        .save_token(&VaultKey::Seerr, "Seerr", &seerr_two)
        .unwrap();
    v2.local.save_migration_backup().unwrap();
    let backup2 = dir2.path().join("sessions-v1.json.pre-migration.bak");
    assert!(backup2.exists());

    // Forget All scrubs Jellyfin from both live file and backup without harming Seerr.
    let store2 = AuthStore::open_at(Some(dir2.path()), v2.clone());
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = store2;
            v.forget_all_saved_accounts(false, w, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(v2.local.load_token(&jf_k).unwrap(), None);
    let raw_bak_after_jf = std::fs::read_to_string(&backup2).unwrap();
    assert!(!raw_bak_after_jf.contains("tok-local-bak"));
    assert!(raw_bak_after_jf.contains("sid-a") && raw_bak_after_jf.contains("sid-b"));

    // Targeted Seerr forget scrubs ONLY A from both live file and backup, preserving B.
    crate::seerr::saved::forget_unavailable(v2.as_ref(), &[("https://seerr-a.example".into(), 1)])
        .unwrap();
    let raw_bak_after_seerr = std::fs::read_to_string(&backup2).unwrap();
    assert!(!raw_bak_after_seerr.contains("sid-a"));
    assert!(raw_bak_after_seerr.contains("sid-b"));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn orderly_quit_waits_for_delayed_logout_of_newly_authenticated_sessions(
    cx: &mut TestAppContext,
) {
    // Mock Jellyfin server that blocks `/Sessions/Logout` on a barrier so we can prove
    // `prepare_quit` does NOT mark `ready_to_quit` until logout actually completes.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    let (auth_hit_tx, auth_hit_rx) = std::sync::mpsc::channel::<()>();
    let (allow_auth_tx, allow_auth_rx) = std::sync::mpsc::channel::<()>();
    let (logout_hit_tx, logout_hit_rx) = std::sync::mpsc::channel::<()>();
    let (allow_logout_tx, allow_logout_rx) = std::sync::mpsc::channel::<()>();
    let logout_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let logout_done_bg = logout_done.clone();
    let worker = std::thread::spawn(move || {
        let handle = |body: String, wait_rx: Option<std::sync::mpsc::Receiver<()>>, hit_tx: Option<std::sync::mpsc::Sender<()>>, mark_done: bool| {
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
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
            if mark_done {
                logout_done_bg.store(true, std::sync::atomic::Ordering::Release);
            }
        };
        handle(
            json!({"User":{"Id":"u-q","Name":"QuitTest"},"ServerId":"srv-q","AccessToken":"tok-q"}).to_string(),
            Some(allow_auth_rx),
            Some(auth_hit_tx),
            false,
        );
        handle(json!({"Id":"srv-q","ServerName":"QuitSrv"}).to_string(), None, None, false);
        handle(String::new(), Some(allow_logout_rx), Some(logout_hit_tx), true);
    });

    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    let pump_until = |vcx: &mut VisualTestContext,
                      cond: &mut dyn FnMut(&mut VisualTestContext) -> bool| {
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
    let addr_login = addr.clone();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.run_jellyfin_connect(false, false, w, cx, move || {
                Server::login(&addr_login, "QuitTest", "pw").map(Some)
            });
        });
    });
    // Wait until login request reached the mock server, then start orderly quit while auth is in flight.
    pump_until(vcx, &mut |_| auth_hit_rx.try_recv().is_ok());
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            assert!(!v.prepare_quit(cx));
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
        });
    });
    // Let login succeed; the stale handler must hold the mutation lease through `/Sessions/Logout`.
    allow_auth_tx.send(()).unwrap();
    pump_until(vcx, &mut |_| logout_hit_rx.try_recv().is_ok());
    std::thread::sleep(std::time::Duration::from_millis(30));
    vcx.run_until_parked();
    // While logout is still blocked, orderly quit MUST still be waiting!
    assert!(!logout_done.load(std::sync::atomic::Ordering::Acquire));
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
        });
    });
    // Allow logout to finish; now quit completes cleanly AFTER logout finished.
    allow_logout_tx.send(()).unwrap();
    worker.join().unwrap();
    assert!(logout_done.load(std::sync::atomic::Ordering::Acquire));
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| !v.waiting_for_auth_quit && v.ready_to_quit)
    });
    vcx.background_executor.forbid_blocking_threads();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn cancelling_restore_during_mutation_phase_notifies_and_reenables_controls(
    cx: &mut TestAppContext,
) {
    struct BlockingDeleteVault {
        entered_tx: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release_rx: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl Vault for BlockingDeleteVault {
        fn save_token(&self, _: &VaultKey, _: &str, _: &str) -> std::io::Result<()> {
            Ok(())
        }
        fn load_token(&self, _: &VaultKey) -> std::io::Result<Option<String>> {
            Ok(None)
        }
        fn delete_token(&self, _: &VaultKey) -> std::io::Result<()> {
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release_rx.lock().unwrap().take() {
                let _ = rx.recv();
            }
            Ok(())
        }
        fn supported(&self) -> bool {
            true
        }
        fn backend_name(&self) -> &'static str {
            "Keychain"
        }
    }

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let dir = TempProfile::new();
    let vault = Arc::new(BlockingDeleteVault {
        entered_tx: std::sync::Mutex::new(Some(entered_tx)),
        release_rx: std::sync::Mutex::new(Some(release_rx)),
    });
    let (addr, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-can","Name":"Alex"},"ServerId":"srv-can","AccessToken":"tok-can"}),
        ),
        (200, json!({"Id":"srv-can","ServerName":"Home"})),
    ]);
    let srv = Server::login(&addr, "Alex", "pw").unwrap();
    worker.join().unwrap();
    let mut store = AuthStore::open_at(Some(dir.path()), vault);
    store.commit_saved_connection(&srv).unwrap();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    let pump_until = |vcx: &mut VisualTestContext,
                      cond: &mut dyn FnMut(&mut VisualTestContext) -> bool| {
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
    let notified = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notified_obs = notified.clone();
    vcx.update(|w, app| {
        app.observe(&view, move |_, _| {
            notified_obs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .detach();
        view.update(app, |v, cx| {
            v.auth.store = store;
            v.restore_saved_accounts(None, false, w, cx);
        });
    });
    // Wait until Phase 2 holds the mutation lease inside `clear_rejected`.
    pump_until(vcx, &mut |_| entered_rx.try_recv().is_ok());
    // User clicks "Sign in manually" while Phase 2 mutation is active.
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.auth.has_mutation());
            v.cancel_restore(w, cx);
            assert!(!v.auth.restoring);
            assert!(v.auth.has_mutation());
        });
    });
    let notifications_before_release = notified.load(std::sync::atomic::Ordering::SeqCst);
    release_tx.send(()).unwrap();
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| !v.auth.has_mutation())
    });
    vcx.background_executor.forbid_blocking_threads();
    // Stale completion MUST have dropped the lease and notified the view so controls re-enable!
    assert!(notified.load(std::sync::atomic::Ordering::SeqCst) > notifications_before_release);
}

#[test]
fn cancelled_unsaved_login_restores_pending_migration_backup_credential() {
    struct AskBackupVault {
        keychain: MemoryVault,
        local: vault::local_file_vault::LocalFileVault,
    }
    impl Vault for AskBackupVault {
        fn save_token(&self, key: &VaultKey, label: &str, token: &str) -> std::io::Result<()> {
            self.keychain.save_token(key, label, token)
        }
        fn load_token(&self, key: &VaultKey) -> std::io::Result<Option<String>> {
            self.keychain.load_token(key)
        }
        fn delete_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)
        }
        fn forget_token(&self, key: &VaultKey) -> std::io::Result<()> {
            self.keychain.delete_token(key)?;
            self.local.delete_token(key)?;
            self.local.delete_token_from_backup(key)?;
            self.local.cleanup_staging_files()
        }
        fn snapshot_token(
            &self,
            key: &VaultKey,
            include_inactive: bool,
        ) -> std::io::Result<vault::TokenSnapshot> {
            let active = self.keychain.load_token(key)?;
            let inactive_local = if include_inactive {
                self.local.load_token(key)?
            } else {
                None
            };
            let inactive_backup = if include_inactive {
                self.local.load_token_from_backup(key)?
            } else {
                None
            };
            Ok(vault::TokenSnapshot {
                active,
                inactive_local,
                inactive_keychain: None,
                inactive_backup,
            })
        }
        fn restore_token_snapshot(
            &self,
            key: &VaultKey,
            label: &str,
            snapshot: &vault::TokenSnapshot,
        ) -> std::io::Result<()> {
            let mut first_err = match &snapshot.active {
                Some(prev) => self.keychain.save_token(key, label, prev).err(),
                None => self.keychain.delete_token(key).err(),
            };
            if let Some(old_local) = &snapshot.inactive_local
                && let Err(err) = self.local.save_token(key, label, old_local)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if let Some(old_backup) = &snapshot.inactive_backup
                && let Err(err) = self.local.save_token_to_backup(key, old_backup)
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

    let dir = TempProfile::new();
    let (addr, worker) = mock_jellyfin(vec![
        (
            200,
            json!({"User":{"Id":"u-bak","Name":"Alex"},"ServerId":"srv-bak","AccessToken":"tok-new-unsaved"}),
        ),
        (200, json!({"Id":"srv-bak","ServerName":"Home"})),
    ]);
    let srv = Server::login(&addr, "Alex", "pw").unwrap();
    worker.join().unwrap();

    let v = AskBackupVault {
        keychain: MemoryVault::new(),
        local: vault::local_file_vault::LocalFileVault::new(Some(dir.path())),
    };
    let key = VaultKey::new("srv-bak", "u-bak").unwrap();
    let original = vault::encode_jellyfin_secret(&addr, "tok-original-in-backup").unwrap();
    // Simulate a pending recovery backup where the live file no longer holds the token
    // and Keychain is empty, leaving `sessions-v1.json.pre-migration.bak` as the sole copy.
    v.local.save_token(&key, "Alex", &original).unwrap();
    v.local.save_migration_backup().unwrap();
    v.local.delete_token(&key).unwrap();
    assert_eq!(v.load_token(&key).unwrap(), None);
    assert_eq!(v.local.load_token(&key).unwrap(), None);
    assert_eq!(
        v.local.load_token_from_backup(&key).unwrap().as_deref(),
        Some(original.as_str())
    );

    // Unsaved login with no metadata (`had_saved = false`) must NOT treat the snapshot as empty:
    // it snapshots the backup copy, scrubs it on apply, and restores it cleanly on rollback.
    let change = super::TokenChange::apply(&v, &srv, false, false)
        .unwrap()
        .expect("backup-only credential must produce a rollbackable TokenChange");
    assert_eq!(v.local.load_token_from_backup(&key).unwrap(), None);
    change.rollback(&v).unwrap();
    assert_eq!(
        v.local.load_token_from_backup(&key).unwrap().as_deref(),
        Some(original.as_str())
    );
    // Subsequent migration recovery restores the exact original local credential.
    assert!(v.local.restore_migration_backup().unwrap());
    assert_eq!(
        v.local.load_token(&key).unwrap().as_deref(),
        Some(original.as_str())
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn detached_logout_completion_notifies_surviving_view_and_reenables_controls(
    cx: &mut TestAppContext,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    let (auth_hit_tx, auth_hit_rx) = std::sync::mpsc::channel::<()>();
    let (allow_auth_tx, allow_auth_rx) = std::sync::mpsc::channel::<()>();
    let (logout_hit_tx, logout_hit_rx) = std::sync::mpsc::channel::<()>();
    let (allow_logout_tx, allow_logout_rx) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        let handle = |body: String,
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
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
        };
        handle(
            json!({"User":{"Id":"u-not","Name":"Notify"},"ServerId":"srv-not","AccessToken":"tok-not"}).to_string(),
            Some(auth_hit_tx),
            Some(allow_auth_rx),
        );
        handle(json!({"Id":"srv-not","ServerName":"NotifySrv"}).to_string(), None, None);
        handle(String::new(), Some(logout_hit_tx), Some(allow_logout_rx));
    });

    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    let pump_until = |vcx: &mut VisualTestContext,
                      cond: &mut dyn FnMut(&mut VisualTestContext) -> bool| {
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
    let notified = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notified_obs = notified.clone();
    let addr_login = addr.clone();
    vcx.update(|w, app| {
        app.observe(&view, move |_, _| {
            notified_obs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .detach();
        view.update(app, |v, cx| {
            v.connection_panel_changed(Some("jellyfin"), w, cx);
            v.run_jellyfin_connect(false, true, w, cx, move || {
                Server::login(&addr_login, "Notify", "pw").map(Some)
            });
        });
    });
    pump_until(vcx, &mut |_| auth_hit_rx.try_recv().is_ok());
    // Dismiss the settings panel while login is in flight so completion becomes stale
    // and routes `/Sessions/Logout` through `detach_mutation_work`.
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.connection_panel_changed(None, w, cx);
        });
    });
    allow_auth_tx.send(()).unwrap();
    pump_until(vcx, &mut |_| logout_hit_rx.try_recv().is_ok());
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            assert!(v.auth.has_mutation());
        });
    });
    let before_release = notified.load(std::sync::atomic::Ordering::SeqCst);
    allow_logout_tx.send(()).unwrap();
    worker.join().unwrap();
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| !v.auth.has_mutation())
            && notified.load(std::sync::atomic::Ordering::SeqCst) > before_release
    });
    vcx.background_executor.forbid_blocking_threads();
    assert!(notified.load(std::sync::atomic::Ordering::SeqCst) > before_release);
}
