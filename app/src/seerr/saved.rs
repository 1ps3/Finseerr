//! The origin, account identity and signed cookie live together in the OS
//! vault. A settings-file edit can never redirect a restored cookie.
use super::{Seerr, SignIn};
use crate::connect::vault::{Vault, VaultKey};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    address: String,
    user_id: u64,
    username: String,
    sid: String,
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

fn load(vault: &dyn Vault) -> io::Result<Vec<Saved>> {
    match vault.load_token(&VaultKey::Seerr)? {
        None => Ok(vec![]),
        Some(raw) => parse(&raw),
    }
}

// Account changes are serialized by the Seerr settings panel. Keep the most
// recently saved account first, retaining offline accounts across restarts.
pub(crate) fn update(vault: &dyn Vault, client: &Seerr, save: Option<&str>) -> io::Result<()> {
    let mut records = load(vault)?;
    let before = records.len();
    records.retain(|r| r.address != client.name || r.user_id != client.user_id);
    if let Some(username) = save {
        let sid = client
            .cookie
            .to_str()
            .ok()
            .and_then(|s| s.strip_prefix("connect.sid="))
            .and_then(|s| s.split(';').next())
            .ok_or(io::ErrorKind::InvalidData)?;
        records.insert(
            0,
            Saved {
                address: client.name.clone(),
                user_id: client.user_id,
                username: username.into(),
                sid: sid.into(),
            },
        );
    } else if records.len() == before {
        return Ok(());
    }
    write(vault, &records)
}

fn write(vault: &dyn Vault, records: &[Saved]) -> io::Result<()> {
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
    let mut records = load(vault)?;
    records.retain(|record| {
        !unavailable
            .iter()
            .any(|(name, id)| name == &record.address && *id == record.user_id)
    });
    write(vault, &records)
}

#[derive(Default)]
pub(crate) struct Restored {
    pub accounts: Vec<(Seerr, String)>,
    pub unavailable: Vec<(String, u64)>,
    pub vault_error: bool,
}

pub(crate) fn restore(vault: &dyn Vault) -> Restored {
    let mut result = Restored::default();
    let Ok(records) = load(vault) else {
        result.vault_error = true;
        return result;
    };
    for record in records {
        let auth = SignIn::Resume {
            sid: &record.sid,
            user_id: record.user_id,
        };
        match Seerr::connect(&record.address, auth) {
            Ok(client) => result.accounts.push((client, record.username)),
            Err(_) => result.unavailable.push((record.address, record.user_id)),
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
}
