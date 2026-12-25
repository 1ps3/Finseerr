//! OS credential store for Jellyfin tokens and Seerr sessions. Tests use a memory vault.
use std::{io, sync::Arc};

const MAX_LABEL_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum VaultKey {
    Jellyfin { server_id: String, user_id: String },
    Seerr,
}

impl VaultKey {
    pub(crate) fn new(server_id: &str, user_id: &str) -> io::Result<Self> {
        if !crate::jellyfin::valid_id(server_id) || !crate::jellyfin::valid_id(user_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid Jellyfin account identifier",
            ));
        }
        Ok(Self::Jellyfin {
            server_id: server_id.to_owned(),
            user_id: user_id.to_owned(),
        })
    }

    pub(crate) fn account_id(&self) -> String {
        match self {
            Self::Jellyfin { server_id, user_id } => format!("{server_id}:{user_id}"),
            Self::Seerr => "seerr:sessions:v1".into(),
        }
    }

    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub(crate) fn windows_target(&self) -> String {
        format!("{}:{}", crate::ID.product, self.macos_account())
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn macos_service(&self) -> &'static str {
        crate::ID.product
    }

    pub(crate) fn macos_account(&self) -> String {
        match self {
            Self::Jellyfin { .. } => format!("jellyfin:{}", self.account_id()),
            Self::Seerr => self.account_id(),
        }
    }

    #[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn from_macos_account(account: &str) -> io::Result<Self> {
        if account == "seerr:sessions:v1" {
            return Ok(Self::Seerr);
        }
        let Some(rest) = account.strip_prefix("jellyfin:") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unrecognized credential entry in local session file",
            ));
        };
        let Some((server_id, user_id)) = rest.split_once(':') else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Malformed Jellyfin credential entry in local session file",
            ));
        };
        Self::new(server_id, user_id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MigrationDecision {
    Pending,
    Commit,
    Cancel,
}

struct GateState {
    decision: MigrationDecision,
    #[cfg(test)]
    waiters: usize,
}

/// Mutual-exclusion handshake between the background migration worker and
/// foreground preference persistence / quit cancellation. Once `Commit` is
/// authorized (after durable preference flush), cancellation cannot overturn it;
/// once `Cancel` wins (e.g. quit), commit authorization cannot run even if
/// `quitting` is later reset after a timeout.
#[derive(Clone)]
pub(crate) struct MigrationGate {
    state: Arc<(std::sync::Mutex<GateState>, std::sync::Condvar)>,
}

impl MigrationGate {
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new((
                std::sync::Mutex::new(GateState {
                    decision: MigrationDecision::Pending,
                    #[cfg(test)]
                    waiters: 0,
                }),
                std::sync::Condvar::new(),
            )),
        }
    }

    /// Cancel before commit is authorized, waking a waiting worker immediately.
    /// Returns `false` if commit was already authorized.
    pub(crate) fn request_cancel(&self) -> bool {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        match guard.decision {
            MigrationDecision::Pending => {
                guard.decision = MigrationDecision::Cancel;
                self.state.1.notify_all();
                true
            }
            MigrationDecision::Cancel => true,
            MigrationDecision::Commit => false,
        }
    }

    /// Atomically authorize commit only if still `Pending`, holding mutual
    /// exclusion against `request_cancel` while `authorize` runs.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn authorize_commit<F>(&self, authorize: F) -> bool
    where
        F: FnOnce() -> bool,
    {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        if guard.decision != MigrationDecision::Pending {
            return false;
        }
        let ok = authorize();
        guard.decision = if ok {
            MigrationDecision::Commit
        } else {
            MigrationDecision::Cancel
        };
        self.state.1.notify_all();
        ok
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.state
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .decision
            == MigrationDecision::Cancel
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn wait_decision(&self) -> MigrationDecision {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(test)]
        {
            guard.waiters += 1;
            self.state.1.notify_all();
        }
        while guard.decision == MigrationDecision::Pending {
            guard = self.state.1.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        #[cfg(test)]
        {
            guard.waiters -= 1;
        }
        guard.decision
    }

    #[cfg(test)]
    pub(crate) fn wait_until_blocked(&self) {
        let mut guard = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        while guard.waiters == 0 {
            guard = self.state.1.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[derive(Debug)]
pub(crate) struct PrepareMigrationError {
    #[allow(dead_code)]
    pub(crate) cause: io::Error,
    pub(crate) rollback_failed: bool,
}

pub(crate) struct VaultMigration {
    pub(crate) to_local: bool,
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) copied: Vec<VaultKey>,
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) previous_dst: Vec<(VaultKey, Option<String>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TokenSnapshot {
    pub(crate) active: Option<String>,
    pub(crate) inactive_local: Option<String>,
    pub(crate) inactive_keychain: Option<String>,
    pub(crate) inactive_backup: Option<String>,
}

pub(crate) trait Vault: Send + Sync {
    /// Persist session data only, never a password.
    fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()>;

    /// Load a previously stored Jellyfin session token, or `Ok(None)` if absent.
    fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>>;

    /// Delete a stored token from the currently active store if present. Missing entries succeed.
    fn delete_token(&self, key: &VaultKey) -> io::Result<()>;

    /// Explicit user-requested Forget: remove a credential from every store that
    /// may hold it, clean abandoned staging files, and surface failures from any store.
    fn forget_token(&self, key: &VaultKey) -> io::Result<()> {
        self.delete_token(key)
    }

    /// Remove specific Seerr `(address, user_id)` accounts from every store that
    /// may hold them (preserving unrelated Seerr accounts) and clean abandoned
    /// staging files, surfacing any failure.
    fn forget_seerr_accounts(&self, targets: &[(String, u64)]) -> io::Result<()> {
        crate::seerr::saved::remove_accounts_from_store(self, targets)
    }

    /// Snapshot stored copies of `key` before an in-place change so cancellation
    /// or partial deletion failure can roll back all affected stores.
    fn snapshot_token(&self, key: &VaultKey, _include_inactive: bool) -> io::Result<TokenSnapshot> {
        let active = match self.load_token(key) {
            Ok(token) => token,
            Err(err) if err.kind() == io::ErrorKind::InvalidData => None,
            Err(err) => return Err(err),
        };
        Ok(TokenSnapshot {
            active,
            inactive_local: None,
            inactive_keychain: None,
            inactive_backup: None,
        })
    }

    /// Restore a previously captured [`TokenSnapshot`] across every affected store.
    fn restore_token_snapshot(
        &self,
        key: &VaultKey,
        label: &str,
        snapshot: &TokenSnapshot,
    ) -> io::Result<()> {
        match &snapshot.active {
            Some(previous) => self.save_token(key, label, previous),
            None => self.delete_token(key),
        }
    }

    /// Enumerate all FinSeerr-owned Jellyfin keys across active and inactive
    /// credential stores (including any unindexed accounts beyond the metadata cap)
    /// so Forget All cannot leave credentials behind.
    fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
        Ok(Vec::new())
    }

    /// Remove abandoned local credential staging files (`.sessions-v1.json.*.tmp`).
    fn cleanup_local_staging_files(&self) -> io::Result<()> {
        Ok(())
    }

    /// Whether this vault can persist session tokens on this platform.
    fn supported(&self) -> bool;

    /// Human-readable store name for UI copy.
    fn backend_name(&self) -> &'static str;

    /// Switch between OS Keychain and profile-local file storage on macOS.
    fn set_local_file(&self, _local: bool) {}

    /// Whether macOS local-file credential artifacts (`sessions-v1.json` or
    /// abandoned `.sessions-v1.json.*.tmp` staging files) exist on disk.
    fn has_local_file_artifacts(&self) -> io::Result<bool> {
        Ok(false)
    }

    /// Record whether macOS credential storage is currently in `Ask` mode so
    /// startup restore can preserve local-only credentials without pruning metadata.
    fn set_mac_storage_ask(&self, _ask: bool) {}

    /// Whether a valid credential exists in the inactive macOS local file for `key`
    /// while Keychain/`Ask` is active.
    fn has_inactive_local_token(&self, _key: &VaultKey) -> bool {
        false
    }

    /// Expand metadata keys with the actual on-disk local credential inventory
    /// so no plaintext credentials can be missed during migration or cleanup.
    fn expand_migration_keys(&self, _to_local: bool, keys: &[VaultKey]) -> io::Result<Vec<VaultKey>> {
        Ok(keys.to_vec())
    }

    /// Reconcile local-only credentials into Keychain before cleaning up local
    /// artifacts (used when recovering an interrupted `Ask -> Keychain` reconciliation).
    fn reconcile_local_to_keychain(&self, _keys: &[VaultKey]) -> io::Result<()> {
        Ok(())
    }

    /// Recover an interrupted `Ask -> LocalFile` migration while `Ask` is still active:
    /// delete only duplicate local copies that are already present in Keychain plus
    /// abandoned staging files, preserving local-only credentials untouched.
    fn reconcile_interrupted_ask_to_local(&self, _keys: &[VaultKey]) -> io::Result<()> {
        Ok(())
    }

    /// Phase 1: Copy and verify credentials into the destination store without deleting source.
    fn prepare_local_file_migration(
        &self,
        op: MigrationOp,
        _keys: &[VaultKey],
    ) -> Result<VaultMigration, PrepareMigrationError> {
        Ok(VaultMigration {
            to_local: op.target_local(),
            copied: Vec::new(),
            previous_dst: Vec::new(),
        })
    }

    /// Rollback Phase 1 if preference persistence fails before committing.
    fn rollback_local_file_migration(&self, _migration: &VaultMigration) -> io::Result<()> {
        Ok(())
    }

    /// Phase 2 (after preference is durably flushed): switch active store and clean up source.
    fn commit_local_file_migration(&self, migration: &VaultMigration) -> io::Result<()> {
        self.set_local_file(migration.to_local);
        Ok(())
    }

    /// Delete keys from the inactive macOS store during interrupted-migration recovery.
    fn cleanup_inactive_store(&self, _local: bool, _keys: &[VaultKey]) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn reconcile_local_migration_keys(
    local: &local_file_vault::LocalFileVault,
    metadata_keys: &[VaultKey],
) -> io::Result<Vec<VaultKey>> {
    let local_keys = local.list_keys()?;
    let mut merged = Vec::with_capacity(metadata_keys.len() + local_keys.len());
    for key in metadata_keys.iter().chain(local_keys.iter()) {
        if !merged.contains(key) {
            merged.push(key.clone());
        }
    }
    Ok(merged)
}

/// Reconcile lingering local-file credentials when Keychain is already active
/// (e.g., `Ask -> Keychain` on an upgraded profile). Missing keys are copied and
/// verified into Keychain; keys already present in Keychain are preserved untouched,
/// and all local entries are scheduled for source cleanup on commit.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn prepare_stale_local_to_keychain(
    local: &dyn Vault,
    keychain: &dyn Vault,
    keys: &[VaultKey],
) -> Result<VaultMigration, PrepareMigrationError> {
    let fail = |cause: io::Error, previous_dst: &[(VaultKey, Option<String>)]| {
        let rollback_failed = rollback_store_migration(keychain, previous_dst).is_err();
        PrepareMigrationError {
            cause,
            rollback_failed,
        }
    };
    let mut copied = Vec::new();
    let mut previous_dst: Vec<(VaultKey, Option<String>)> = Vec::new();
    for key in keys {
        let value = match local.load_token(key) {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(err) => return Err(fail(err, &previous_dst)),
        };
        match keychain.load_token(key) {
            Ok(Some(kc_existing)) => {
                if matches!(key, VaultKey::Seerr) {
                    let (merged, added_any) =
                        match crate::seerr::saved::merge_serialized(&kc_existing, &value) {
                            Ok(res) => res,
                            Err(err) => return Err(fail(err, &previous_dst)),
                        };
                    if !added_any {
                        copied.push(key.clone());
                        continue;
                    }
                    previous_dst.push((key.clone(), Some(kc_existing)));
                    if let Err(err) = keychain.save_token(key, &key.account_id(), &merged) {
                        return Err(fail(err, &previous_dst));
                    }
                    match keychain.load_token(key) {
                        Ok(Some(verified)) if verified == merged => copied.push(key.clone()),
                        Ok(_) => {
                            return Err(fail(
                                io::Error::other("Migrated credential verification failed"),
                                &previous_dst,
                            ));
                        }
                        Err(err) => return Err(fail(err, &previous_dst)),
                    }
                } else {
                    // Keep live Keychain entry intact; still delete stale local copy on commit.
                    copied.push(key.clone());
                }
            }
            Ok(None) => {
                previous_dst.push((key.clone(), None));
                if let Err(err) = keychain.save_token(key, &key.account_id(), &value) {
                    return Err(fail(err, &previous_dst));
                }
                match keychain.load_token(key) {
                    Ok(Some(verified)) if verified == value => copied.push(key.clone()),
                    Ok(_) => {
                        return Err(fail(
                            io::Error::other("Migrated credential verification failed"),
                            &previous_dst,
                        ));
                    }
                    Err(err) => return Err(fail(err, &previous_dst)),
                }
            }
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                previous_dst.push((key.clone(), None));
                if let Err(err) = keychain.save_token(key, &key.account_id(), &value) {
                    return Err(fail(err, &previous_dst));
                }
                match keychain.load_token(key) {
                    Ok(Some(verified)) if verified == value => copied.push(key.clone()),
                    Ok(_) => {
                        return Err(fail(
                            io::Error::other("Migrated credential verification failed"),
                            &previous_dst,
                        ));
                    }
                    Err(err) => return Err(fail(err, &previous_dst)),
                }
            }
            Err(err) => return Err(fail(err, &previous_dst)),
        }
    }
    Ok(VaultMigration {
        to_local: false,
        copied,
        previous_dst,
    })
}

/// Migrate from `Ask` to `LocalFile` on an upgraded profile that may still hold
/// legitimate local-only credentials alongside Keychain credentials. Saves a
/// durable pre-migration backup of the local file before mutating it so both
/// rollback and crash recovery restore distinct valid local Jellyfin and Seerr
/// credentials byte-for-byte.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn prepare_ask_to_local(
    keychain: &dyn Vault,
    local: &local_file_vault::LocalFileVault,
    keys: &[VaultKey],
) -> Result<VaultMigration, PrepareMigrationError> {
    if let Err(cause) = local.save_migration_backup() {
        return Err(PrepareMigrationError {
            cause,
            rollback_failed: false,
        });
    }
    let fail = |cause: io::Error| {
        let rollback_failed = local
            .restore_migration_backup()
            .and_then(|_| local.cleanup_staging_files())
            .is_err();
        PrepareMigrationError {
            cause,
            rollback_failed,
        }
    };
    let mut copied = Vec::new();
    let mut previous_dst: Vec<(VaultKey, Option<String>)> = Vec::new();
    for key in keys {
        let value = match keychain.load_token(key) {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(err) => return Err(fail(err)),
        };
        let prev = match local.load_token(key) {
            Ok(existing) => existing,
            Err(err) if err.kind() == io::ErrorKind::InvalidData => None,
            Err(err) => return Err(fail(err)),
        };
        let to_write = if matches!(key, VaultKey::Seerr)
            && let Some(local_existing) = prev.as_deref()
        {
            match crate::seerr::saved::merge_serialized(&value, local_existing) {
                Ok((merged, _)) => merged,
                Err(err) => return Err(fail(err)),
            }
        } else {
            value
        };
        previous_dst.push((key.clone(), prev));
        if let Err(err) = local.save_token(key, &key.account_id(), &to_write) {
            return Err(fail(err));
        }
        match local.load_token(key) {
            Ok(Some(verified)) if verified == to_write => copied.push(key.clone()),
            Ok(_) => {
                return Err(fail(io::Error::other(
                    "Migrated credential verification failed",
                )));
            }
            Err(err) => return Err(fail(err)),
        }
    }
    Ok(VaultMigration {
        to_local: true,
        copied,
        previous_dst,
    })
}

/// Recover an interrupted `Ask -> LocalFile` migration while `Ask` is still active.
/// Atomically restores the durable pre-migration backup (preserving distinct valid
/// local Jellyfin and Seerr credentials byte-for-byte even after in-place writes
/// began) and cleans up abandoned local staging files.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn reconcile_interrupted_ask_to_local_vaults(
    local: &local_file_vault::LocalFileVault,
) -> io::Result<()> {
    let _ = local.restore_migration_backup()?;
    local.cleanup_staging_files()?;
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn prepare_store_migration(
    src: &dyn Vault,
    dst: &dyn Vault,
    to_local: bool,
    keys: &[VaultKey],
) -> Result<VaultMigration, PrepareMigrationError> {
    let fail = |cause: io::Error, previous_dst: &[(VaultKey, Option<String>)]| {
        let rollback_failed = rollback_store_migration(dst, previous_dst).is_err();
        PrepareMigrationError {
            cause,
            rollback_failed,
        }
    };
    let mut copied = Vec::new();
    let mut previous_dst: Vec<(VaultKey, Option<String>)> = Vec::new();
    for key in keys {
        let value = match src.load_token(key) {
            Ok(value) => value,
            Err(err) => return Err(fail(err, &previous_dst)),
        };
        let (dst_had_entry, prev) = match dst.load_token(key) {
            Ok(Some(existing)) => (true, Some(existing)),
            Ok(None) => (false, None),
            Err(err) if err.kind() == io::ErrorKind::InvalidData => (true, None),
            Err(err) => return Err(fail(err, &previous_dst)),
        };
        match value {
            Some(value) => {
                previous_dst.push((key.clone(), prev));
                if let Err(err) = dst.save_token(key, &key.account_id(), &value) {
                    return Err(fail(err, &previous_dst));
                }
                match dst.load_token(key) {
                    Ok(Some(verified)) if verified == value => copied.push(key.clone()),
                    Ok(_) => {
                        return Err(fail(
                            io::Error::other("Migrated credential verification failed"),
                            &previous_dst,
                        ));
                    }
                    Err(err) => return Err(fail(err, &previous_dst)),
                }
            }
            None => {
                if !dst_had_entry {
                    continue;
                }
                previous_dst.push((key.clone(), prev));
                if let Err(err) = dst.delete_token(key) {
                    return Err(fail(err, &previous_dst));
                }
                match dst.load_token(key) {
                    Ok(None) => {}
                    Ok(Some(_)) => {
                        return Err(fail(
                            io::Error::other(
                                "Stale destination credential removal verification failed",
                            ),
                            &previous_dst,
                        ));
                    }
                    Err(err) => return Err(fail(err, &previous_dst)),
                }
            }
        }
    }
    Ok(VaultMigration {
        to_local,
        copied,
        previous_dst,
    })
}

const MIGRATION_JOURNAL: &str = "vault-migration-v1.json";
const MAX_JOURNAL_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum MigrationOp {
    Switch { target_local: bool },
    ReconcileLocalToKeychain,
    ReconcileAskToLocal,
}

impl MigrationOp {
    pub(crate) fn target_local(self) -> bool {
        match self {
            Self::Switch { target_local } => target_local,
            Self::ReconcileLocalToKeychain => false,
            Self::ReconcileAskToLocal => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MigrationPhase {
    Preparing,
    CleaningSource,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum JournalKey {
    Jellyfin { server_id: String, user_id: String },
    Seerr,
}

impl JournalKey {
    fn from_vault_key(key: &VaultKey) -> Self {
        match key {
            VaultKey::Jellyfin { server_id, user_id } => Self::Jellyfin {
                server_id: server_id.clone(),
                user_id: user_id.clone(),
            },
            VaultKey::Seerr => Self::Seerr,
        }
    }

    fn into_vault_key(self) -> io::Result<VaultKey> {
        match self {
            Self::Jellyfin { server_id, user_id } => VaultKey::new(&server_id, &user_id),
            Self::Seerr => Ok(VaultKey::Seerr),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MigrationJournal {
    op: MigrationOp,
    phase: MigrationPhase,
    keys: Vec<JournalKey>,
}

/// Record non-secret migration intent and phase atomically before touching
/// destination storage so an interrupted migration (crash, forced exit, or
/// failed rollback) can be safely recovered on next launch without data loss.
pub(crate) fn write_migration_journal(
    dir: &std::path::Path,
    op: MigrationOp,
    phase: MigrationPhase,
    keys: &[VaultKey],
) -> io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let dir_meta = std::fs::symlink_metadata(dir)?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Invalid FinSeerr profile directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = dir.join(MIGRATION_JOURNAL);
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Refusing to overwrite symlinked migration journal",
        ));
    }
    let journal = MigrationJournal {
        op,
        phase,
        keys: keys.iter().map(JournalKey::from_vault_key).collect(),
    };
    let bytes = serde_json::to_vec(&journal)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Migration journal exceeds size limit",
        ));
    }
    let tmp = dir.join(format!(
        ".{MIGRATION_JOURNAL}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn remove_migration_journal(dir: &std::path::Path) -> io::Result<()> {
    let path = dir.join(MIGRATION_JOURNAL);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub(crate) fn has_migration_journal(dir: &std::path::Path) -> bool {
    std::fs::symlink_metadata(dir.join(MIGRATION_JOURNAL)).is_ok()
}

pub(crate) fn reconcile_interrupted_migration(
    dir: &std::path::Path,
    active_local: bool,
    vault: &dyn Vault,
) -> io::Result<bool> {
    let path = dir.join(MIGRATION_JOURNAL);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_JOURNAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid credential migration journal",
        ));
    }
    let raw = std::fs::read_to_string(&path)?;
    let journal: MigrationJournal = serde_json::from_str(&raw).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Corrupt credential migration journal",
        )
    })?;
    let keys: Vec<VaultKey> = journal
        .keys
        .into_iter()
        .map(JournalKey::into_vault_key)
        .collect::<io::Result<_>>()?;
    match journal.op {
        MigrationOp::ReconcileLocalToKeychain => {
            if !active_local {
                // Never delete local credentials until every entry is verified or
                // migrated into Keychain (even if interrupted during Preparing).
                let _phase = journal.phase;
                vault.reconcile_local_to_keychain(&keys)?;
            } else {
                vault.cleanup_inactive_store(false, &keys)?;
            }
        }
        MigrationOp::ReconcileAskToLocal => {
            let _phase = journal.phase;
            if active_local {
                // Committed to LocalFile: all Keychain entries were verified in Local.
                vault.cleanup_inactive_store(false, &keys)?;
            } else {
                // Still on Ask: undo only Keychain duplicates in Local without losing
                // local-only credentials.
                vault.reconcile_interrupted_ask_to_local(&keys)?;
            }
        }
        MigrationOp::Switch { target_local } => {
            // For a true backend switch, active_local always identifies the authoritative
            // store (either pre-commit source if target_local != active_local, or
            // post-commit destination if target_local == active_local).
            let _ = (target_local, journal.phase);
            vault.cleanup_inactive_store(!active_local, &keys)?;
        }
    }
    remove_migration_journal(dir)?;
    Ok(true)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn rollback_store_migration(
    dst: &dyn Vault,
    previous_dst: &[(VaultKey, Option<String>)],
) -> io::Result<()> {
    let mut first_err: Option<io::Error> = None;
    for (key, previous) in previous_dst.iter().rev() {
        let res = match previous {
            Some(old) => dst.save_token(key, &key.account_id(), old),
            None => dst.delete_token(key),
        };
        if let Err(err) = res
            && first_err.is_none()
        {
            first_err = Some(err);
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn cleanup_migrated_source(src: &dyn Vault, copied: &[VaultKey]) -> io::Result<()> {
    let mut first_err: Option<io::Error> = None;
    for key in copied {
        if let Err(err) = src.delete_token(key)
            && first_err.is_none()
        {
            first_err = Some(err);
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub(crate) fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, uniquely borrowed mutable reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct JellyfinVaultEntry {
    address: String,
    token: String,
}

pub(crate) fn encode_jellyfin_secret(address: &str, token: &str) -> io::Result<String> {
    let address = crate::jellyfin::normalize_address(address).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Jellyfin server address",
        )
    })?;
    if !crate::jellyfin::valid_id(token) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Jellyfin session token",
        ));
    }
    serde_json::to_string(&JellyfinVaultEntry { address, token: token.to_owned() })
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))
}

pub(crate) fn decode_jellyfin_secret(raw: &str) -> io::Result<(Option<String>, String)> {
    if raw.starts_with('{') {
        let entry: JellyfinVaultEntry = serde_json::from_str(raw).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "Invalid Jellyfin session token")
        })?;
        if crate::jellyfin::normalize_address(&entry.address).as_ref() != Ok(&entry.address)
            || !crate::jellyfin::valid_id(&entry.token)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Jellyfin session token",
            ));
        }
        return Ok((Some(entry.address), entry.token));
    }
    if !crate::jellyfin::valid_id(raw) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Jellyfin session token",
        ));
    }
    Ok((None, raw.to_owned()))
}

#[cfg_attr(all(not(test), target_os = "macos"), allow(dead_code))]
pub(crate) fn platform_vault_name() -> &'static str {
    #[cfg(windows)]
    {
        "Windows Credential Manager"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS Keychain"
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        "your OS credential store"
    }
}

pub(crate) fn platform_storage_summary() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macOS Keychain or your local app file"
    }
    #[cfg(not(target_os = "macos"))]
    {
        platform_vault_name()
    }
}

pub(crate) fn platform_vault_supported() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

pub(crate) fn default_vault(profile_dir: Option<std::path::PathBuf>) -> Arc<dyn Vault> {
    #[cfg(test)]
    {
        let _ = profile_dir;
        // Never touch the real Windows Credential Manager or macOS Keychain in tests.
        Arc::new(MemoryVault::new())
    }
    #[cfg(all(not(test), windows))]
    {
        let _ = profile_dir;
        Arc::new(windows_vault::WindowsVault)
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        Arc::new(macos_adaptive::MacAdaptiveVault::new(profile_dir))
    }
    #[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
    {
        let _ = profile_dir;
        Arc::new(UnsupportedVault)
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) mod local_file_vault {
    use super::{Vault, VaultKey, validate_token};
    use std::{
        collections::BTreeMap,
        fs,
        io::{self, Write},
        path::{Path, PathBuf},
        sync::Mutex,
    };

    const FILE_NAME: &str = "sessions-v1.json";
    const MIGRATION_BACKUP: &str = "sessions-v1.json.pre-migration.bak";
    const MAX_BYTES: u64 = 256 * 1024;

    pub(crate) struct LocalFileVault {
        dir: Option<PathBuf>,
        lock: Mutex<()>,
    }

    impl LocalFileVault {
        pub(crate) fn new(dir: Option<PathBuf>) -> Self {
            Self {
                dir,
                lock: Mutex::new(()),
            }
        }

        #[cfg(any(target_os = "macos", test))]
        fn staging_file_paths(dir: &Path) -> io::Result<Vec<PathBuf>> {
            let dir_meta = match fs::symlink_metadata(dir) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Invalid FinSeerr profile directory",
                ));
            }
            let prefix = format!(".{FILE_NAME}.");
            let mut paths = Vec::new();
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name();
                if let Some(s) = name.to_str()
                    && s.starts_with(&prefix)
                    && s.ends_with(".tmp")
                {
                    paths.push(entry.path());
                }
            }
            Ok(paths)
        }

        #[cfg(all(target_os = "macos", not(test)))]
        pub(crate) fn file_exists(&self) -> bool {
            self.dir
                .as_deref()
                .is_some_and(|dir| fs::symlink_metadata(dir.join(FILE_NAME)).is_ok())
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn has_artifacts(&self) -> io::Result<bool> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(false);
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            if fs::symlink_metadata(dir.join(FILE_NAME)).is_ok()
                || fs::symlink_metadata(dir.join(MIGRATION_BACKUP)).is_ok()
            {
                return Ok(true);
            }
            Ok(!Self::staging_file_paths(dir)?.is_empty())
        }

        /// Atomically capture a durable private (`0600`) backup of the current
        /// local credential map before modifying `sessions-v1.json` during an
        /// `Ask -> LocalFile` migration. An empty `{}` backup records that no
        /// local file existed prior to migration.
        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn save_migration_backup(&self) -> io::Result<()> {
            let Some(dir) = self.dir.as_deref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "FinSeerr profile folder unavailable",
                ));
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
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
            let backup_path = dir.join(MIGRATION_BACKUP);
            if let Ok(meta) = fs::symlink_metadata(&backup_path) {
                if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid local credential migration backup",
                    ));
                }
                return Ok(());
            }
            let map = self.read_map(dir)?;
            let mut bytes = serde_json::to_vec_pretty(&map)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))?;
            if bytes.len() as u64 > MAX_BYTES {
                super::zeroize_bytes(&mut bytes);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Local credential migration backup exceeds size limit",
                ));
            }
            let tmp = dir.join(format!(
                ".{MIGRATION_BACKUP}.{}.tmp",
                uuid::Uuid::new_v4().simple()
            ));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp)?;
            let write_res = file.write_all(&bytes).and_then(|()| file.sync_all());
            super::zeroize_bytes(&mut bytes);
            if let Err(err) = write_res {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            drop(file);
            if let Err(err) = fs::rename(&tmp, &backup_path) {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            Ok(())
        }

        /// Atomically restore `sessions-v1.json` from the pre-migration backup
        /// (or delete it if the backup recorded `{}`). Returns `Ok(true)` if a
        /// backup was restored, `Ok(false)` if no backup was present.
        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn restore_migration_backup(&self) -> io::Result<bool> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(false);
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let backup_path = dir.join(MIGRATION_BACKUP);
            let meta = match fs::symlink_metadata(&backup_path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid local credential migration backup",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Local credential migration backup permissions are too broad",
                    ));
                }
            }
            let raw = fs::read_to_string(&backup_path)?;
            let map: BTreeMap<String, String> = serde_json::from_str(&raw).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Corrupt local credential migration backup",
                )
            })?;
            let path = dir.join(FILE_NAME);
            if let Ok(dst_meta) = fs::symlink_metadata(&path)
                && dst_meta.file_type().is_symlink()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Refusing to overwrite symlinked session file",
                ));
            }
            if map.is_empty() {
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                match fs::remove_file(&backup_path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            } else {
                fs::rename(&backup_path, &path)?;
            }
            Ok(true)
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn remove_migration_backup(&self) -> io::Result<()> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let backup_path = dir.join(MIGRATION_BACKUP);
            let meta = match fs::symlink_metadata(&backup_path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Refusing to remove non-regular credential backup file",
                ));
            }
            match fs::remove_file(&backup_path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        }

        #[cfg(any(target_os = "macos", test))]
        fn read_backup_map(&self, dir: &Path) -> io::Result<Option<BTreeMap<String, String>>> {
            let backup_path = dir.join(MIGRATION_BACKUP);
            let meta = match fs::symlink_metadata(&backup_path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid local credential migration backup",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Local credential migration backup permissions are too broad",
                    ));
                }
            }
            let raw = fs::read_to_string(&backup_path)?;
            let map = serde_json::from_str(&raw).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Corrupt local credential migration backup",
                )
            })?;
            Ok(Some(map))
        }

        #[cfg(any(target_os = "macos", test))]
        fn write_backup_map(&self, dir: &Path, map: &BTreeMap<String, String>) -> io::Result<()> {
            let backup_path = dir.join(MIGRATION_BACKUP);
            if let Ok(meta) = fs::symlink_metadata(&backup_path)
                && meta.file_type().is_symlink()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Refusing to overwrite symlinked credential migration backup",
                ));
            }
            let mut bytes = serde_json::to_vec_pretty(map)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))?;
            if bytes.len() as u64 > MAX_BYTES {
                super::zeroize_bytes(&mut bytes);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Local credential migration backup exceeds size limit",
                ));
            }
            let tmp = dir.join(format!(
                ".{MIGRATION_BACKUP}.{}.tmp",
                uuid::Uuid::new_v4().simple()
            ));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp)?;
            let write_res = file.write_all(&bytes).and_then(|()| file.sync_all());
            super::zeroize_bytes(&mut bytes);
            if let Err(err) = write_res {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            drop(file);
            if let Err(err) = fs::rename(&tmp, &backup_path) {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            Ok(())
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn load_token_from_backup(&self, key: &VaultKey) -> io::Result<Option<String>> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(None);
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let Some(map) = self.read_backup_map(dir)? else {
                return Ok(None);
            };
            let Some(token) = map.get(&key.macos_account()) else {
                return Ok(None);
            };
            validate_token(key, token)?;
            Ok(Some(token.clone()))
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn save_token_to_backup(&self, key: &VaultKey, token: &str) -> io::Result<()> {
            validate_token(key, token)?;
            let Some(dir) = self.dir.as_deref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "FinSeerr profile folder unavailable",
                ));
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut map = self.read_backup_map(dir)?.unwrap_or_default();
            map.insert(key.macos_account(), token.to_owned());
            self.write_backup_map(dir, &map)
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn delete_token_from_backup(&self, key: &VaultKey) -> io::Result<()> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let Some(mut map) = self.read_backup_map(dir)? else {
                return Ok(());
            };
            if map.remove(&key.macos_account()).is_some() {
                self.write_backup_map(dir, &map)?;
            }
            Ok(())
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn remove_seerr_accounts_from_backup(
            &self,
            targets: &[(String, u64)],
        ) -> io::Result<()> {
            if targets.is_empty() {
                return Ok(());
            }
            let Some(dir) = self.dir.as_deref() else {
                return Ok(());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let Some(mut map) = self.read_backup_map(dir)? else {
                return Ok(());
            };
            let seerr_key = VaultKey::Seerr.macos_account();
            let Some(raw) = map.get(&seerr_key).cloned() else {
                return Ok(());
            };
            match crate::seerr::saved::remove_accounts_from_serialized(&raw, targets)? {
                None => {
                    map.remove(&seerr_key);
                    self.write_backup_map(dir, &map)?;
                }
                Some((encoded, true)) => {
                    map.insert(seerr_key, encoded);
                    self.write_backup_map(dir, &map)?;
                }
                Some((_, false)) => {}
            }
            Ok(())
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn list_backup_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(Vec::new());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let Some(map) = self.read_backup_map(dir)? else {
                return Ok(Vec::new());
            };
            let mut keys = Vec::new();
            for account in map.keys() {
                if let Ok(key @ VaultKey::Jellyfin { .. }) = VaultKey::from_macos_account(account) {
                    keys.push(key);
                }
            }
            Ok(keys)
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn cleanup_staging_files(&self) -> io::Result<()> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            for path in Self::staging_file_paths(dir)? {
                let meta = match fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Refusing to remove non-regular credential staging file",
                    ));
                }
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn list_keys(&self) -> io::Result<Vec<VaultKey>> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(Vec::new());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let map = self.read_map(dir)?;
            map.keys()
                .map(|account| VaultKey::from_macos_account(account))
                .collect()
        }

        #[cfg(any(target_os = "macos", test))]
        pub(crate) fn is_empty(&self) -> io::Result<bool> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(true);
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            Ok(self.read_map(dir)?.is_empty()
                && fs::symlink_metadata(dir.join(MIGRATION_BACKUP)).is_err()
                && Self::staging_file_paths(dir)?.is_empty())
        }

        fn read_map(&self, dir: &Path) -> io::Result<BTreeMap<String, String>> {
            let dir_meta = match fs::symlink_metadata(dir) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
                Err(e) => return Err(e),
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Invalid FinSeerr profile directory",
                ));
            }
            let path = dir.join(FILE_NAME);
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
                Err(e) => return Err(e),
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid local session token file",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Local session token file permissions are too broad",
                    ));
                }
            }
            let raw = fs::read_to_string(&path)?;
            serde_json::from_str(&raw).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Corrupt local session token file",
                )
            })
        }

        fn write_map(&self, dir: &Path, map: &BTreeMap<String, String>) -> io::Result<()> {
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
            let path = dir.join(FILE_NAME);
            if let Ok(meta) = fs::symlink_metadata(&path)
                && meta.file_type().is_symlink()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Refusing to overwrite symlinked session file",
                ));
            }
            if map.is_empty() {
                return match fs::remove_file(&path) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                };
            }
            let mut bytes = serde_json::to_vec_pretty(map)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))?;
            if bytes.len() as u64 > MAX_BYTES {
                super::zeroize_bytes(&mut bytes);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Local session token file exceeds size limit",
                ));
            }
            let tmp = dir.join(format!(
                ".{FILE_NAME}.{}.tmp",
                uuid::Uuid::new_v4().simple()
            ));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp)?;
            let write_res = file.write_all(&bytes).and_then(|()| file.sync_all());
            super::zeroize_bytes(&mut bytes);
            if let Err(err) = write_res {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            drop(file);
            if let Err(err) = fs::rename(&tmp, &path) {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            Ok(())
        }
    }

    impl Vault for LocalFileVault {
        fn save_token(&self, key: &VaultKey, _: &str, token: &str) -> io::Result<()> {
            validate_token(key, token)?;
            let Some(dir) = self.dir.as_deref() else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "FinSeerr profile folder unavailable",
                ));
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut map = self.read_map(dir)?;
            map.insert(key.macos_account(), token.to_owned());
            self.write_map(dir, &map)
        }

        fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(None);
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let map = self.read_map(dir)?;
            let Some(token) = map.get(&key.macos_account()) else {
                return Ok(None);
            };
            validate_token(key, token)?;
            Ok(Some(token.clone()))
        }

        fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
            let Some(dir) = self.dir.as_deref() else {
                return Ok(());
            };
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut map = self.read_map(dir)?;
            if map.remove(&key.macos_account()).is_some() {
                self.write_map(dir, &map)?;
            }
            Ok(())
        }

        fn forget_token(&self, key: &VaultKey) -> io::Result<()> {
            let mut first_err = self.delete_token(key).err();
            if let Err(err) = self.delete_token_from_backup(key)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if let Err(err) = self.cleanup_staging_files()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn forget_seerr_accounts(&self, targets: &[(String, u64)]) -> io::Result<()> {
            let mut first_err = crate::seerr::saved::remove_accounts_from_store(self, targets).err();
            if let Err(err) = self.remove_seerr_accounts_from_backup(targets)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if let Err(err) = self.cleanup_staging_files()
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
        ) -> io::Result<super::TokenSnapshot> {
            let active = match self.load_token(key) {
                Ok(token) => token,
                Err(err) if err.kind() == io::ErrorKind::InvalidData => None,
                Err(err) => return Err(err),
            };
            let inactive_backup = if include_inactive {
                match self.load_token_from_backup(key) {
                    Ok(token) => token,
                    Err(err) if err.kind() == io::ErrorKind::InvalidData => None,
                    Err(err) => return Err(err),
                }
            } else {
                None
            };
            Ok(super::TokenSnapshot {
                active,
                inactive_local: None,
                inactive_keychain: None,
                inactive_backup,
            })
        }

        fn restore_token_snapshot(
            &self,
            key: &VaultKey,
            label: &str,
            snapshot: &super::TokenSnapshot,
        ) -> io::Result<()> {
            let mut first_err = match &snapshot.active {
                Some(previous) => self.save_token(key, label, previous).err(),
                None => self.delete_token(key).err(),
            };
            if let Some(old_backup) = &snapshot.inactive_backup
                && let Err(err) = self.save_token_to_backup(key, old_backup)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            let mut keys: Vec<VaultKey> = self
                .list_keys()?
                .into_iter()
                .filter(|k| matches!(k, VaultKey::Jellyfin { .. }))
                .collect();
            for key in self.list_backup_jellyfin_keys()? {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            Ok(keys)
        }

        fn cleanup_local_staging_files(&self) -> io::Result<()> {
            self.cleanup_staging_files()
        }

        fn has_local_file_artifacts(&self) -> io::Result<bool> {
            self.has_artifacts()
        }

        fn supported(&self) -> bool {
            self.dir.is_some()
        }

        fn backend_name(&self) -> &'static str {
            "FinSeerr local app file"
        }
    }
}

#[cfg(all(not(test), target_os = "macos"))]
mod macos_adaptive {
    use super::{
        Vault, VaultKey, VaultMigration, cleanup_migrated_source, local_file_vault::LocalFileVault,
        macos_vault::MacKeychainVault, prepare_store_migration, rollback_store_migration,
    };
    use std::{
        io,
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };

    pub(super) struct MacAdaptiveVault {
        use_local_file: AtomicBool,
        mac_storage_ask: AtomicBool,
        local: LocalFileVault,
    }

    impl MacAdaptiveVault {
        pub(super) fn new(profile_dir: Option<PathBuf>) -> Self {
            Self {
                use_local_file: AtomicBool::new(false),
                mac_storage_ask: AtomicBool::new(false),
                local: LocalFileVault::new(profile_dir),
            }
        }

        fn is_local(&self) -> bool {
            self.use_local_file.load(Ordering::Acquire)
        }
    }

    impl Vault for MacAdaptiveVault {
        fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()> {
            if self.is_local() {
                self.local.save_token(key, account_label, token)
            } else {
                MacKeychainVault.save_token(key, account_label, token)
            }
        }

        fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
            if self.is_local() {
                self.local.load_token(key)
            } else {
                MacKeychainVault.load_token(key)
            }
        }

        fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
            if self.is_local() {
                self.local.delete_token(key)
            } else {
                MacKeychainVault.delete_token(key)
            }
        }

        fn forget_token(&self, key: &VaultKey) -> io::Result<()> {
            let mut first_err: Option<io::Error> = None;
            if let Err(err) = MacKeychainVault.delete_token(key) {
                first_err = Some(err);
            }
            if self.local.file_exists()
                && let Err(err) = self.local.delete_token(key)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            let backup_res = if self.is_local() {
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

        fn forget_seerr_accounts(&self, targets: &[(String, u64)]) -> io::Result<()> {
            let mut first_err: Option<io::Error> = None;
            if let Err(err) =
                crate::seerr::saved::remove_accounts_from_store(&MacKeychainVault, targets)
            {
                first_err = Some(err);
            }
            if self.local.file_exists()
                && let Err(err) =
                    crate::seerr::saved::remove_accounts_from_store(&self.local, targets)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            let backup_res = if self.is_local() {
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

        fn snapshot_token(
            &self,
            key: &VaultKey,
            include_inactive: bool,
        ) -> io::Result<super::TokenSnapshot> {
            let load_opt = |store: &dyn Vault| match store.load_token(key) {
                Ok(token) => Ok(token),
                Err(err) if err.kind() == io::ErrorKind::InvalidData => Ok(None),
                Err(err) => Err(err),
            };
            if self.is_local() {
                let active = load_opt(&self.local)?;
                let inactive_keychain = if include_inactive {
                    load_opt(&MacKeychainVault)?
                } else {
                    None
                };
                Ok(super::TokenSnapshot {
                    active,
                    inactive_local: None,
                    inactive_keychain,
                    inactive_backup: None,
                })
            } else {
                let active = load_opt(&MacKeychainVault)?;
                let inactive_local = if include_inactive && self.local.file_exists() {
                    load_opt(&self.local)?
                } else {
                    None
                };
                let inactive_backup = if include_inactive {
                    match self.local.load_token_from_backup(key) {
                        Ok(token) => token,
                        Err(err) if err.kind() == io::ErrorKind::InvalidData => None,
                        Err(err) => return Err(err),
                    }
                } else {
                    None
                };
                Ok(super::TokenSnapshot {
                    active,
                    inactive_local,
                    inactive_keychain: None,
                    inactive_backup,
                })
            }
        }

        fn restore_token_snapshot(
            &self,
            key: &VaultKey,
            label: &str,
            snapshot: &super::TokenSnapshot,
        ) -> io::Result<()> {
            let mut first_err = match &snapshot.active {
                Some(previous) => self.save_token(key, label, previous).err(),
                None => self.delete_token(key).err(),
            };
            if let Some(old_local) = &snapshot.inactive_local
                && let Err(err) = self.local.save_token(key, label, old_local)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if let Some(old_kc) = &snapshot.inactive_keychain
                && let Err(err) = MacKeychainVault.save_token(key, label, old_kc)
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

        fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            let mut keys = MacKeychainVault.list_jellyfin_keys()?;
            for key in self.local.list_jellyfin_keys()? {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            Ok(keys)
        }

        fn cleanup_local_staging_files(&self) -> io::Result<()> {
            let mut first_err = if self.is_local() {
                self.local.remove_migration_backup().err()
            } else {
                None
            };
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
            if self.is_local() {
                self.local.supported()
            } else {
                MacKeychainVault.supported()
            }
        }

        fn backend_name(&self) -> &'static str {
            if self.is_local() {
                self.local.backend_name()
            } else {
                MacKeychainVault.backend_name()
            }
        }

        fn set_local_file(&self, local: bool) {
            self.use_local_file.store(local, Ordering::Release);
        }

        fn set_mac_storage_ask(&self, ask: bool) {
            self.mac_storage_ask.store(ask, Ordering::Release);
        }

        fn has_inactive_local_token(&self, key: &VaultKey) -> bool {
            self.mac_storage_ask.load(Ordering::Acquire)
                && !self.is_local()
                && self.local.file_exists()
                && !matches!(self.local.load_token(key), Ok(None))
        }

        fn has_local_file_artifacts(&self) -> io::Result<bool> {
            self.local.has_artifacts()
        }

        fn expand_migration_keys(
            &self,
            _to_local: bool,
            keys: &[VaultKey],
        ) -> io::Result<Vec<VaultKey>> {
            let mut merged = super::reconcile_local_migration_keys(&self.local, keys)?;
            for key in MacKeychainVault.list_jellyfin_keys()? {
                if !merged.contains(&key) {
                    merged.push(key);
                }
            }
            Ok(merged)
        }

        fn reconcile_local_to_keychain(&self, keys: &[VaultKey]) -> io::Result<()> {
            if self.is_local() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Refusing to reconcile local store into Keychain while local file is active",
                ));
            }
            let all_keys = super::reconcile_local_migration_keys(&self.local, keys)?;
            let migration =
                super::prepare_stale_local_to_keychain(&self.local, &MacKeychainVault, &all_keys)
                    .map_err(|err| err.cause)?;
            cleanup_migrated_source(&self.local, &migration.copied)?;
            self.local.remove_migration_backup()?;
            self.local.cleanup_staging_files()?;
            if !self.local.is_empty()? {
                return Err(io::Error::other(
                    "Local session file still contains credentials after Keychain reconciliation",
                ));
            }
            Ok(())
        }

        fn reconcile_interrupted_ask_to_local(&self, _keys: &[VaultKey]) -> io::Result<()> {
            if self.is_local() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Refusing to revert local store while local file is active",
                ));
            }
            super::reconcile_interrupted_ask_to_local_vaults(&self.local)
        }

        fn prepare_local_file_migration(
            &self,
            op: super::MigrationOp,
            keys: &[VaultKey],
        ) -> Result<VaultMigration, super::PrepareMigrationError> {
            let keys = match super::reconcile_local_migration_keys(&self.local, keys) {
                Ok(keys) => keys,
                Err(cause) => {
                    return Err(super::PrepareMigrationError {
                        cause,
                        rollback_failed: false,
                    });
                }
            };
            match op {
                super::MigrationOp::ReconcileLocalToKeychain => {
                    let has_artifacts = match self.local.has_artifacts() {
                        Ok(v) => v,
                        Err(cause) => {
                            return Err(super::PrepareMigrationError {
                                cause,
                                rollback_failed: false,
                            });
                        }
                    };
                    if !has_artifacts {
                        return Ok(VaultMigration {
                            to_local: false,
                            copied: Vec::new(),
                            previous_dst: Vec::new(),
                        });
                    }
                    super::prepare_stale_local_to_keychain(&self.local, &MacKeychainVault, &keys)
                }
                super::MigrationOp::ReconcileAskToLocal => {
                    super::prepare_ask_to_local(&MacKeychainVault, &self.local, &keys)
                }
                super::MigrationOp::Switch { target_local } => {
                    if self.is_local() == target_local {
                        return Ok(VaultMigration {
                            to_local: target_local,
                            copied: Vec::new(),
                            previous_dst: Vec::new(),
                        });
                    }
                    let (src, dst): (&dyn Vault, &dyn Vault) = if target_local {
                        (&MacKeychainVault, &self.local)
                    } else {
                        (&self.local, &MacKeychainVault)
                    };
                    prepare_store_migration(src, dst, target_local, &keys)
                }
            }
        }

        fn rollback_local_file_migration(&self, migration: &VaultMigration) -> io::Result<()> {
            if migration.to_local {
                if self.local.restore_migration_backup()? {
                    self.local.cleanup_staging_files()?;
                    return Ok(());
                }
                return rollback_store_migration(&self.local, &migration.previous_dst);
            }
            rollback_store_migration(&MacKeychainVault, &migration.previous_dst)
        }

        fn commit_local_file_migration(&self, migration: &VaultMigration) -> io::Result<()> {
            self.use_local_file
                .store(migration.to_local, Ordering::Release);
            let src: &dyn Vault = if migration.to_local {
                &MacKeychainVault
            } else {
                &self.local
            };
            // Preference is already durably committed; always remove the pre-migration
            // backup and staging files even if deleting an unrelated source entry fails.
            let mut first_err = self.local.remove_migration_backup().err();
            if let Err(err) = cleanup_migrated_source(src, &migration.copied)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if let Err(err) = self.local.cleanup_staging_files()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            if first_err.is_none() && !migration.to_local && !self.local.is_empty()? {
                return Err(io::Error::other(
                    "Unaccounted credentials remain in local session file after Keychain migration",
                ));
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn cleanup_inactive_store(&self, local: bool, keys: &[VaultKey]) -> io::Result<()> {
            if self.is_local() == local {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Refusing to clear the active credential store",
                ));
            }
            if local {
                let all_keys = super::reconcile_local_migration_keys(&self.local, keys)?;
                let mut first_err = self.local.remove_migration_backup().err();
                if let Err(err) = cleanup_migrated_source(&self.local, &all_keys)
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
                if let Err(err) = self.local.cleanup_staging_files()
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
                if let Some(err) = first_err {
                    return Err(err);
                }
                if !self.local.is_empty()? {
                    return Err(io::Error::other(
                        "Local session file still contains credentials after inactive cleanup",
                    ));
                }
                Ok(())
            } else {
                let mut first_err = self.local.remove_migration_backup().err();
                if let Err(err) = cleanup_migrated_source(&MacKeychainVault, keys)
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
        }
    }
}

pub(super) fn validate_token(key: &VaultKey, token: &str) -> io::Result<()> {
    if matches!(key, VaultKey::Seerr) {
        return crate::seerr::saved::validate(token);
    }
    decode_jellyfin_secret(token).map(drop)
}

pub(super) fn sanitize_label(label: &str, fallback: &str) -> String {
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        fallback.chars().take(MAX_LABEL_CHARS).collect()
    } else {
        cleaned
    }
}

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
struct UnsupportedVault;

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
impl Vault for UnsupportedVault {
    fn save_token(&self, _: &VaultKey, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Stay signed in requires Windows Credential Manager or macOS Keychain",
        ))
    }

    fn load_token(&self, _: &VaultKey) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn delete_token(&self, _: &VaultKey) -> io::Result<()> {
        Ok(())
    }

    fn supported(&self) -> bool {
        false
    }

    fn backend_name(&self) -> &'static str {
        platform_vault_name()
    }
}

#[cfg(windows)]
pub(super) mod windows_vault {
    use super::{Vault, VaultKey, sanitize_label, validate_token};
    use std::{ffi::c_void, io, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_NOT_FOUND, GetLastError},
        Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
            CredEnumerateW, CredFree, CredReadW, CredWriteW,
        },
    };

    pub(crate) struct WindowsVault;

    struct CredGuard(*mut CREDENTIALW);

    impl Drop for CredGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `CredReadW` and is uniquely owned here.
                unsafe {
                    let cred = &*self.0;
                    if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0 {
                        let slice = std::slice::from_raw_parts_mut(
                            cred.CredentialBlob,
                            cred.CredentialBlobSize as usize,
                        );
                        super::zeroize_bytes(slice);
                    }
                    CredFree(self.0 as *const c_void);
                }
            }
        }
    }

    fn to_wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16()
            .filter(|&unit| unit != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    fn last_win32_error(fallback: &'static str) -> io::Error {
        // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
        let code = unsafe { GetLastError() };
        if code != 0 {
            io::Error::from_raw_os_error(code as i32)
        } else {
            io::Error::other(fallback)
        }
    }

    impl Vault for WindowsVault {
        fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            validate_token(key, token)?;
            let mut target = to_wide_nul(&key.windows_target());
            let label = sanitize_label(account_label, &key.account_id());
            let mut user = to_wide_nul(&label);
            let mut comment = to_wide_nul("FinSeerr session");
            let mut blob = token.as_bytes().to_vec();
            let blob_len = u32::try_from(blob.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "Session token is too large")
            })?;
            let cred = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Comment: comment.as_mut_ptr(),
                CredentialBlobSize: blob_len,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                UserName: user.as_mut_ptr(),
                ..Default::default()
            };
            // SAFETY: All pointers in `cred` stay valid for the synchronous call;
            // unused fields are zero-initialized via `Default`.
            let ok = unsafe { CredWriteW(&cred, 0) };
            let error = if ok == 0 {
                Some(last_win32_error(
                    "Could not save session token in Windows Credential Manager",
                ))
            } else {
                None
            };
            super::zeroize_bytes(&mut blob);
            match error {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            let target = to_wide_nul(&key.windows_target());
            let mut raw: *mut CREDENTIALW = ptr::null_mut();
            // SAFETY: `target` is NUL-terminated UTF-16 and `raw` is a valid out-pointer.
            let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(None);
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let guard = CredGuard(raw);
            if guard.0.is_null() {
                return Ok(None);
            }
            // SAFETY: `CredReadW` succeeded and `guard` owns this allocation until drop.
            let cred = unsafe { &*guard.0 };
            if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored session token was empty",
                ));
            }
            // SAFETY: `CredentialBlob` is readable for `CredentialBlobSize` bytes.
            let bytes = unsafe {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
            };
            let token = std::str::from_utf8(bytes)
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Stored session token was not valid UTF-8",
                    )
                })?
                .to_owned();
            validate_token(key, &token)?;
            Ok(Some(token))
        }

        fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            let target = to_wide_nul(&key.windows_target());
            // SAFETY: `target` is NUL-terminated UTF-16.
            let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(());
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(())
        }

        fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            let filter = to_wide_nul(&format!("{}:jellyfin:*", crate::ID.product));
            let mut count: u32 = 0;
            let mut creds: *mut *mut CREDENTIALW = ptr::null_mut();
            // SAFETY: `filter` is NUL-terminated UTF-16; `count` and `creds` are valid out-pointers.
            let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(Vec::new());
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            struct CredArrayGuard {
                ptr: *mut *mut CREDENTIALW,
                count: usize,
            }
            impl Drop for CredArrayGuard {
                fn drop(&mut self) {
                    if !self.ptr.is_null() {
                        // SAFETY: `self.ptr` was allocated by `CredEnumerateW` with `self.count` items.
                        unsafe {
                            let entries = std::slice::from_raw_parts(self.ptr, self.count);
                            for &entry in entries {
                                if !entry.is_null() {
                                    let cred = &*entry;
                                    if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0
                                    {
                                        let blob = std::slice::from_raw_parts_mut(
                                            cred.CredentialBlob,
                                            cred.CredentialBlobSize as usize,
                                        );
                                        super::zeroize_bytes(blob);
                                    }
                                }
                            }
                            CredFree(self.ptr as *const c_void);
                        }
                    }
                }
            }
            let guard = CredArrayGuard {
                ptr: creds,
                count: count as usize,
            };
            if guard.ptr.is_null() || guard.count == 0 {
                return Ok(Vec::new());
            }
            let prefix = format!("{}:", crate::ID.product);
            let mut keys = Vec::new();
            // SAFETY: `guard.ptr` points to `guard.count` valid `*mut CREDENTIALW` pointers.
            let entries = unsafe { std::slice::from_raw_parts(guard.ptr, guard.count) };
            for &entry in entries {
                if entry.is_null() {
                    continue;
                }
                // SAFETY: `entry` is non-null and owned by `guard`.
                let target_ptr = unsafe { (*entry).TargetName };
                if target_ptr.is_null() {
                    continue;
                }
                let mut len = 0usize;
                // SAFETY: `TargetName` is a NUL-terminated UTF-16 string.
                while unsafe { *target_ptr.add(len) } != 0 {
                    len += 1;
                }
                // SAFETY: `len` UTF-16 units precede the NUL terminator.
                let wide = unsafe { std::slice::from_raw_parts(target_ptr, len) };
                let Ok(target) = String::from_utf16(wide) else {
                    continue;
                };
                if let Some(account) = target.strip_prefix(&prefix)
                    && let Ok(key @ VaultKey::Jellyfin { .. }) =
                        VaultKey::from_macos_account(account)
                    && !keys.contains(&key)
                {
                    keys.push(key);
                }
            }
            Ok(keys)
        }

        fn supported(&self) -> bool {
            true
        }

        fn backend_name(&self) -> &'static str {
            "Windows Credential Manager"
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) mod macos_vault {
    use super::{Vault, VaultKey, sanitize_label, validate_token};
    use std::{ffi::c_void, io, ptr};

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFMutableDictionaryRef = *mut c_void;
    type CFIndex = isize;
    type CFTypeID = usize;
    type OSStatus = i32;

    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const ERR_SEC_SUCCESS: OSStatus = 0;
    const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;
    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        static kCFBooleanTrue: CFTypeRef;

        fn CFArrayGetTypeID() -> CFTypeID;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
        fn CFDictionaryGetTypeID() -> CFTypeID;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> CFTypeRef;
        fn CFDictionaryCreateMutable(
            allocator: CFAllocatorRef,
            capacity: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFMutableDictionaryRef;
        fn CFDictionarySetValue(
            the_dict: CFMutableDictionaryRef,
            key: *const c_void,
            value: *const c_void,
        );
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut u8,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
        fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFDataGetTypeID() -> CFTypeID;
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFStringRef;
        static kSecClassGenericPassword: CFStringRef;
        static kSecAttrService: CFStringRef;
        static kSecAttrAccount: CFStringRef;
        static kSecAttrLabel: CFStringRef;
        static kSecAttrAccessible: CFStringRef;
        static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFStringRef;
        static kSecValueData: CFStringRef;
        static kSecReturnAttributes: CFStringRef;
        static kSecReturnData: CFStringRef;
        static kSecMatchLimit: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;
        static kSecMatchLimitAll: CFStringRef;

        fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemUpdate(query: CFDictionaryRef, attributes_to_update: CFDictionaryRef)
        -> OSStatus;
        fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
    }

    pub(crate) struct MacKeychainVault;

    struct CfOwned(CFTypeRef);

    impl CfOwned {
        fn new(ptr: CFTypeRef) -> io::Result<Self> {
            if ptr.is_null() {
                Err(io::Error::other("CoreFoundation allocation failed"))
            } else {
                Ok(Self(ptr))
            }
        }

        fn as_ptr(&self) -> CFTypeRef {
            self.0
        }
    }

    impl Drop for CfOwned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned CoreFoundation object.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct CfDict(CFMutableDictionaryRef);

    impl CfDict {
        fn new(capacity: CFIndex) -> io::Result<Self> {
            // SAFETY: Passing null allocator and CoreFoundation's standard type callbacks.
            let ptr = unsafe {
                CFDictionaryCreateMutable(
                    ptr::null(),
                    capacity,
                    (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
                    (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
                )
            };
            if ptr.is_null() {
                Err(io::Error::other(
                    "Could not create macOS Keychain query dictionary",
                ))
            } else {
                Ok(Self(ptr))
            }
        }

        fn set(&mut self, key: CFTypeRef, value: CFTypeRef) {
            // SAFETY: `self.0` is a live mutable CFDictionary; `key` and `value` are valid CF types.
            unsafe { CFDictionarySetValue(self.0, key, value) };
        }

        fn as_ref(&self) -> CFDictionaryRef {
            self.0.cast_const()
        }
    }

    impl Drop for CfDict {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned CFMutableDictionaryRef.
                unsafe { CFRelease(self.0.cast_const()) };
            }
        }
    }

    fn cf_string(text: &str) -> io::Result<CfOwned> {
        let len = CFIndex::try_from(text.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "Keychain string is too large")
        })?;
        // SAFETY: `text` bytes are valid UTF-8 for `len` bytes.
        let ptr = unsafe {
            CFStringCreateWithBytes(ptr::null(), text.as_ptr(), len, CF_STRING_ENCODING_UTF8, 0)
        };
        CfOwned::new(ptr)
    }

    fn cf_data(bytes: &[u8]) -> io::Result<CfOwned> {
        let len = CFIndex::try_from(bytes.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "Keychain value is too large")
        })?;
        // SAFETY: `bytes` is readable for `len` bytes.
        let ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), len) };
        CfOwned::new(ptr)
    }

    fn base_query(key: &VaultKey) -> io::Result<CfDict> {
        let service = cf_string(key.macos_service())?;
        let account = cf_string(&key.macos_account())?;
        let mut dict = CfDict::new(6)?;
        // SAFETY: Security framework constants are valid CFStringRef globals.
        unsafe {
            dict.set(kSecClass, kSecClassGenericPassword);
            dict.set(kSecAttrService, service.as_ptr());
            dict.set(kSecAttrAccount, account.as_ptr());
        }
        Ok(dict)
    }

    fn keychain_error(status: OSStatus) -> io::Error {
        io::Error::other(format!("macOS Keychain error ({status})"))
    }

    fn extract_cf_string(raw: CFTypeRef) -> Option<String> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(raw) != CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: Type ID was verified to be CFString.
        let len = unsafe { CFStringGetLength(raw) };
        if len < 0 {
            return None;
        }
        // SAFETY: `len >= 0` is a valid CFString length.
        let max_bytes = unsafe { CFStringGetMaximumSizeForEncoding(len, CF_STRING_ENCODING_UTF8) };
        if max_bytes < 0 {
            return None;
        }
        let buf_len = usize::try_from(max_bytes.checked_add(1)?).ok()?;
        if buf_len == 0 || buf_len > 16 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; buf_len];
        // SAFETY: `buf` has capacity `buf_len` for UTF-8 C string output.
        let ok = unsafe {
            CFStringGetCString(
                raw,
                buf.as_mut_ptr(),
                CFIndex::try_from(buf_len).ok()?,
                CF_STRING_ENCODING_UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        std::str::from_utf8(&buf[..end]).ok().map(str::to_owned)
    }

    fn collect_jellyfin_key_from_dict(dict: CFTypeRef, keys: &mut Vec<VaultKey>) {
        if dict.is_null() {
            return;
        }
        // SAFETY: `dict` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(dict) != CFDictionaryGetTypeID() } {
            return;
        }
        // SAFETY: Type ID was verified to be CFDictionary; `kSecAttrAccount` is a valid key.
        let account_raw = unsafe { CFDictionaryGetValue(dict, kSecAttrAccount) };
        if let Some(account) = extract_cf_string(account_raw)
            && let Ok(key @ VaultKey::Jellyfin { .. }) = VaultKey::from_macos_account(&account)
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }

    impl Vault for MacKeychainVault {
        fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            validate_token(key, token)?;
            let mut add = base_query(key)?;
            let label_text = format!(
                "FinSeerr ({})",
                sanitize_label(account_label, &key.account_id())
            );
            let label = cf_string(&label_text)?;
            let data = cf_data(token.as_bytes())?;
            // SAFETY: Security framework constants are valid CFStringRef globals.
            unsafe {
                add.set(kSecAttrLabel, label.as_ptr());
                add.set(
                    kSecAttrAccessible,
                    kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                );
                add.set(kSecValueData, data.as_ptr());
            }
            // SAFETY: `add` is a valid Keychain attributes dictionary.
            let status = unsafe { SecItemAdd(add.as_ref(), ptr::null_mut()) };
            if status == ERR_SEC_SUCCESS {
                return Ok(());
            }
            if status == ERR_SEC_DUPLICATE_ITEM {
                let query = base_query(key)?;
                let mut update = CfDict::new(3)?;
                // SAFETY: Security framework constants are valid CFStringRef globals.
                unsafe {
                    update.set(kSecAttrLabel, label.as_ptr());
                    update.set(
                        kSecAttrAccessible,
                        kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                    );
                    update.set(kSecValueData, data.as_ptr());
                }
                // SAFETY: Both dictionaries are valid Keychain dictionaries.
                let update_status = unsafe { SecItemUpdate(query.as_ref(), update.as_ref()) };
                return if update_status == ERR_SEC_SUCCESS {
                    Ok(())
                } else {
                    Err(keychain_error(update_status))
                };
            }
            Err(keychain_error(status))
        }

        fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            let mut query = base_query(key)?;
            // SAFETY: CoreFoundation and Security globals are valid CFTypeRef constants.
            unsafe {
                query.set(kSecReturnData, kCFBooleanTrue);
                query.set(kSecMatchLimit, kSecMatchLimitOne);
            }
            let mut result: CFTypeRef = ptr::null();
            // SAFETY: `query` is a valid dictionary and `result` receives a retained CFTypeRef.
            let status = unsafe { SecItemCopyMatching(query.as_ref(), &mut result) };
            if status == ERR_SEC_ITEM_NOT_FOUND {
                return Ok(None);
            }
            if status != ERR_SEC_SUCCESS {
                return Err(keychain_error(status));
            }
            let owned = CfOwned::new(result)?;
            // SAFETY: `owned` is a non-null CoreFoundation object.
            if unsafe { CFGetTypeID(owned.as_ptr()) != CFDataGetTypeID() } {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Unexpected macOS Keychain item type",
                ));
            }
            // SAFETY: Type ID was verified to be CFData.
            let len = unsafe { CFDataGetLength(owned.as_ptr()) };
            if len <= 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored session token was empty",
                ));
            }
            // SAFETY: Type ID was verified to be CFData and `len > 0`.
            let ptr = unsafe { CFDataGetBytePtr(owned.as_ptr()) };
            if ptr.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored session token had no bytes",
                ));
            }
            // SAFETY: `ptr` is readable for `len` bytes while `owned` is alive.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            let token = std::str::from_utf8(bytes)
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Stored session token was not valid UTF-8",
                    )
                })?
                .to_owned();
            validate_token(key, &token)?;
            Ok(Some(token))
        }

        fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            let query = base_query(key)?;
            // SAFETY: `query` is a valid Keychain query dictionary.
            let status = unsafe { SecItemDelete(query.as_ref()) };
            if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
                Ok(())
            } else {
                Err(keychain_error(status))
            }
        }

        fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            let service = cf_string(crate::ID.product)?;
            let mut query = CfDict::new(4)?;
            // SAFETY: CoreFoundation and Security framework globals are valid CFTypeRef constants.
            unsafe {
                query.set(kSecClass, kSecClassGenericPassword);
                query.set(kSecAttrService, service.as_ptr());
                query.set(kSecReturnAttributes, kCFBooleanTrue);
                query.set(kSecMatchLimit, kSecMatchLimitAll);
            }
            let mut result: CFTypeRef = ptr::null();
            // SAFETY: `query` is a valid dictionary and `result` receives a retained CFTypeRef.
            let status = unsafe { SecItemCopyMatching(query.as_ref(), &mut result) };
            if status == ERR_SEC_ITEM_NOT_FOUND {
                return Ok(Vec::new());
            }
            if status != ERR_SEC_SUCCESS {
                return Err(keychain_error(status));
            }
            let owned = CfOwned::new(result)?;
            let mut keys = Vec::new();
            // SAFETY: `owned` is a non-null CoreFoundation object.
            let type_id = unsafe { CFGetTypeID(owned.as_ptr()) };
            // SAFETY: Checking against CoreFoundation type IDs.
            if unsafe { type_id == CFArrayGetTypeID() } {
                // SAFETY: Type ID was verified to be CFArray.
                let count = unsafe { CFArrayGetCount(owned.as_ptr()) };
                for idx in 0..count {
                    // SAFETY: `idx` is within `0..count`.
                    let item = unsafe { CFArrayGetValueAtIndex(owned.as_ptr(), idx) };
                    collect_jellyfin_key_from_dict(item, &mut keys);
                }
            } else {
                collect_jellyfin_key_from_dict(owned.as_ptr(), &mut keys);
            }
            Ok(keys)
        }

        fn supported(&self) -> bool {
            true
        }

        fn backend_name(&self) -> &'static str {
            "macOS Keychain"
        }
    }
}

#[cfg(test)]
pub(crate) struct MemoryVault {
    entries: std::sync::Mutex<std::collections::HashMap<VaultKey, String>>,
    fail_writes: std::sync::atomic::AtomicBool,
    fail_deletes: std::sync::atomic::AtomicBool,
    supported: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl MemoryVault {
    pub(crate) fn new() -> Self {
        Self {
            entries: Default::default(),
            fail_writes: std::sync::atomic::AtomicBool::new(false),
            fail_deletes: std::sync::atomic::AtomicBool::new(false),
            supported: std::sync::atomic::AtomicBool::new(true),
        }
    }

    pub(crate) fn set_fail_writes(&self, fail: bool) {
        self.fail_writes
            .store(fail, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn set_fail_deletes(&self, fail: bool) {
        self.fail_deletes
            .store(fail, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn get_raw(&self, key: &VaultKey) -> Option<String> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    pub(crate) fn insert_raw(&self, key: VaultKey, value: String) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, value);
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
impl Vault for MemoryVault {
    fn save_token(&self, key: &VaultKey, _: &str, token: &str) -> io::Result<()> {
        if self.fail_writes.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::other("Simulated vault write failure"));
        }
        validate_token(key, token)?;
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), token.to_owned());
        Ok(())
    }

    fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
        let Some(token) = self.get_raw(key) else {
            return Ok(None);
        };
        validate_token(key, &token)?;
        Ok(Some(token))
    }

    fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
        if self.fail_deletes.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::other("Simulated vault delete failure"));
        }
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        Ok(())
    }

    fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter(|k| matches!(k, VaultKey::Jellyfin { .. }))
            .cloned()
            .collect())
    }

    fn supported(&self) -> bool {
        self.supported.load(std::sync::atomic::Ordering::Acquire)
    }

    fn backend_name(&self) -> &'static str {
        platform_vault_name()
    }
}
