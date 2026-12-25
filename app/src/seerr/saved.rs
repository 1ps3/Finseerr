//! The origin, account identity and signed cookie live together in the OS
//! vault. A settings-file edit can never redirect a restored cookie.
use super::{Seerr, SignIn};
use crate::connect::vault::{Vault, VaultKey};
use serde::{Deserialize, Serialize};
use std::{io, sync::Mutex};

static VAULT_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn is_safe_auto_restore(address: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(address) else {
        return false;
    };
    match url.scheme() {
        "https" => true,
        "http" => match url.host_str() {
            Some(host) if host.eq_ignore_ascii_case("localhost") => true,
            Some(host) => host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback()),
            None => false,
        },
        _ => false,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    address: String,
    user_id: u64,
    username: String,
    sid: String,
    #[serde(default)]
    nickname: String,
}

fn parse(raw: &str) -> io::Result<Vec<Saved>> {
    let records: Vec<Saved> = serde_json::from_str(raw).map_err(|_| io::ErrorKind::InvalidData)?;
    for r in &records {
        if r.user_id == 0
            || r.username.is_empty()
            || crate::jellyfin::normalize_address(&r.address).as_ref() != Ok(&r.address)
            || r.sid.is_empty()
            || r.sid.len() > 4096
            || !r.sid.bytes().all(|c| c.is_ascii_graphic() && c != b';')
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(records)
}

pub(crate) fn validate(raw: &str) -> io::Result<()> {
    parse(raw).map(drop)
}

/// Merge two serialized Seerr session arrays by normalized `(address, user_id)`.
/// Records in `primary_raw` take precedence on conflicts; disjoint records in
/// `secondary_raw` are preserved after them. Returns `(merged_json, added_any)`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn merge_serialized(primary_raw: &str, secondary_raw: &str) -> io::Result<(String, bool)> {
    let mut merged = parse(primary_raw)?;
    let secondary = parse(secondary_raw)?;
    let mut added_any = false;
    for record in secondary {
        if !merged.iter().any(|existing| {
            existing.address == record.address && existing.user_id == record.user_id
        }) {
            merged.push(record);
            added_any = true;
        }
    }
    let encoded = serde_json::to_string(&merged)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))?;
    validate(&encoded)?;
    Ok((encoded, added_any))
}

/// Remove from `target_raw` any Seerr records whose `(address, user_id, sid)`
/// matches an entry in `reference_raw`. Preserves both disjoint accounts and
/// accounts whose local session cookie differs from Keychain's cookie.
/// Returns `Ok(None)` when no records remain.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn remove_identical_in(
    target_raw: &str,
    reference_raw: &str,
) -> io::Result<Option<String>> {
    let mut target = parse(target_raw)?;
    let reference = parse(reference_raw)?;
    target.retain(|record| {
        !reference.iter().any(|ref_rec| {
            ref_rec.address == record.address
                && ref_rec.user_id == record.user_id
                && ref_rec.sid == record.sid
        })
    });
    if target.is_empty() {
        return Ok(None);
    }
    let encoded = serde_json::to_string(&target)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))?;
    validate(&encoded)?;
    Ok(Some(encoded))
}

/// Remove only the specified `(address, user_id)` Seerr records from `store`,
/// preserving all unrelated saved Seerr accounts.
pub(crate) fn remove_accounts_from_store<V: Vault + ?Sized>(
    store: &V,
    targets: &[(String, u64)],
) -> io::Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    let Some(raw) = store.load_token(&VaultKey::Seerr)? else {
        return Ok(());
    };
    let mut records = parse(&raw)?;
    let before = records.len();
    records.retain(|record| {
        !targets
            .iter()
            .any(|(name, id)| name == &record.address && *id == record.user_id)
    });
    if records.len() == before {
        return Ok(());
    }
    write(store, &records)
}

fn load(vault: &dyn Vault) -> io::Result<Vec<Saved>> {
    match vault.load_token(&VaultKey::Seerr)? {
        None => Ok(vec![]),
        Some(raw) => parse(&raw),
    }
}

// Account changes are serialized by the Seerr settings panel. Keep the most
// recently saved account first, retaining offline accounts across restarts.
pub(crate) fn update(vault: &dyn Vault, client: &Seerr, save: Option<&str>) -> io::Result<()> {
    update_with_nickname(vault, client, save.map(|u| (u, "")))
}

pub(crate) fn update_with_nickname(
    vault: &dyn Vault,
    client: &Seerr,
    save: Option<(&str, &str)>,
) -> io::Result<()> {
    let _guard = VAULT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((username, nick)) = save else {
        return vault.forget_seerr_accounts(&[(client.name.clone(), client.user_id)]);
    };
    let mut records = load(vault)?;
    let existing_nick = records
        .iter()
        .find(|r| r.address == client.name && r.user_id == client.user_id)
        .map(|r| r.nickname.clone())
        .unwrap_or_default();
    records.retain(|r| r.address != client.name || r.user_id != client.user_id);
    let sid = client
        .cookie
        .to_str()
        .ok()
        .and_then(|s| s.strip_prefix("connect.sid="))
        .and_then(|s| s.split(';').next())
        .ok_or(io::ErrorKind::InvalidData)?;
    let nickname = if nick.trim().is_empty() {
        existing_nick
    } else {
        nick.trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect()
    };
    records.insert(
        0,
        Saved {
            address: client.name.clone(),
            user_id: client.user_id,
            username: username.into(),
            sid: sid.into(),
            nickname,
        },
    );
    write(vault, &records)
}

pub(crate) fn set_nickname(vault: &dyn Vault, client: &Seerr, nickname: &str) -> io::Result<()> {
    let _guard = VAULT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut records = load(vault)?;
    let clean: String = nickname
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    if let Some(entry) = records
        .iter_mut()
        .find(|r| r.address == client.name && r.user_id == client.user_id)
    {
        entry.nickname = clean;
        write(vault, &records)?;
    }
    Ok(())
}

fn write<V: Vault + ?Sized>(vault: &V, records: &[Saved]) -> io::Result<()> {
    if records.is_empty() {
        vault.delete_token(&VaultKey::Seerr)
    } else {
        vault.save_token(&VaultKey::Seerr, "Seerr", &serde_json::to_string(records)?)
    }
}

pub(crate) fn forget_unavailable(
    vault: &dyn Vault,
    unavailable: &[(String, u64)],
) -> io::Result<()> {
    let _guard = VAULT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    vault.forget_seerr_accounts(unavailable)
}

#[derive(Default)]
pub(crate) struct Restored {
    pub accounts: Vec<(Seerr, String, String)>,
    pub unavailable: Vec<(String, u64)>,
    pub vault_error: bool,
}

pub(crate) fn restore(vault: &dyn Vault) -> Restored {
    let mut result = Restored::default();
    let records = {
        let _guard = VAULT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match load(vault) {
            Ok(records) => records,
            Err(_) => {
                result.vault_error = true;
                return result;
            }
        }
    };
    let outcomes: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = records
            .into_iter()
            .map(|record| {
                scope.spawn(move || {
                    if !is_safe_auto_restore(&record.address) {
                        return Err((record.address, record.user_id));
                    }
                    let auth = SignIn::Resume {
                        sid: &record.sid,
                        user_id: record.user_id,
                    };
                    match Seerr::connect(&record.address, auth) {
                        Ok(client) => Ok((client, record.username, record.nickname)),
                        Err(_) => Err((record.address, record.user_id)),
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });
    for outcome in outcomes {
        match outcome {
            Ok(entry) => result.accounts.push(entry),
            Err(failed) => result.unavailable.push(failed),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect::vault::MemoryVault, seerr::tests::mock};
    use serde_json::json;

    #[test]
    fn restart_uses_only_the_signed_cookie_and_a_fresh_challenge() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (
                200,
                "Set-Cookie: _csrf=new; HttpOnly\r\nSet-Cookie: XSRF-TOKEN=fresh\r\n",
                json!({"initialized":true}),
            ),
            (200, "", json!({"id":5,"permissions":17})),
        ]);
        let vault = MemoryVault::new();
        let api = Seerr::login(&url, "tester", "do-not-save", false).unwrap();
        assert!(restore(&vault).accounts.is_empty());
        update(&vault, &api, Some("tester")).unwrap();
        let raw = vault.get_raw(&VaultKey::Seerr).unwrap();
        assert!(!raw.contains("do-not-save"));
        let restored = restore(&vault);
        assert!(restored.unavailable.is_empty() && !restored.vault_error);
        let client = &restored.accounts[0].0;
        assert_eq!(client.permissions, 17);
        assert!(client.same_session(&api));
        assert!(client.saved);
        let requests = worker.join().unwrap();
        assert!(!requests[3].0.to_lowercase().contains("cookie:"));
        assert!(requests[4].0.contains("connect.sid=s%3Atest; _csrf=new"));
        assert!(requests[4].0.starts_with("GET "));
        vault.set_fail_deletes(true);
        assert!(update(&vault, client, None).is_err());
        vault.set_fail_deletes(false);
        update(&vault, client, None).unwrap();
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn no_reconnect_on_identity_change_or_outage_and_no_silent_data_loss() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized":true})),
            (200, "Set-Cookie: connect.sid=test\r\n", json!({"id":2})),
            (200, "", json!({"id":2})),
            (200, "", json!({"initialized":true})),
            (200, "", json!({"id":3})),
            (503, "", json!({})),
            (200, "", json!({"initialized":true})),
            (401, "", json!({})),
        ]);
        let api = Seerr::login(&url, "tester", "password", true).unwrap();
        let vault = MemoryVault::new();
        update(&vault, &api, Some("tester")).unwrap();
        for _ in 0..3 {
            let batch = restore(&vault);
            assert_eq!(batch.unavailable.len(), 1);
            assert!(batch.accounts.is_empty());
            assert_eq!(vault.len(), 1);
        }
        worker.join().unwrap();
        let bad = vault
            .get_raw(&VaultKey::Seerr)
            .unwrap()
            .replace("\"sid\":\"test\"", "\"sid\":\"foo;other=bad\"");
        assert!(validate(&bad).is_err());
        forget_unavailable(&vault, &[(url, 2)]).unwrap();
        assert_eq!(vault.len(), 0);
    }

    #[test]
    fn non_loopback_http_is_not_auto_restored() {
        assert!(is_safe_auto_restore("https://seerr.example.com"));
        assert!(is_safe_auto_restore("http://127.0.0.1:5055"));
        assert!(is_safe_auto_restore("http://localhost:5055"));
        assert!(is_safe_auto_restore("http://[::1]:5055"));
        assert!(!is_safe_auto_restore("http://192.168.1.50:5055"));
        assert!(!is_safe_auto_restore("http://seerr.lan:5055"));

        let vault = MemoryVault::new();
        vault
            .save_token(
                &VaultKey::Seerr,
                "Seerr",
                r#"[{"address":"http://192.168.1.50:5055","user_id":7,"username":"u","sid":"abc"}]"#,
            )
            .unwrap();
        let batch = restore(&vault);
        assert!(batch.accounts.is_empty());
        assert!(!batch.vault_error);
        assert_eq!(
            batch.unavailable,
            vec![("http://192.168.1.50:5055".to_owned(), 7)]
        );
    }
}
