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
    // Bare unbound tokens must be rejected; Jellyfin tokens must be server-address-bound.
    assert!(mem.save_token(&key, "Alex", "valid-token-123").is_err());
    let bound =
        vault::encode_jellyfin_secret("https://jellyfin.example", "valid-token-123").unwrap();
    mem.save_token(&key, "Alex", &bound).unwrap();
    assert_eq!(
        mem.load_token(&key).unwrap().as_deref(),
        Some(bound.as_str())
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
    let secret = vault::encode_jellyfin_secret(&server.address(), server.token()).unwrap();
    vault.save_token(&key, server.username(), &secret).unwrap();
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
    let encoded = vault::encode_jellyfin_secret(&server.address(), server.token()).unwrap();
    vault.save_token(&key, "Alex", &encoded).unwrap();

    let mut store = AuthStore::open_at(Some(dir.path()), vault.clone());
    store.commit_saved_connection(&server).unwrap();
    let saved = store.saved_accounts().to_vec();

    // Wrong server ID: unavailable, token kept in vault and never sent on wire.
    let mismatch = restore_accounts(saved.clone(), vault.clone());
    assert!(mismatch.connected.is_empty());
    assert!(mismatch.revoked.is_empty());
    assert_eq!(mismatch.unavailable.len(), 1);
    assert_eq!(vault.get_raw(&key).as_deref(), Some(encoded.as_str()));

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
    let prior = vault::encode_jellyfin_secret(&address, "tok-prior").unwrap();
    vault.save_token(&key, "Alex", &prior).unwrap();
    for save in [true, false] {
        let change = TokenChange::apply(&vault, &server, save, true)
            .unwrap()
            .unwrap();
        let stored = vault
            .get_raw(&key)
            .map(|raw| vault::decode_jellyfin_secret(&raw).unwrap());
        assert_eq!(
            stored,
            save.then(|| (address.clone(), "tok-new".to_owned()))
        );
        change.rollback(&vault).unwrap();
        assert_eq!(vault.get_raw(&key).as_deref(), Some(prior.as_str()));
    }
    vault.set_fail_deletes(true);
    assert!(TokenChange::apply(&vault, &server, false, true).is_err());
    assert_eq!(vault.get_raw(&key).as_deref(), Some(prior.as_str()));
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
    let secret =
        vault::encode_jellyfin_secret(&saved_server.address(), saved_server.token()).unwrap();
    vault.save_token(&key, "Sam", &secret).unwrap();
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
        assert_eq!(stored, (address.clone(), "tok-persist-9".to_owned()));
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
fn legacy_bare_jellyfin_token_is_rejected_and_revoked_on_restore() {
    let dir = TempProfile::new();
    let vault = Arc::new(MemoryVault::new());
    let key = VaultKey::new("main", "me").unwrap();
    vault.insert_raw(key.clone(), "bare-unbound-token".into());
    let account = store::SavedAccount {
        server_id: "main".into(),
        user_id: "me".into(),
        device_id: "dev-1".into(),
        address: "https://real.example.com".into(),
        server_name: "Home".into(),
        username: "Alex".into(),
        nickname: String::new(),
    };
    let mut batch = restore_accounts(vec![account.clone()], vault.clone());
    assert!(batch.connected.is_empty());
    assert_eq!(batch.revoked, vec!["main:me".to_string()]);
    store::clear_rejected(&mut batch, &[account], vault.as_ref());
    assert_eq!(vault.len(), 0);
    drop(dir);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn forget_all_clears_unindexed_os_vault_jellyfin_keys(cx: &mut TestAppContext) {
    let vault = Arc::new(MemoryVault::new());
    let unindexed = VaultKey::new("srv-orphan", "u-orphan").unwrap();
    let secret = vault::encode_jellyfin_secret("https://jf.example", "tok-orphan").unwrap();
    vault.save_token(&unindexed, "Orphan", &secret).unwrap();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.auth.store = AuthStore::open_at(None, vault.clone());
            assert!(v.auth.store.saved_accounts().is_empty());
            v.forget_all_saved_accounts(false, w, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(vault.len(), 0);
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
    saved_seerr.apply_nickname("Saved Seerr".into());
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
            let saved = v.catalog.requested_summary(&saved_req).unwrap();
            assert_eq!(saved.label, "Requested");
            assert_eq!(saved.tooltip, "Requested from Saved Seerr · tester");
            assert_eq!(saved.first_connection, Some(0));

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
fn startup_forget_does_not_silently_cancel_restore_while_mutation_active(cx: &mut TestAppContext) {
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
fn orderly_quit_waits_for_delayed_logout_of_newly_authenticated_sessions(cx: &mut TestAppContext) {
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
        let handle = |body: String,
                      wait_rx: Option<std::sync::mpsc::Receiver<()>>,
                      hit_tx: Option<std::sync::mpsc::Sender<()>>,
                      mark_done: bool| {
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
            json!({"User":{"Id":"u-q","Name":"QuitTest"},"ServerId":"srv-q","AccessToken":"tok-q"})
                .to_string(),
            Some(allow_auth_rx),
            Some(auth_hit_tx),
            false,
        );
        handle(
            json!({"Id":"srv-q","ServerName":"QuitSrv"}).to_string(),
            None,
            None,
            false,
        );
        handle(
            String::new(),
            Some(allow_logout_rx),
            Some(logout_hit_tx),
            true,
        );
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
        handle(
            json!({"Id":"srv-not","ServerName":"NotifySrv"}).to_string(),
            None,
            None,
        );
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

    // Also verify stale `Err(...)` and stale `Ok(None)` (pending Quick Connect) after an
    // epoch change release the mutation lease AND notify the surviving view.
    for outcome in [Err("Auth failed".to_string()), Ok(None)] {
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (allow_tx, allow_rx) = std::sync::mpsc::channel::<()>();
        vcx.background_executor.allow_blocking_threads();
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.run_jellyfin_connect(false, true, w, cx, move || {
                    let _ = started_tx.send(());
                    let _ = allow_rx.recv();
                    outcome
                });
            });
        });
        pump_until(vcx, &mut |_| started_rx.try_recv().is_ok());
        // Change epoch via navigation while auth is in flight.
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                assert!(v.auth.has_mutation());
            });
        });
        let before = notified.load(std::sync::atomic::Ordering::SeqCst);
        allow_tx.send(()).unwrap();
        pump_until(vcx, &mut |vcx| {
            view.read_with(vcx, |v, _| !v.auth.has_mutation())
                && notified.load(std::sync::atomic::Ordering::SeqCst) > before
        });
        vcx.background_executor.forbid_blocking_threads();
        assert!(notified.load(std::sync::atomic::Ordering::SeqCst) > before);
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn orderly_quit_waits_for_superseded_jellyfin_relogin_and_unsaved_disconnect_logouts(
    cx: &mut TestAppContext,
) {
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

    let make_blocking_logout_server = |srv_id: &'static str, user_id: &'static str| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let (logout_hit_tx, logout_hit_rx) = std::sync::mpsc::channel::<()>();
        let (allow_logout_tx, allow_logout_rx) = std::sync::mpsc::channel::<()>();
        let logout_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let logout_done_bg = logout_done.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = stop.clone();
        listener.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            let mut login_seq = 0u32;
            let mut first_logout = Some((logout_hit_tx, allow_logout_rx));
            let mut logout_threads = Vec::new();
            while !stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                let (mut s, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = s.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                if first.contains("AuthenticateByName") {
                    login_seq += 1;
                    let body = json!({
                        "User": {"Id": user_id, "Name": "Alex"},
                        "ServerId": srv_id,
                        "AccessToken": format!("tok-{srv_id}-{login_seq}")
                    })
                    .to_string();
                    let _ = std::io::Write::write_all(
                        &mut s,
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                } else if first.contains("/System/Info") {
                    let body = json!({"Id": srv_id, "ServerName": srv_id}).to_string();
                    let _ = std::io::Write::write_all(
                        &mut s,
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                } else if first.contains("Sessions/Logout") {
                    if let Some((hit_tx, allow_rx)) = first_logout.take() {
                        let done_flag = logout_done_bg.clone();
                        logout_threads.push(std::thread::spawn(move || {
                            let _ = hit_tx.send(());
                            let _ = allow_rx.recv();
                            let _ = std::io::Write::write_all(
                                &mut s,
                                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            done_flag.store(true, std::sync::atomic::Ordering::Release);
                        }));
                    } else {
                        let _ = std::io::Write::write_all(
                            &mut s,
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                } else {
                    let body = r#"{"Items":[]}"#;
                    let _ = std::io::Write::write_all(
                        &mut s,
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                }
            }
            for t in logout_threads {
                let _ = t.join();
            }
        });
        (
            addr,
            logout_hit_rx,
            allow_logout_tx,
            logout_done,
            stop,
            worker,
        )
    };

    // Part 1: Normal Jellyfin replacement re-login (`connected_batch`) tracks old session logout.
    let (addr1, logout_hit_rx1, allow_logout_tx1, logout_done1, stop1, worker1) =
        make_blocking_logout_server("srv-rep", "u-rep");
    let old_srv = Server::login(&addr1, "Alex", "pw").unwrap();
    let new_srv = Server::login(&addr1, "Alex", "pw").unwrap();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.library.push_account_for_test(old_srv);
            v.connected_batch(vec![new_srv], w, cx);
        });
    });
    pump_until(vcx, &mut |_| logout_hit_rx1.try_recv().is_ok());
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            assert!(!v.prepare_quit(cx));
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
        });
    });
    std::thread::sleep(std::time::Duration::from_millis(30));
    vcx.run_until_parked();
    assert!(!logout_done1.load(std::sync::atomic::Ordering::Acquire));
    vcx.update(|_, app| {
        let v = view.read(app);
        assert!(v.waiting_for_auth_quit);
        assert!(!v.ready_to_quit);
    });
    allow_logout_tx1.send(()).unwrap();
    pump_until(vcx, &mut |vcx| {
        logout_done1.load(std::sync::atomic::Ordering::Acquire)
            && view.read_with(vcx, |v, _| !v.waiting_for_auth_quit && v.ready_to_quit)
    });
    stop1.store(true, std::sync::atomic::Ordering::Release);
    worker1.join().unwrap();
    vcx.background_executor.forbid_blocking_threads();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn orderly_quit_waits_for_unsaved_jellyfin_disconnect_logout(cx: &mut TestAppContext) {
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
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr2 = format!("http://{}", listener.local_addr().unwrap());
    let (logout_hit_tx2, logout_hit_rx2) = std::sync::mpsc::channel::<()>();
    let (allow_logout_tx2, allow_logout_rx2) = std::sync::mpsc::channel::<()>();
    let logout_done2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let logout_done_bg = logout_done2.clone();
    let stop2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = stop2.clone();
    listener.set_nonblocking(true).unwrap();
    let worker2 = std::thread::spawn(move || {
        let mut first_logout = Some((logout_hit_tx2, allow_logout_rx2));
        let mut logout_threads = Vec::new();
        while !stop_bg.load(std::sync::atomic::Ordering::Acquire) {
            let (mut s, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            let _ = s.set_nonblocking(false);
            let mut buf = [0u8; 4096];
            let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            if first.contains("AuthenticateByName") {
                let body = json!({
                    "User": {"Id": "u-disc", "Name": "Alex"},
                    "ServerId": "srv-disc",
                    "AccessToken": "tok-disc"
                })
                .to_string();
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            } else if first.contains("/System/Info") {
                let body = json!({"Id": "srv-disc", "ServerName": "srv-disc"}).to_string();
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            } else if first.contains("Sessions/Logout") {
                if let Some((hit_tx, allow_rx)) = first_logout.take() {
                    let done_flag = logout_done_bg.clone();
                    logout_threads.push(std::thread::spawn(move || {
                        let _ = hit_tx.send(());
                        let _ = allow_rx.recv();
                        let _ = std::io::Write::write_all(
                            &mut s,
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        done_flag.store(true, std::sync::atomic::Ordering::Release);
                    }));
                }
            } else {
                let body = r#"{"Items":[]}"#;
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        }
        for t in logout_threads {
            let _ = t.join();
        }
    });
    let disc_srv = Server::login(&addr2, "Alex", "pw").unwrap();
    let disc_id = disc_srv.id.clone();
    let (view2, vcx2) = crate::tests::setup(cx);
    vcx2.background_executor.allow_blocking_threads();
    vcx2.update(|w, app| {
        view2.update(app, |v, cx| {
            v.library.push_account_for_test(disc_srv);
            v.disconnect_jellyfin_account(&disc_id, w, cx);
        });
    });
    pump_until(vcx2, &mut |_| logout_hit_rx2.try_recv().is_ok());
    vcx2.update(|_, app| {
        view2.update(app, |v, cx| {
            assert!(!v.prepare_quit(cx));
            assert!(v.waiting_for_auth_quit);
            assert!(!v.ready_to_quit);
        });
    });
    std::thread::sleep(std::time::Duration::from_millis(30));
    vcx2.run_until_parked();
    assert!(!logout_done2.load(std::sync::atomic::Ordering::Acquire));
    vcx2.update(|_, app| {
        let v = view2.read(app);
        assert!(v.waiting_for_auth_quit);
        assert!(!v.ready_to_quit);
    });
    allow_logout_tx2.send(()).unwrap();
    pump_until(vcx2, &mut |vcx| {
        logout_done2.load(std::sync::atomic::Ordering::Acquire)
            && view2.read_with(vcx, |v, _| !v.waiting_for_auth_quit && v.ready_to_quit)
    });
    stop2.store(true, std::sync::atomic::Ordering::Release);
    worker2.join().unwrap();
    vcx2.background_executor.forbid_blocking_threads();
}
