//! Profile-local non-secret Jellyfin connection metadata and startup restore logic.
//! Only server addresses and non-secret account identifiers live on disk here.
//! Session tokens live exclusively in the OS credential vault; passwords are never saved.

use super::vault::{self, Vault, VaultKey};
use crate::jellyfin::{RestoreError, Server, normalize_address, valid_id};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

const FILE_NAME: &str = "jellyfin-accounts-v1.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_REMEMBERED_ADDRESSES: usize = 16;
const MAX_SAVED_ACCOUNTS: usize = 16;
const MAX_METADATA_BYTES: u64 = 128 * 1024;
const MAX_DISPLAY_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RememberedAddress {
    pub(crate) address: String,
    #[serde(default)]
    pub(crate) name: String,
}

impl RememberedAddress {
    pub(crate) fn display_label(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() || name == self.address {
            self.address.clone()
        } else {
            format!("{name}  ·  {}", self.address)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedAccount {
    pub(crate) server_id: String,
    pub(crate) user_id: String,
    pub(crate) device_id: String,
    pub(crate) address: String,
    #[serde(default)]
    pub(crate) server_name: String,
    #[serde(default)]
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) nickname: String,
}

impl SavedAccount {
    pub(crate) fn account_id(&self) -> String {
        format!("{}:{}", self.server_id, self.user_id)
    }

    pub(crate) fn vault_key(&self) -> io::Result<VaultKey> {
        VaultKey::new(&self.server_id, &self.user_id)
    }

    pub(crate) fn display_label(&self) -> String {
        let server = if !self.nickname.trim().is_empty() {
            self.nickname.trim()
        } else if !self.server_name.trim().is_empty() {
            self.server_name.trim()
        } else {
            "Jellyfin"
        };
        let user = self.username.trim();
        if user.is_empty() {
            server.to_owned()
        } else {
            format!("{server}  ·  {user}")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Metadata {
    pub(crate) version: u32,
    pub(crate) addresses: Vec<RememberedAddress>,
    pub(crate) accounts: Vec<SavedAccount>,
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub(crate) nicknames: std::collections::HashMap<String, String>,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            addresses: Vec::new(),
            accounts: Vec::new(),
            nicknames: std::collections::HashMap::new(),
        }
    }
}

fn sanitize_text(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .take(MAX_DISPLAY_CHARS)
        .collect()
}

fn validate_metadata(raw: Metadata) -> io::Result<Metadata> {
    if raw.version != SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported saved Jellyfin metadata schema",
        ));
    }
    let mut seen_addresses = HashSet::new();
    let mut addresses = Vec::new();
    for entry in raw.addresses {
        let Ok(address) = normalize_address(&entry.address) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid remembered server address",
            ));
        };
        if seen_addresses.insert(address.clone()) && addresses.len() < MAX_REMEMBERED_ADDRESSES {
            addresses.push(RememberedAddress {
                address,
                name: sanitize_text(&entry.name),
            });
        }
    }
    let mut seen_accounts = HashSet::new();
    let mut accounts = Vec::new();
    for entry in raw.accounts {
        if ![&entry.server_id, &entry.user_id, &entry.device_id]
            .into_iter()
            .all(|value| valid_id(value))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid saved Jellyfin account identifier",
            ));
        }
        let Ok(address) = normalize_address(&entry.address) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid saved Jellyfin server address",
            ));
        };
        let id = format!("{}:{}", entry.server_id, entry.user_id);
        if seen_accounts.insert(id) && accounts.len() < MAX_SAVED_ACCOUNTS {
            accounts.push(SavedAccount {
                server_id: entry.server_id,
                user_id: entry.user_id,
                device_id: entry.device_id,
                address,
                server_name: sanitize_text(&entry.server_name),
                username: sanitize_text(&entry.username),
                nickname: sanitize_text(&entry.nickname),
            });
        }
    }
    let mut nicknames = std::collections::HashMap::new();
    for (id, value) in raw.nicknames {
        let clean = sanitize_text(&value);
        if !clean.is_empty() && nicknames.len() < MAX_SAVED_ACCOUNTS * 4 {
            nicknames.insert(id, clean);
        }
    }
    Ok(Metadata {
        version: SCHEMA_VERSION,
        addresses,
        accounts,
        nicknames,
    })
}

fn profile_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    #[cfg(not(windows))]
    let root = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support"))?;
    Some(root.join(crate::ID.product))
}

fn read_metadata(dir: &Path) -> io::Result<Metadata> {
    let path = dir.join(FILE_NAME);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Metadata::default()),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid saved Jellyfin metadata file",
        ));
    }
    if meta.len() > MAX_METADATA_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Saved Jellyfin metadata file is too large",
        ));
    }
    let bytes = fs::read(path)?;
    let parsed: Metadata = serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Corrupt Jellyfin metadata"))?;
    validate_metadata(parsed)
}

fn save_metadata(dir: &Path, metadata: &Metadata) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let dir_meta = fs::symlink_metadata(dir)?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Invalid FinSeerr profile directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let dest = dir.join(FILE_NAME);
    if let Ok(meta) = fs::symlink_metadata(&dest)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Refusing to overwrite symlinked Jellyfin metadata file",
        ));
    }
    let temp = dir.join(format!(
        ".{FILE_NAME}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let write_result = (|| -> io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&temp)?;
        serde_json::to_writer_pretty(&mut file, metadata)
            .map_err(|_| io::Error::other("Could not serialize saved Jellyfin metadata"))?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &dest)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_result
}

fn upsert_address(addresses: &mut Vec<RememberedAddress>, address: String, name: String) {
    addresses.retain(|entry| entry.address != address);
    addresses.insert(
        0,
        RememberedAddress {
            address,
            name: sanitize_text(&name),
        },
    );
    addresses.truncate(MAX_REMEMBERED_ADDRESSES);
}

fn upsert_account(accounts: &mut Vec<SavedAccount>, entry: SavedAccount) {
    let id = entry.account_id();
    accounts.retain(|existing| existing.account_id() != id);
    accounts.insert(0, entry);
    accounts.truncate(MAX_SAVED_ACCOUNTS);
}

pub(crate) struct AuthStore {
    dir: Option<PathBuf>,
    vault: Arc<dyn Vault>,
    metadata: Metadata,
    load_error: Option<String>,
    corrupt_on_disk: bool,
}

impl AuthStore {
    pub(crate) fn open_default() -> Self {
        let dir = profile_dir();
        let vault = vault::default_vault(dir.clone());
        Self::open_at(dir, vault)
    }

    pub(crate) fn open_at(dir: Option<PathBuf>, vault: Arc<dyn Vault>) -> Self {
        let mut load_error = None;
        let mut corrupt_on_disk = false;
        let metadata = match dir.as_deref() {
            Some(path) => match read_metadata(path) {
                Ok(data) => data,
                Err(_) => {
                    corrupt_on_disk = true;
                    load_error = Some(
                        "Couldn’t read saved Jellyfin server details. Sign in to reconnect.".into(),
                    );
                    Metadata::default()
                }
            },
            None => Metadata::default(),
        };
        Self {
            dir,
            vault,
            metadata,
            load_error,
            corrupt_on_disk,
        }
    }

    pub(crate) fn vault(&self) -> Arc<dyn Vault> {
        Arc::clone(&self.vault)
    }

    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub(crate) fn vault_supported(&self) -> bool {
        self.vault.supported()
    }

    pub(crate) fn vault_name(&self) -> &'static str {
        self.vault.backend_name()
    }

    pub(crate) fn set_mac_local_file(&self, local: bool) {
        self.vault.set_local_file(local);
    }

    pub(crate) fn set_mac_storage_ask(&self, ask: bool) {
        self.vault.set_mac_storage_ask(ask);
    }

    pub(crate) fn take_load_error(&mut self) -> Option<String> {
        self.load_error.take()
    }

    pub(crate) fn remembered_addresses(&self) -> &[RememberedAddress] {
        &self.metadata.addresses
    }

    pub(crate) fn saved_accounts(&self) -> &[SavedAccount] {
        &self.metadata.accounts
    }

    pub(crate) fn has_saved_accounts(&self) -> bool {
        !self.metadata.accounts.is_empty()
    }

    pub(crate) fn saved_account(&self, account_id: &str) -> Option<&SavedAccount> {
        self.metadata
            .accounts
            .iter()
            .find(|entry| entry.account_id() == account_id)
    }

    pub(crate) fn accounts_for_address(&self, address: &str) -> Vec<SavedAccount> {
        let target = normalize_address(address).unwrap_or_else(|_| address.trim().to_owned());
        self.metadata
            .accounts
            .iter()
            .filter(|entry| entry.address == target)
            .cloned()
            .collect()
    }

    /// True only when this exact connected session (same account and device ID)
    /// is currently persisted with Stay signed in.
    pub(crate) fn is_session_saved(&self, server: &Server) -> bool {
        self.metadata
            .accounts
            .iter()
            .any(|entry| entry.account_id() == server.id && entry.device_id == server.device_id())
    }

    fn persist(&mut self, candidate: &Metadata) -> Result<(), String> {
        let Some(dir) = self.dir.as_deref() else {
            return Ok(());
        };
        if self.corrupt_on_disk {
            let src = dir.join(FILE_NAME);
            if let Ok(meta) = fs::symlink_metadata(&src)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let backup = dir.join(format!("{FILE_NAME}.corrupt"));
                if fs::symlink_metadata(&backup).is_err() {
                    let _ = fs::copy(&src, &backup);
                }
            }
        }
        save_metadata(dir, candidate)
            .map_err(|_| "Couldn’t save your Jellyfin server list to this profile.".to_owned())?;
        self.corrupt_on_disk = false;
        Ok(())
    }

    pub(crate) fn nickname_for(&self, account_id: &str) -> Option<&str> {
        self.metadata
            .nicknames
            .get(account_id)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.metadata
                    .accounts
                    .iter()
                    .find(|entry| entry.account_id() == account_id)
                    .map(|entry| entry.nickname.as_str())
                    .filter(|s| !s.is_empty())
            })
    }

    pub(crate) fn set_nickname(&mut self, account_id: &str, raw: &str) -> Result<String, String> {
        let clean = sanitize_text(raw);
        let mut next = self.metadata.clone();
        if clean.is_empty() {
            next.nicknames.remove(account_id);
        } else {
            next.nicknames.insert(account_id.to_owned(), clean.clone());
        }
        if let Some(entry) = next
            .accounts
            .iter_mut()
            .find(|entry| entry.account_id() == account_id)
        {
            entry.nickname = clean.clone();
        }
        self.persist(&next)?;
        self.metadata = next;
        Ok(clean)
    }

    /// Commit a Stay signed in connection after its session token was already
    /// stored in the OS credential vault. Leaves metadata unchanged on disk failure
    /// so the caller can roll back the vault entry.
    pub(crate) fn commit_saved_connection(&mut self, server: &Server) -> Result<(), String> {
        let address = normalize_address(&server.address())?;
        let mut next = self.metadata.clone();
        let existing_nick = self
            .nickname_for(&server.id)
            .map(str::to_owned)
            .unwrap_or_default();
        upsert_address(
            &mut next.addresses,
            address.clone(),
            server.server_name().to_owned(),
        );
        upsert_account(
            &mut next.accounts,
            SavedAccount {
                server_id: server.server_id().to_owned(),
                user_id: server.user_id().to_owned(),
                device_id: server.device_id().to_owned(),
                address,
                server_name: sanitize_text(server.server_name()),
                username: sanitize_text(server.username()),
                nickname: existing_nick,
            },
        );
        self.persist(&next)?;
        self.metadata = next;
        Ok(())
    }

    /// Remember the server address for an unsaved connection, and clear any stale
    /// saved-account pointer for the same account whose previous session was replaced.
    pub(crate) fn commit_unsaved_connection(&mut self, server: &Server) -> Result<(), String> {
        let address = normalize_address(&server.address())?;
        let mut next = self.metadata.clone();
        upsert_address(
            &mut next.addresses,
            address,
            server.server_name().to_owned(),
        );
        next.accounts
            .retain(|entry| entry.account_id() != server.id);
        self.persist(&next)?;
        self.metadata = next;
        Ok(())
    }

    /// Refresh non-secret display fields after a saved session restores cleanly.
    pub(crate) fn refresh_restored(&mut self, server: &Server) {
        let Ok(address) = normalize_address(&server.address()) else {
            return;
        };
        let mut next = self.metadata.clone();
        upsert_address(
            &mut next.addresses,
            address.clone(),
            server.server_name().to_owned(),
        );
        if let Some(entry) = next
            .accounts
            .iter_mut()
            .find(|entry| entry.account_id() == server.id)
        {
            entry.address = address;
            entry.server_name = sanitize_text(server.server_name());
            let username = sanitize_text(server.username());
            if !username.is_empty() {
                entry.username = username;
            }
        }
        if next != self.metadata && self.persist(&next).is_ok() {
            self.metadata = next;
        }
    }

    /// Remove expired or revoked accounts from saved sign-ins while retaining
    /// their remembered server addresses for reconnection.
    pub(crate) fn prune_revoked(&mut self, account_ids: &[String]) {
        if account_ids.is_empty() {
            return;
        }
        let mut next = self.metadata.clone();
        let before = next.accounts.len();
        next.accounts
            .retain(|entry| !account_ids.iter().any(|id| id == &entry.account_id()));
        if next.accounts.len() != before && self.persist(&next).is_ok() {
            self.metadata = next;
        }
    }

    /// Remove saved-account metadata after their vault tokens were deleted.
    pub(crate) fn remove_accounts_metadata(
        &mut self,
        account_ids: &[String],
    ) -> Result<usize, String> {
        let mut next = self.metadata.clone();
        let before = next.accounts.len();
        next.accounts
            .retain(|entry| !account_ids.iter().any(|id| id == &entry.account_id()));
        let removed = before.saturating_sub(next.accounts.len());
        if removed > 0 {
            self.persist(&next)?;
            self.metadata = next;
        }
        Ok(removed)
    }

    /// Remove a remembered address and any associated saved accounts whose vault
    /// tokens have already been deleted.
    pub(crate) fn remove_address_metadata(
        &mut self,
        address: &str,
        removed_account_ids: &[String],
    ) -> Result<bool, String> {
        let target = normalize_address(address).unwrap_or_else(|_| address.trim().to_owned());
        let mut next = self.metadata.clone();
        let had_address = next.addresses.iter().any(|entry| entry.address == target);
        next.addresses.retain(|entry| entry.address != target);
        next.accounts.retain(|entry| {
            !removed_account_ids
                .iter()
                .any(|id| id == &entry.account_id())
        });
        if had_address || next.accounts.len() != self.metadata.accounts.len() {
            self.persist(&next)?;
            self.metadata = next;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

pub(crate) struct RestoreBatch {
    pub(crate) connected: Vec<Server>,
    pub(crate) revoked: Vec<String>,
    pub(crate) clear_active_only: Vec<String>,
    pub(crate) expired_labels: Vec<String>,
    pub(crate) unavailable: Vec<(String, String)>,
    pub(crate) upgrade_tokens: Vec<(VaultKey, String, String)>,
    pub(crate) upgrade_failed: Vec<String>,
}

/// A cancelled restore only read the vault. Remove rejected entries once
/// the foreground session has accepted this generation, under its write lease.
pub(super) fn clear_rejected(
    batch: &mut RestoreBatch,
    accounts: &[SavedAccount],
    vault: &dyn Vault,
) {
    batch.revoked.retain(|id| {
        let Some(account) = accounts.iter().find(|a| a.account_id() == *id) else {
            return false;
        };
        let Ok(key) = account.vault_key() else {
            return true;
        };
        if vault.delete_token(&key).is_ok() {
            return true;
        }
        batch.unavailable.push((
            account.display_label(),
            "Couldn’t remove the expired saved sign-in.".into(),
        ));
        false
    });
    for id in batch.clear_active_only.drain(..) {
        let Some(account) = accounts.iter().find(|a| a.account_id() == id) else {
            continue;
        };
        if let Ok(key) = account.vault_key()
            && vault.delete_token(&key).is_err()
        {
            batch.unavailable.push((
                account.display_label(),
                "Couldn’t remove the expired saved sign-in from macOS Keychain.".into(),
            ));
        }
    }
}

/// Upgrade legacy unbound raw Jellyfin tokens to origin-bound vault entries once
/// the foreground session accepts the verified restore under its write lease.
pub(super) fn upgrade_legacy_tokens(batch: &mut RestoreBatch, vault: &dyn Vault) {
    for (key, label, encoded) in batch.upgrade_tokens.drain(..) {
        if vault.save_token(&key, &label, &encoded).is_err() {
            batch.upgrade_failed.push(label);
        }
    }
}

/// Blocking startup/reconnect worker: loads session tokens from the OS vault and
/// verifies server identity + token validity before admitting any session.
pub(crate) fn restore_accounts(accounts: Vec<SavedAccount>, vault: Arc<dyn Vault>) -> RestoreBatch {
    const LOCAL_FILE_FALLBACK_MSG: &str = "Saved sign-in is in FinSeerr’s local file. Choose macOS Keychain or Local app file in Settings → General to reconnect.";

    enum Outcome {
        Connected(Box<Server>, Option<(VaultKey, String, String)>),
        Revoked(String, String),
        ClearActiveKeepLocal(String, String, String),
        Unavailable(String, String),
    }

    let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
        let handles: Vec<_> = accounts
            .into_iter()
            .map(|account| {
                let vault = vault.clone();
                scope.spawn(move || {
                    let account_id = account.account_id();
                    let label = account.display_label();
                    let Ok(key) = account.vault_key() else {
                        return Outcome::Revoked(account_id, label);
                    };
                    let raw_secret = match vault.load_token(&key) {
                        Ok(Some(secret)) => secret,
                        Ok(None) if vault.has_inactive_local_token(&key) => {
                            return Outcome::Unavailable(label, LOCAL_FILE_FALLBACK_MSG.into());
                        }
                        Ok(None) => return Outcome::Revoked(account_id, label),
                        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                            if vault.has_inactive_local_token(&key) {
                                return Outcome::ClearActiveKeepLocal(
                                    account_id,
                                    label,
                                    LOCAL_FILE_FALLBACK_MSG.into(),
                                );
                            }
                            return Outcome::Revoked(account_id, label);
                        }
                        Err(_) => {
                            return Outcome::Unavailable(
                                label,
                                format!(
                                    "Couldn’t read your saved sign-in from {}.",
                                    vault.backend_name()
                                ),
                            );
                        }
                    };
                    let (bound_address, token) = match vault::decode_jellyfin_secret(&raw_secret) {
                        Ok(parsed) => parsed,
                        Err(_) => {
                            if vault.has_inactive_local_token(&key) {
                                return Outcome::ClearActiveKeepLocal(
                                    account_id,
                                    label,
                                    LOCAL_FILE_FALLBACK_MSG.into(),
                                );
                            }
                            return Outcome::Revoked(account_id, label);
                        }
                    };
                    if let Some(bound) = bound_address.as_deref()
                        && bound != account.address
                    {
                        return Outcome::Unavailable(
                            label,
                            "Saved Jellyfin server address does not match your credential store."
                                .into(),
                        );
                    }
                    match Server::restore(
                        &account.address,
                        &account.server_id,
                        &account.user_id,
                        &account.device_id,
                        &token,
                    ) {
                        Ok(server) => {
                            let upgrade = if bound_address.is_none() {
                                vault::encode_jellyfin_secret(&server.address(), &token)
                                    .ok()
                                    .map(|encoded| (key, label, encoded))
                            } else {
                                None
                            };
                            Outcome::Connected(Box::new(server), upgrade)
                        }
                        Err(RestoreError::Rejected(_)) => {
                            if vault.has_inactive_local_token(&key) {
                                Outcome::ClearActiveKeepLocal(
                                    account_id,
                                    label,
                                    LOCAL_FILE_FALLBACK_MSG.into(),
                                )
                            } else {
                                Outcome::Revoked(account_id, label)
                            }
                        }
                        Err(RestoreError::Unavailable(message)) => {
                            Outcome::Unavailable(label, message)
                        }
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });

    let mut batch = RestoreBatch {
        connected: Vec::new(),
        revoked: Vec::new(),
        clear_active_only: Vec::new(),
        expired_labels: Vec::new(),
        unavailable: Vec::new(),
        upgrade_tokens: Vec::new(),
        upgrade_failed: Vec::new(),
    };
    for outcome in outcomes {
        match outcome {
            Outcome::Connected(server, upgrade) => {
                batch.connected.push(*server);
                if let Some(item) = upgrade {
                    batch.upgrade_tokens.push(item);
                }
            }
            Outcome::Revoked(account_id, label) => {
                batch.revoked.push(account_id);
                batch.expired_labels.push(label);
            }
            Outcome::ClearActiveKeepLocal(account_id, label, message) => {
                batch.clear_active_only.push(account_id);
                batch.unavailable.push((label, message));
            }
            Outcome::Unavailable(label, message) => batch.unavailable.push((label, message)),
        }
    }
    batch
}
