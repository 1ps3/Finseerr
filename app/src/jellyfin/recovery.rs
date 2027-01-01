//! Local recovery store for unsynced Jellyfin playback progress.
//! Stores minimal per-(server, account) position records without credentials,
//! URLs, usernames or media titles, and reconciles them safely on reconnect
//! without timers or overwriting newer remote progress.
use super::{Method, Response, Server, Stream, TICKS, bytes, field, ticks, valid_id};
use reqwest::header::DATE;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(test)]
use std::sync::Arc;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const SCHEMA_VERSION: u8 = 1;
const MAX_ENTRIES: usize = 64;
const FETCH_BATCH_SIZE: usize = 32;
const MAX_POST_CONCURRENCY: usize = 4;
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_POSITION_TICKS: u64 = 36_000_000_000_000;
const REPORT_TIMEOUT: Duration = Duration::from_secs(3);
const SYNC_BUDGET: Duration = Duration::from_secs(10);
const SYNC_ACK_GRACE_MS: i64 = 2_000;
const CLOCK_JUMP_TOLERANCE_MS: i64 = 5_000;
const RUNTIME_MARGIN_TICKS: u64 = 20_000_000;

static STORE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static ACTIVE_PLAYBACK: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
static SYNCING_ACCOUNTS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

#[cfg(test)]
static TEST_DIRS: OnceLock<Mutex<std::collections::HashMap<String, PathBuf>>> = OnceLock::new();

fn store_lock() -> &'static Mutex<()> {
    STORE_LOCK.get_or_init(|| Mutex::new(()))
}

fn active_playback() -> &'static Mutex<HashSet<(String, String)>> {
    ACTIVE_PLAYBACK.get_or_init(|| Mutex::new(HashSet::new()))
}

fn syncing_accounts() -> &'static Mutex<HashSet<String>> {
    SYNCING_ACCOUNTS.get_or_init(|| Mutex::new(HashSet::new()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    account: String,
    items: Vec<Pending>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    item: String,
    source: String,
    position_ticks: u64,
    started_at_ms: i64,
    recorded_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    synced_ticks: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    synced_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    synced_server_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReportResult {
    Delivered { server_date_ms: Option<i64> },
    Retryable,
    Permanent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteState {
    position_ticks: u64,
    played: bool,
    play_count: u64,
    last_played_ms: Option<i64>,
    last_played_raw: bool,
    runtime_ticks: Option<u64>,
    server_now_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    Apply(u64),
    Drop,
}

enum FetchError {
    ItemGone,
    Transient,
}

enum BatchFetchError {
    Rejected,
    Transient,
}

#[derive(Clone, Debug)]
struct Store {
    dir: Option<PathBuf>,
    #[cfg(test)]
    flushes: Arc<AtomicUsize>,
}

impl Store {
    fn for_account(account: &str) -> Self {
        #[cfg(test)]
        {
            let dir = TEST_DIRS
                .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(account)
                .cloned();
            Self {
                dir,
                flushes: Arc::new(AtomicUsize::new(0)),
            }
        }
        #[cfg(not(test))]
        {
            let _ = account;
            Self { dir: profile_dir() }
        }
    }

    #[cfg(test)]
    fn at(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            flushes: Arc::new(AtomicUsize::new(0)),
        }
    }

    #[cfg(test)]
    fn flush_count(&self) -> usize {
        self.flushes.load(Ordering::Relaxed)
    }

    fn path(&self, account: &str) -> Option<PathBuf> {
        if !valid_account(account) {
            return None;
        }
        let dir = self.dir.as_ref()?;
        Some(dir.join(format!("{}.json", sha256_hex(account.as_bytes()))))
    }

    fn has_pending(&self, account: &str) -> bool {
        let Some(path) = self.path(account) else {
            return false;
        };
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        path.is_file()
    }

    fn load(&self, account: &str) -> Option<Record> {
        let path = self.path(account)?;
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        read_record(&path, account).ok().flatten()
    }

    fn upsert(&self, account: &str, entry: Pending) {
        if !valid_pending(&entry) {
            return;
        }
        let Some(path) = self.path(account) else {
            return;
        };
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut record = read_record(&path, account)
            .ok()
            .flatten()
            .unwrap_or_else(|| Record {
                version: SCHEMA_VERSION,
                account: account.to_owned(),
                items: Vec::new(),
            });
        record.items.retain(|existing| existing.item != entry.item);
        record.items.push(entry);
        if record.items.len() > MAX_ENTRIES {
            // Keep the most recently updated unsynced positions within the small cap.
            record.items.sort_by_key(|item| item.recorded_at_ms);
            let excess = record.items.len() - MAX_ENTRIES;
            record.items.drain(..excess);
        }
        let _ = write_record(&path, &record);
    }

    fn remove_item(&self, account: &str, item: &str) {
        if !valid_id(item) {
            return;
        }
        let Some(path) = self.path(account) else {
            return;
        };
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        let Ok(Some(mut record)) = read_record(&path, account) else {
            return;
        };
        let before = record.items.len();
        record.items.retain(|entry| entry.item != item);
        if record.items.len() != before {
            #[cfg(test)]
            self.flushes.fetch_add(1, Ordering::Relaxed);
            let _ = write_or_delete(&path, &record);
        }
    }

    // Remove all reconciled entries in a single locked read-modify-write + sync_all(),
    // preserving any entry replaced by a newer offline failure while network I/O ran.
    fn remove_batch_if_unchanged(&self, account: &str, expected: &[Pending]) {
        if expected.is_empty() {
            return;
        }
        let Some(path) = self.path(account) else {
            return;
        };
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        let Ok(Some(mut record)) = read_record(&path, account) else {
            return;
        };
        let before = record.items.len();
        record.items.retain(|entry| !expected.contains(entry));
        if record.items.len() != before {
            #[cfg(test)]
            self.flushes.fetch_add(1, Ordering::Relaxed);
            let _ = write_or_delete(&path, &record);
        }
    }

    fn remove_empty_or_invalid(&self, account: &str) {
        let Some(path) = self.path(account) else {
            return;
        };
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(Some(record)) = read_record(&path, account)
            && !record.items.is_empty()
        {
            return;
        }
        let _ = fs::remove_file(&path);
    }
}

#[cfg(not(test))]
fn profile_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    #[cfg(not(windows))]
    let root = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
    Some(root.join(crate::ID.product).join("progress"))
}

fn valid_account(account: &str) -> bool {
    account
        .split_once(':')
        .is_some_and(|(server, user)| valid_id(server) && valid_id(user))
}

fn valid_pending(entry: &Pending) -> bool {
    valid_id(&entry.item)
        && valid_id(&entry.source)
        && entry.position_ticks > 0
        && entry.position_ticks <= MAX_POSITION_TICKS
        && entry.synced_ticks.is_none_or(|t| t <= MAX_POSITION_TICKS)
}

fn read_record(path: &Path, expected_account: &str) -> io::Result<Option<Record>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut raw = Vec::with_capacity(meta.len() as usize);
    io::Read::take(file, MAX_FILE_BYTES + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let record: Record =
        serde_json::from_slice(&raw).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if record.version != SCHEMA_VERSION
        || record.account != expected_account
        || !valid_account(&record.account)
        || record.items.len() > MAX_ENTRIES
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut seen = HashSet::with_capacity(record.items.len());
    for entry in &record.items {
        if !valid_pending(entry) || !seen.insert(entry.item.as_str()) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
    Ok(Some(record))
}

fn write_or_delete(path: &Path, record: &Record) -> io::Result<()> {
    if record.items.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    } else {
        write_record(path, record)
    }
}

fn write_record(path: &Path, record: &Record) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("progress");
    let temp = dir.join(format!("{stem}.{}.tmp", Uuid::new_v4().simple()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| -> io::Result<()> {
        let mut file = options.open(&temp)?;
        serde_json::to_writer(&mut file, record)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}

pub(super) fn classify_report(result: reqwest::Result<Response>) -> ReportResult {
    match result {
        Ok(resp) => match resp.status().as_u16() {
            200..=299 => {
                let server_date_ms = resp
                    .headers()
                    .get(DATE)
                    .and_then(|h| h.to_str().ok())
                    .and_then(parse_http_date_ms);
                ReportResult::Delivered { server_date_ms }
            }
            400 | 404 | 405 | 422 => ReportResult::Permanent,
            _ => ReportResult::Retryable,
        },
        Err(_) => ReportResult::Retryable,
    }
}

pub(crate) struct Reporter {
    stream: Stream,
    account: Option<String>,
    store: Store,
    started_at_ms: i64,
    synced_ticks: Option<u64>,
    synced_at_ms: Option<i64>,
    synced_server_ms: Option<i64>,
    dirty: bool,
    checked_clean: bool,
}

impl Reporter {
    pub(super) fn new(stream: Stream, account: Option<String>) -> Self {
        let account = account.filter(|id| valid_account(id));
        let store = account.as_deref().map(Store::for_account).unwrap_or(Store {
            dir: None,
            #[cfg(test)]
            flushes: Arc::new(AtomicUsize::new(0)),
        });
        Self::with_store(stream, account, store, now_ms())
    }

    fn with_store(
        stream: Stream,
        account: Option<String>,
        store: Store,
        started_at_ms: i64,
    ) -> Self {
        if let Some(ref account_id) = account
            && valid_id(&stream.item)
        {
            active_playback()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((account_id.clone(), stream.item.clone()));
        }
        Self {
            stream,
            account,
            store,
            started_at_ms,
            synced_ticks: None,
            synced_at_ms: None,
            synced_server_ms: None,
            dirty: false,
            checked_clean: false,
        }
    }

    pub(crate) fn report(&mut self, event: &str, position: f64, paused: bool, seekable: bool) {
        self.report_at(event, position, paused, seekable, now_ms());
    }

    fn report_at(&mut self, event: &str, position: f64, paused: bool, seekable: bool, at_ms: i64) {
        let Some(outcome) = self.stream.send_report(event, position, paused, seekable) else {
            return;
        };
        let Some(account) = self.account.as_deref() else {
            return;
        };
        let pos_ticks = position_to_ticks(position);
        match outcome {
            ReportResult::Delivered { server_date_ms } => {
                self.synced_at_ms = Some(at_ms);
                if let Some(date_ms) = server_date_ms {
                    self.synced_server_ms = Some(date_ms);
                }
                if matches!(event, "progress" | "stop") {
                    if let Some(t) = pos_ticks {
                        self.synced_ticks = Some(t);
                    }
                    if self.dirty || !self.checked_clean {
                        self.store.remove_item(account, &self.stream.item);
                        self.dirty = false;
                        self.checked_clean = true;
                    }
                }
            }
            ReportResult::Permanent => {
                if self.dirty || !self.checked_clean {
                    self.store.remove_item(account, &self.stream.item);
                    self.dirty = false;
                    self.checked_clean = true;
                }
            }
            ReportResult::Retryable => {
                // Only progress and stop carry watched playback advancement; never persist
                // zero ticks or an initial start before playback advances.
                if !matches!(event, "progress" | "stop") {
                    return;
                }
                let Some(position_ticks) = pos_ticks.filter(|&t| t > 0) else {
                    return;
                };
                self.store.upsert(
                    account,
                    Pending {
                        item: self.stream.item.clone(),
                        source: self.stream.source.clone(),
                        position_ticks,
                        started_at_ms: self.started_at_ms,
                        recorded_at_ms: at_ms,
                        synced_ticks: self.synced_ticks,
                        synced_at_ms: self.synced_at_ms,
                        synced_server_ms: self.synced_server_ms,
                    },
                );
                self.dirty = true;
                self.checked_clean = true;
            }
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if let Some(ref account_id) = self.account {
            active_playback()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(account_id.clone(), self.stream.item.clone()));
        }
    }
}

struct SyncGuard(String);

impl SyncGuard {
    fn try_acquire(account: &str) -> Option<Self> {
        let mut set = syncing_accounts().lock().unwrap_or_else(|e| e.into_inner());
        if set.insert(account.to_owned()) {
            Some(Self(account.to_owned()))
        } else {
            None
        }
    }
}

impl Drop for SyncGuard {
    fn drop(&mut self) {
        syncing_accounts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

impl Server {
    pub(crate) fn has_pending_progress(&self) -> bool {
        Store::for_account(&self.id).has_pending(&self.id)
    }

    pub(crate) fn sync_pending_progress(&self) -> usize {
        self.sync_pending_progress_in(&Store::for_account(&self.id), now_ms)
    }

    fn sync_pending_progress_in(&self, store: &Store, clock: impl Fn() -> i64) -> usize {
        if !valid_account(&self.id) || !store.has_pending(&self.id) {
            return 0;
        }
        let Some(_guard) = SyncGuard::try_acquire(&self.id) else {
            return 0;
        };
        let Some(record) = store.load(&self.id) else {
            store.remove_empty_or_invalid(&self.id);
            return 0;
        };
        if record.items.is_empty() {
            store.remove_empty_or_invalid(&self.id);
            return 0;
        }
        let started = Instant::now();
        let active_items: HashSet<String> = {
            let active = active_playback().lock().unwrap_or_else(|e| e.into_inner());
            record
                .items
                .iter()
                .filter(|p| active.contains(&(self.id.clone(), p.item.clone())))
                .map(|p| p.item.clone())
                .collect()
        };

        let mut to_remove: Vec<Pending> = Vec::new();
        let mut candidates: Vec<Pending> = Vec::with_capacity(record.items.len());
        for pending in record.items {
            if active_items.contains(&pending.item) {
                continue;
            }
            if !valid_id(&pending.item) {
                to_remove.push(pending);
                continue;
            }
            candidates.push(pending);
        }

        // Batch-fetch lightweight remote UserData in chunks instead of N serial full-DTO GETs.
        let mut to_apply: Vec<(Pending, u64)> = Vec::new();
        for chunk in candidates.chunks(FETCH_BATCH_SIZE) {
            if started.elapsed() >= SYNC_BUDGET {
                break;
            }
            let ids: Vec<&str> = chunk.iter().map(|p| p.item.as_str()).collect();
            let (batch, stopped_on_transient) = self.fetch_remote_progress_batch(&ids, started);
            let now = clock();
            for pending in chunk {
                match batch.get(&pending.item) {
                    Some(Ok(remote)) => match decide(pending, remote, now) {
                        Decision::Drop => to_remove.push(pending.clone()),
                        Decision::Apply(target_ticks) => {
                            to_apply.push((pending.clone(), target_ticks));
                        }
                    },
                    Some(Err(FetchError::ItemGone)) => to_remove.push(pending.clone()),
                    Some(Err(FetchError::Transient)) | None => {}
                }
            }
            if stopped_on_transient {
                break;
            }
        }

        let mut applied = 0usize;
        if to_apply.len() == 1 {
            if started.elapsed() < SYNC_BUDGET {
                let (pending, target_ticks) = to_apply.pop().unwrap();
                if self.playback_active(&pending.item) {
                    store.remove_batch_if_unchanged(&self.id, &to_remove);
                    return 0;
                }
                match self.replay_stopped(&pending, target_ticks) {
                    ReportResult::Delivered { .. } => {
                        to_remove.push(pending);
                        applied += 1;
                    }
                    ReportResult::Permanent => {
                        to_remove.push(pending);
                    }
                    ReportResult::Retryable => {}
                }
            }
        } else if !to_apply.is_empty() {
            // Bounded concurrent POST Sessions/Playing/Stopped across independent items.
            let workers = to_apply.len().min(MAX_POST_CONCURRENCY);
            let cursor = AtomicUsize::new(0);
            let retryable_hit = AtomicBool::new(false);
            let slots: Vec<Mutex<Option<ReportResult>>> =
                (0..to_apply.len()).map(|_| Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                let items = &to_apply;
                let slots_ref = &slots;
                let cursor_ref = &cursor;
                let retry_ref = &retryable_hit;
                for _ in 0..workers {
                    scope.spawn(move || {
                        loop {
                            if started.elapsed() >= SYNC_BUDGET || retry_ref.load(Ordering::Acquire)
                            {
                                break;
                            }
                            let idx = cursor_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= items.len() {
                                break;
                            }
                            let (pending, target_ticks) = &items[idx];
                            // Another playback can begin while earlier requests are running.
                            if self.playback_active(&pending.item) {
                                continue;
                            }
                            let outcome = self.replay_stopped(pending, *target_ticks);
                            if matches!(outcome, ReportResult::Retryable) {
                                retry_ref.store(true, Ordering::Release);
                            }
                            *slots_ref[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(outcome);
                        }
                    });
                }
            });
            let results: Vec<Option<ReportResult>> = slots
                .into_iter()
                .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
                .collect();
            for ((pending, _), outcome) in to_apply.into_iter().zip(results) {
                match outcome {
                    Some(ReportResult::Delivered { .. }) => {
                        to_remove.push(pending);
                        applied += 1;
                    }
                    Some(ReportResult::Permanent) => {
                        to_remove.push(pending);
                    }
                    Some(ReportResult::Retryable) | None => {}
                }
            }
        }

        // Single batched disk flush (at most 1 sync_all() instead of up to 64).
        store.remove_batch_if_unchanged(&self.id, &to_remove);
        applied
    }

    fn playback_active(&self, item: &str) -> bool {
        active_playback()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(self.id.clone(), item.to_owned()))
    }

    fn fetch_remote_progress_batch(
        &self,
        item_ids: &[&str],
        started: Instant,
    ) -> (HashMap<String, Result<RemoteState, FetchError>>, bool) {
        if item_ids.is_empty() {
            return (HashMap::new(), false);
        }
        let mut results = match self.fetch_remote_progress_batch_once(item_ids) {
            Ok(results) => results,
            Err(BatchFetchError::Transient) => return (HashMap::new(), true),
            Err(BatchFetchError::Rejected) => HashMap::with_capacity(item_ids.len()),
        };
        // An Items list can be incomplete or rejected as a whole. Only an
        // individual lookup can establish that an omitted item is gone.
        for &id in item_ids {
            if results.contains_key(id) {
                continue;
            }
            if started.elapsed() >= SYNC_BUDGET {
                return (results, true);
            }
            let result = self.fetch_remote_progress(id);
            let transient = matches!(result, Err(FetchError::Transient));
            results.insert(id.to_owned(), result);
            if transient {
                return (results, true);
            }
        }
        (results, false)
    }

    fn fetch_remote_progress(&self, item_id: &str) -> Result<RemoteState, FetchError> {
        if !valid_id(item_id) {
            return Err(FetchError::ItemGone);
        }
        let resp = self
            .api
            .request(Method::GET, &format!("Items/{item_id}"))
            .query(&[("UserId", self.user.as_str())])
            .timeout(REPORT_TIMEOUT)
            .send()
            .map_err(|_| FetchError::Transient)?;
        match resp.status().as_u16() {
            200..=299 => {}
            400 | 404 | 422 => return Err(FetchError::ItemGone),
            _ => return Err(FetchError::Transient),
        }
        let server_now_ms = resp
            .headers()
            .get(DATE)
            .and_then(|h| h.to_str().ok())
            .and_then(parse_http_date_ms);
        let raw = bytes(resp, 4 << 20).map_err(|_| FetchError::Transient)?;
        let item: Value = serde_json::from_slice(&raw).map_err(|_| FetchError::Transient)?;
        if field(&item, "Id") != item_id {
            return Err(FetchError::Transient);
        }
        parse_remote_state(&item, server_now_ms)
    }

    fn fetch_remote_progress_batch_once(
        &self,
        item_ids: &[&str],
    ) -> Result<HashMap<String, Result<RemoteState, FetchError>>, BatchFetchError> {
        let joined = item_ids.join(",");
        let limit = item_ids.len().to_string();
        let resp = self
            .api
            .request(Method::GET, "Items")
            .query(&[
                ("UserId", self.user.as_str()),
                ("Ids", joined.as_str()),
                ("Recursive", "true"),
                ("CollapseBoxSetItems", "false"),
                ("EnableUserData", "true"),
                ("EnableImages", "false"),
                ("EnableTotalRecordCount", "false"),
                ("Limit", limit.as_str()),
            ])
            .timeout(REPORT_TIMEOUT)
            .send()
            .map_err(|_| BatchFetchError::Transient)?;
        match resp.status().as_u16() {
            200..=299 => {}
            400 | 404 | 422 => return Err(BatchFetchError::Rejected),
            _ => return Err(BatchFetchError::Transient),
        }
        let server_now_ms = resp
            .headers()
            .get(DATE)
            .and_then(|h| h.to_str().ok())
            .and_then(parse_http_date_ms);
        let raw = bytes(resp, 4 << 20).map_err(|_| BatchFetchError::Transient)?;
        let reply: Value = serde_json::from_slice(&raw).map_err(|_| BatchFetchError::Transient)?;
        let Some(items) = reply.get("Items").and_then(Value::as_array) else {
            return Err(BatchFetchError::Transient);
        };
        let requested: HashSet<&str> = item_ids.iter().copied().collect();
        let mut results: HashMap<String, Result<RemoteState, FetchError>> =
            HashMap::with_capacity(item_ids.len());
        for item in items {
            let id = field(item, "Id");
            if !requested.contains(id) {
                continue;
            }
            results.insert(id.to_owned(), parse_remote_state(item, server_now_ms));
        }
        Ok(results)
    }

    fn replay_stopped(&self, pending: &Pending, position_ticks: u64) -> ReportResult {
        if !valid_id(&pending.item)
            || !valid_id(&pending.source)
            || position_ticks > i64::MAX as u64
        {
            return ReportResult::Permanent;
        }
        let resp = self
            .api
            .request(Method::POST, "Sessions/Playing/Stopped")
            .timeout(REPORT_TIMEOUT)
            .json(&json!({
                "ItemId": pending.item,
                "MediaSourceId": pending.source,
                "PositionTicks": position_ticks as i64,
                "Failed": false,
            }))
            .send();
        classify_report(resp)
    }
}

fn parse_remote_state(item: &Value, server_now_ms: Option<i64>) -> Result<RemoteState, FetchError> {
    let Some(user_data) = item.get("UserData").and_then(Value::as_object) else {
        return Err(FetchError::Transient);
    };
    let position_ticks = match user_data.get("PlaybackPositionTicks") {
        None | Some(Value::Null) => 0,
        Some(v) => v.as_u64().ok_or(FetchError::Transient)?,
    };
    let played = match user_data.get("Played") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or(FetchError::Transient)?,
    };
    let play_count = match user_data.get("PlayCount") {
        None | Some(Value::Null) => 0,
        Some(v) => v.as_u64().ok_or(FetchError::Transient)?,
    };
    let (last_played_raw, last_played_ms) = match user_data.get("LastPlayedDate") {
        None | Some(Value::Null) => (false, None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                (false, None)
            } else {
                (true, parse_rfc3339_ms(trimmed))
            }
        }
        Some(_) => return Err(FetchError::Transient),
    };
    let runtime_ticks = item["RunTimeTicks"].as_u64().filter(|&t| t > 0);
    Ok(RemoteState {
        position_ticks,
        played,
        play_count,
        last_played_ms,
        last_played_raw,
        runtime_ticks,
        server_now_ms,
    })
}

fn decide(pending: &Pending, remote: &RemoteState, local_now_ms: i64) -> Decision {
    if pending.position_ticks == 0 || pending.position_ticks > MAX_POSITION_TICKS {
        return Decision::Drop;
    }
    let target_ticks = match remote.runtime_ticks {
        Some(rt) if rt > 0 => {
            if pending.position_ticks > rt.saturating_add(RUNTIME_MARGIN_TICKS) {
                return Decision::Drop;
            }
            pending.position_ticks.min(rt)
        }
        _ => pending.position_ticks,
    };
    if target_ticks == 0 {
        return Decision::Drop;
    }
    // Never move remote progress backwards or replay an already-reached position.
    if remote.position_ticks >= target_ticks {
        return Decision::Drop;
    }
    // Unparseable LastPlayedDate cannot be proven older than the local record.
    if remote.last_played_raw && remote.last_played_ms.is_none() {
        return Decision::Drop;
    }
    let remote_has_activity = remote.last_played_ms.is_some()
        || remote.position_ticks > 0
        || remote.played
        || remote.play_count > 0;
    let local_clock_suspect = pending.recorded_at_ms
        > local_now_ms.saturating_add(CLOCK_JUMP_TOLERANCE_MS)
        || pending.started_at_ms
            > pending
                .recorded_at_ms
                .saturating_add(CLOCK_JUMP_TOLERANCE_MS);
    if local_clock_suspect && remote_has_activity {
        return Decision::Drop;
    }

    let offset_ms = remote
        .server_now_ms
        .map_or(0, |srv| srv.saturating_sub(local_now_ms));
    let recorded_in_server_ms = pending.recorded_at_ms.saturating_add(offset_ms);
    let started_in_server_ms = pending.started_at_ms.saturating_add(offset_ms);

    // If this playback session previously synced a position on the server, any
    // divergence proves another client updated the item while we were offline.
    if let Some(synced_ticks) = pending.synced_ticks {
        if remote.position_ticks > 0 && remote.position_ticks != synced_ticks {
            return Decision::Drop;
        }
        if synced_ticks > 0 && remote.played && remote.position_ticks == 0 {
            return Decision::Drop;
        }
    }

    match remote.last_played_ms {
        Some(remote_ms) => {
            if remote_ms >= recorded_in_server_ms {
                return Decision::Drop;
            }
            if let Some(synced_server_ms) = pending.synced_server_ms {
                if remote_ms > synced_server_ms.saturating_add(SYNC_ACK_GRACE_MS) {
                    return Decision::Drop;
                }
            } else if let Some(synced_at_ms) = pending.synced_at_ms {
                let synced_in_server_ms = synced_at_ms.saturating_add(offset_ms);
                if remote_ms > synced_in_server_ms.saturating_add(SYNC_ACK_GRACE_MS) {
                    return Decision::Drop;
                }
            } else if remote_ms >= started_in_server_ms {
                return Decision::Drop;
            }
            Decision::Apply(target_ticks)
        }
        None => {
            if !remote_has_activity {
                return Decision::Apply(target_ticks);
            }
            if remote.played {
                return Decision::Drop;
            }
            if remote.position_ticks > 0 {
                return if pending.synced_ticks == Some(remote.position_ticks) {
                    Decision::Apply(target_ticks)
                } else {
                    Decision::Drop
                };
            }
            Decision::Drop
        }
    }
}

fn position_to_ticks(seconds: f64) -> Option<u64> {
    if !seconds.is_finite() || !seconds.is_sign_positive() {
        return None;
    }
    let max_seconds = MAX_POSITION_TICKS as f64 / TICKS;
    if seconds > max_seconds {
        return None;
    }
    let value = ticks(seconds);
    u64::try_from(value)
        .ok()
        .filter(|&t| t <= MAX_POSITION_TICKS)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut acc: u32 = 0;
    for &b in bytes {
        acc = acc.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(acc)
}

fn parse_rfc3339_ms(input: &str) -> Option<i64> {
    let b = input.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = i64::from(parse_digits(&b[0..4])?);
    let month = parse_digits(&b[5..7])?;
    let day = parse_digits(&b[8..10])?;
    let hour = parse_digits(&b[11..13])?;
    let minute = parse_digits(&b[14..16])?;
    let second = parse_digits(&b[17..19])?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut pos = 19;
    let mut millis: i64 = 0;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac = &b[frac_start..pos];
        if frac.is_empty() {
            return None;
        }
        let d0 = i64::from(frac[0] - b'0');
        let d1 = frac.get(1).map_or(0, |&c| i64::from(c - b'0'));
        let d2 = frac.get(2).map_or(0, |&c| i64::from(c - b'0'));
        millis = d0 * 100 + d1 * 10 + d2;
        // Round any non-zero sub-millisecond remainder upward so remote timestamps
        // are never underestimated against local timestamps.
        if frac.len() > 3 && frac[3..].iter().any(|&c| c != b'0') {
            millis += 1;
        }
    }
    let tz = &b[pos..];
    let tz_offset_secs: i64 = match tz {
        [b'Z'] | [b'z'] => 0,
        [sign @ (b'+' | b'-'), h0, h1, b':', m0, m1] => {
            let tz_h = parse_digits(&[*h0, *h1])?;
            let tz_m = parse_digits(&[*m0, *m1])?;
            if tz_h > 23 || tz_m > 59 {
                return None;
            }
            let total = i64::from(tz_h) * 3600 + i64::from(tz_m) * 60;
            if *sign == b'+' { total } else { -total }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(tz_offset_secs)?;
    secs.checked_mul(1_000)?.checked_add(millis)
}

fn parse_http_date_ms(input: &str) -> Option<i64> {
    // IMF-fixdate per RFC 9110: "Wed, 16 Dec 2026 14:56:23 GMT"
    let b = input.trim().as_bytes();
    if b.len() != 29
        || b[3] != b','
        || b[4] != b' '
        || b[7] != b' '
        || b[11] != b' '
        || b[16] != b' '
        || b[19] != b':'
        || b[22] != b':'
        || &b[25..29] != b" GMT"
    {
        return None;
    }
    let day = parse_digits(&b[5..7])?;
    let month = match &b[8..11] {
        b"Jan" => 1,
        b"Feb" => 2,
        b"Mar" => 3,
        b"Apr" => 4,
        b"May" => 5,
        b"Jun" => 6,
        b"Jul" => 7,
        b"Aug" => 8,
        b"Sep" => 9,
        b"Oct" => 10,
        b"Nov" => 11,
        b"Dec" => 12,
        _ => return None,
    };
    let year = i64::from(parse_digits(&b[12..16])?);
    let hour = parse_digits(&b[17..19])?;
    let minute = parse_digits(&b[20..22])?;
    let second = parse_digits(&b[23..25])?;
    if day == 0 || day > days_in_month(year, month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let secs = days_from_civil(year, month, day)
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?;
    secs.checked_mul(1_000)
}

// FIPS 180-4 SHA-256 for fixed-length, case-insensitive-FS-safe per-account file names.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for word in h {
        for byte in word.to_be_bytes() {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("finseerr-recovery-{}", Uuid::new_v4().simple()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn store(&self) -> Store {
            Store::at(self.0.clone())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct ScopedAccountDir {
        account: String,
        _temp: TempDir,
    }

    impl ScopedAccountDir {
        fn register(account: &str) -> (Self, Store) {
            let temp = TempDir::new();
            let store = temp.store();
            TEST_DIRS
                .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(account.to_owned(), temp.0.clone());
            (
                Self {
                    account: account.to_owned(),
                    _temp: temp,
                },
                store,
            )
        }
    }

    impl Drop for ScopedAccountDir {
        fn drop(&mut self) {
            if let Some(map) = TEST_DIRS.get() {
                map.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&self.account);
            }
        }
    }

    fn mock_http(
        replies: Vec<(u16, Option<&'static str>, Value)>,
    ) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for (code, date, reply) in replies {
                let (mut connection, _) = listener.accept().unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut connection);
                let mut length = 0;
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
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                requests.push((head, serde_json::from_slice(&body).unwrap_or_default()));
                let text = reply.to_string();
                let date_header = date.map(|d| format!("Date: {d}\r\n")).unwrap_or_default();
                write!(
                    connection,
                    "HTTP/1.1 {code} Mock\r\n{date_header}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
            requests
        });
        (address, worker)
    }

    fn auth_for(server_id: &str, user_id: &str, token: &str) -> Value {
        json!({"User":{"Id":user_id}, "ServerId":server_id, "AccessToken":token})
    }

    fn connect_account(
        server_id: &str,
        user_id: &str,
        token: &str,
        replies: Vec<(u16, Option<&'static str>, Value)>,
    ) -> (Server, thread::JoinHandle<Vec<(String, Value)>>) {
        let mut all = vec![
            (200, None, auth_for(server_id, user_id, token)),
            (200, None, json!({"ServerName": "Fixture"})),
        ];
        all.extend(replies);
        let (address, worker) = mock_http(all);
        let server = Server::login(&address, "viewer", "disposable-pass").unwrap();
        (server, worker)
    }

    fn disposable_movie(
        account: &str,
        item: &str,
        source: &str,
    ) -> (super::super::Movie, super::super::Source) {
        let movie = super::super::Movie::parse(
            &json!({
                "Id": item,
                "Name": "Secret Private Film Title",
                "MediaSources": [{"Id": source, "SupportsDirectPlay": true}]
            }),
            account,
        )
        .unwrap();
        let src = movie.sources[0].clone();
        (movie, src)
    }

    #[test]
    fn sha256_and_timestamp_parsers_match_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-16T14:56:23Z"),
            parse_http_date_ms("Wed, 16 Dec 2026 14:56:23 GMT")
        );
        assert_eq!(
            parse_rfc3339_ms("2026-12-16T16:56:23+02:00"),
            parse_rfc3339_ms("2026-12-16T14:56:23Z")
        );
        // Sub-millisecond fractional digits round up strictly to avoid underestimating remote time.
        let base = parse_rfc3339_ms("2026-12-16T14:56:23.395Z").unwrap();
        assert_eq!(
            parse_rfc3339_ms("2026-12-16T14:56:23.3950291Z"),
            Some(base + 1)
        );
        for bad in [
            "",
            "not-a-date",
            "2026-02-29T00:00:00Z",
            "2026-12-16T24:00:00Z",
            "2026-12-16 14:56:23Z",
            "2026-12-16T14:56:23",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "expected None for {bad}");
        }
        assert!(parse_rfc3339_ms("2024-02-29T23:59:59Z").is_some());
        assert_eq!(parse_http_date_ms("Wed, 16 Dec 2026 14:56:23 UTC"), None);
    }

    #[test]
    fn decide_strictly_protects_newer_remote_progress_across_all_edge_cases() {
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_sync = parse_rfc3339_ms("2026-12-16T10:05:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:10:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:20:00Z").unwrap();
        let pending = Pending {
            item: "film-1".into(),
            source: "src-1".into(),
            position_ticks: 6_000_000_000, // 600s
            started_at_ms: t0,
            recorded_at_ms: t_fail,
            synced_ticks: Some(3_000_000_000), // 300s
            synced_at_ms: Some(t_sync),
            synced_server_ms: Some(t_sync),
        };
        let untouched_after_sync = RemoteState {
            position_ticks: 3_000_000_000,
            played: false,
            play_count: 0,
            last_played_ms: Some(t_sync + 400),
            last_played_raw: true,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect),
        };
        assert_eq!(
            decide(&pending, &untouched_after_sync, t_reconnect),
            Decision::Apply(6_000_000_000)
        );

        // 1. Higher remote position -> strictly drop.
        let mut remote = untouched_after_sync.clone();
        remote.position_ticks = 9_000_000_000;
        assert_eq!(decide(&pending, &remote, t_reconnect), Decision::Drop);

        // 2. Equal remote position -> already reconciled, drop.
        let mut remote = untouched_after_sync.clone();
        remote.position_ticks = 6_000_000_000;
        assert_eq!(decide(&pending, &remote, t_reconnect), Decision::Drop);

        // 3. Remote restarted / scrubbed backwards on another device (newer timestamp, lower position).
        let mut remote = untouched_after_sync.clone();
        remote.position_ticks = 1_200_000_000;
        remote.last_played_ms = Some(t_fail + 60_000);
        assert_eq!(decide(&pending, &remote, t_reconnect), Decision::Drop);

        // 4. Remote finished on another device (Played=true, PositionTicks=0).
        let mut remote = untouched_after_sync.clone();
        remote.position_ticks = 0;
        remote.played = true;
        remote.play_count = 1;
        remote.last_played_ms = Some(t_fail + 60_000);
        assert_eq!(decide(&pending, &remote, t_reconnect), Decision::Drop);

        // 5. Another device touched the server DURING our offline window (after synced_server_ms,
        // even if its timestamp precedes recorded_at_ms!).
        let mut remote = untouched_after_sync.clone();
        remote.last_played_ms = Some(t_sync + 60_000);
        assert_eq!(decide(&pending, &remote, t_reconnect), Decision::Drop);

        // 6. Another device moved position from 300s to 400s without changing timestamp.
        let mut remote = untouched_after_sync.clone();
        remote.position_ticks = 4_000_000_000;
        assert_eq!(decide(&pending, &remote, t_reconnect), Decision::Drop);

        // 7. Clock skew: client clock is 10 minutes fast, remote played 5 minutes after local watch.
        // Server Date header exposes the -10m offset and protects remote.
        let mut skewed_pending = pending.clone();
        skewed_pending.synced_ticks = None;
        skewed_pending.synced_at_ms = None;
        skewed_pending.synced_server_ms = None;
        skewed_pending.started_at_ms = t0 + 600_000;
        skewed_pending.recorded_at_ms = t_fail + 600_000;
        let skewed_remote = RemoteState {
            position_ticks: 1_200_000_000,
            played: false,
            play_count: 0,
            last_played_ms: Some(t_fail + 300_000), // 10:15 server time, after local's true 10:10
            last_played_raw: true,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect), // 10:20 server time
        };
        assert_eq!(
            decide(&skewed_pending, &skewed_remote, t_reconnect + 600_000),
            Decision::Drop
        );

        // 8. Fully offline session: another device watched during [started_at_ms, recorded_at_ms].
        let offline_only = Pending {
            item: "film-1".into(),
            source: "src-1".into(),
            position_ticks: 6_000_000_000,
            started_at_ms: t0,
            recorded_at_ms: t_fail,
            synced_ticks: None,
            synced_at_ms: None,
            synced_server_ms: None,
        };
        let concurrent_remote = RemoteState {
            position_ticks: 1_200_000_000,
            played: false,
            play_count: 0,
            last_played_ms: Some(t0 + 60_000),
            last_played_raw: true,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect),
        };
        assert_eq!(
            decide(&offline_only, &concurrent_remote, t_reconnect),
            Decision::Drop
        );

        // 9. Rewatching an old completed movie offline (LastPlayedDate from prior day) applies cleanly.
        let old_completed = RemoteState {
            position_ticks: 0,
            played: true,
            play_count: 1,
            last_played_ms: Some(t0 - 86_400_000),
            last_played_raw: true,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect),
        };
        assert_eq!(
            decide(&offline_only, &old_completed, t_reconnect),
            Decision::Apply(6_000_000_000)
        );

        // 10. Played=true or non-zero ticks with missing/unparseable LastPlayedDate -> drop strictly.
        let missing_date_played = RemoteState {
            position_ticks: 0,
            played: true,
            play_count: 1,
            last_played_ms: None,
            last_played_raw: false,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect),
        };
        assert_eq!(
            decide(&offline_only, &missing_date_played, t_reconnect),
            Decision::Drop
        );
        let unparseable_date = RemoteState {
            position_ticks: 0,
            played: false,
            play_count: 0,
            last_played_ms: None,
            last_played_raw: true,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect),
        };
        assert_eq!(
            decide(&offline_only, &unparseable_date, t_reconnect),
            Decision::Drop
        );

        // 11. Local clock jumped backwards (NTP correction) -> protect existing remote activity.
        let jumped_remote = RemoteState {
            position_ticks: 1_000_000_000,
            played: false,
            play_count: 0,
            last_played_ms: Some(t0 - 86_400_000),
            last_played_raw: true,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: None,
        };
        assert_eq!(
            decide(&offline_only, &jumped_remote, t_fail - 60_000),
            Decision::Drop
        );

        // 12. EOF rounding clamps to RunTimeTicks; wildly shorter runtime drops.
        let mut eof_pending = offline_only.clone();
        eof_pending.position_ticks = 36_005_000_000; // 0.5s over 3600s runtime
        let unwatched = RemoteState {
            position_ticks: 0,
            played: false,
            play_count: 0,
            last_played_ms: None,
            last_played_raw: false,
            runtime_ticks: Some(36_000_000_000),
            server_now_ms: Some(t_reconnect),
        };
        assert_eq!(
            decide(&eof_pending, &unwatched, t_reconnect),
            Decision::Apply(36_000_000_000)
        );
        eof_pending.position_ticks = 40_000_000_000; // 400s over runtime
        assert_eq!(
            decide(&eof_pending, &unwatched, t_reconnect),
            Decision::Drop
        );
    }

    #[test]
    fn failed_reports_persist_minimal_record_without_secrets_or_titles_and_sync_on_reconnect() {
        let temp = TempDir::new();
        let store = temp.store();
        let t_start = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_prog = parse_rfc3339_ms("2026-12-16T10:01:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:05:00Z").unwrap();
        let t_stop = parse_rfc3339_ms("2026-12-16T10:06:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:10:00Z").unwrap();

        let (server, worker) = connect_account(
            "srv-alpha",
            "usr-alice",
            "secret-session-token-xyz",
            vec![
                (
                    200,
                    None,
                    json!({"PlaySessionId":"play-1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":true}]}),
                ),
                // start succeeds
                (204, Some("Wed, 16 Dec 2026 10:00:00 GMT"), json!({})),
                // first progress succeeds at 60s
                (204, Some("Wed, 16 Dec 2026 10:01:00 GMT"), json!({})),
                // second progress fails (503) at 300s
                (503, None, json!({})),
                // stop fails (503) at 360s
                (503, None, json!({})),
            ],
        );
        let (movie, src) = disposable_movie(&server.id, "film-1", "src-1");
        let stream = server.stream(&movie, &src).unwrap();
        {
            let mut reporter =
                Reporter::with_store(stream, Some(server.id.clone()), store.clone(), t_start);
            reporter.report_at("start", 0.0, false, true, t_start);
            reporter.report_at("progress", 60.0, false, true, t_prog);
            assert!(!store.has_pending(&server.id));
            reporter.report_at("progress", 300.0, false, true, t_fail);
            assert!(store.has_pending(&server.id));
            reporter.report_at("stop", 360.0, true, true, t_stop);
        }
        worker.join().unwrap();

        // Verify persisted JSON has zero credentials, tokens, URLs, usernames, or movie titles.
        let record_path = store.path(&server.id).unwrap();
        let disk_text = fs::read_to_string(&record_path).unwrap();
        assert!(disk_text.len() < 512);
        for forbidden in [
            "secret-session-token",
            "disposable-pass",
            "viewer",
            "Secret Private Film Title",
            "127.0.0.1",
            "http://",
            "play-1",
        ] {
            assert!(
                !disk_text.contains(forbidden),
                "record leaked forbidden text {forbidden}: {disk_text}"
            );
        }
        let saved = store.load(&server.id).unwrap();
        assert_eq!(saved.items.len(), 1);
        assert_eq!(saved.items[0].position_ticks, 3_600_000_000);
        assert_eq!(saved.items[0].synced_ticks, Some(600_000_000));

        // Reconnect: server still has 60s from 10:01 -> retry replays 360s and removes file.
        let (reconnected, worker) = connect_account(
            "srv-alpha",
            "usr-alice",
            "fresh-token-abc",
            vec![
                (
                    200,
                    Some("Wed, 16 Dec 2026 10:10:00 GMT"),
                    json!({
                        "Items": [{
                            "Id": "film-1",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {
                                "PlaybackPositionTicks": 600_000_000u64,
                                "Played": false,
                                "PlayCount": 0,
                                "LastPlayedDate": "2026-12-16T10:01:00.250Z"
                            }
                        }]
                    }),
                ),
                (204, Some("Wed, 16 Dec 2026 10:10:00 GMT"), json!({})),
            ],
        );
        let applied = reconnected.sync_pending_progress_in(&store, || t_reconnect);
        assert_eq!(applied, 1);
        assert!(!store.has_pending(&reconnected.id));
        assert!(!record_path.exists());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[2].0.starts_with(
            "GET /base/Items?UserId=usr-alice&Ids=film-1&Recursive=true&CollapseBoxSetItems=false&EnableUserData=true&EnableImages=false&EnableTotalRecordCount=false&Limit=1 "
        ));
        assert!(requests[2].0.contains("fresh-token-abc"));
        assert!(
            requests[3]
                .0
                .starts_with("POST /base/Sessions/Playing/Stopped ")
        );
        assert_eq!(requests[3].1["ItemId"], "film-1");
        assert_eq!(requests[3].1["MediaSourceId"], "src-1");
        assert_eq!(requests[3].1["PositionTicks"], 3_600_000_000u64);
        assert_eq!(requests[3].1["Failed"], false);
    }

    #[test]
    fn reconnect_protects_newer_remote_progress_and_isolates_accounts_and_servers() {
        let temp = TempDir::new();
        let store = temp.store();
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:10:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:30:00Z").unwrap();

        let alice = "srv-newer:usr-alice";
        let bob = "srv-newer:usr-bob";
        let alice_other_server = "srv-beta:usr-alice";
        for (acct, ticks_val) in [
            (alice, 6_000_000_000),
            (bob, 4_000_000_000),
            (alice_other_server, 5_000_000_000),
        ] {
            store.upsert(
                acct,
                Pending {
                    item: "film-1".into(),
                    source: "src-1".into(),
                    position_ticks: ticks_val,
                    started_at_ms: t0,
                    recorded_at_ms: t_fail,
                    synced_ticks: None,
                    synced_at_ms: None,
                    synced_server_ms: None,
                },
            );
        }

        // Alice reconnects on srv-newer; remote has newer progress from another device.
        // Only GET is issued; NO POST is sent; Alice's entry is reconciled (removed),
        // while Bob's and Alice@srv-beta's records remain untouched!
        let (reconnected, worker) = connect_account(
            "srv-newer",
            "usr-alice",
            "alice-token",
            vec![(
                200,
                Some("Wed, 16 Dec 2026 10:30:00 GMT"),
                json!({
                    "Items": [{
                        "Id": "film-1",
                        "RunTimeTicks": 36_000_000_000u64,
                        "UserData": {
                            "PlaybackPositionTicks": 1_200_000_000u64,
                            "Played": false,
                            "LastPlayedDate": "2026-12-16T10:20:00Z"
                        }
                    }]
                }),
            )],
        );
        let applied = reconnected.sync_pending_progress_in(&store, || t_reconnect);
        assert_eq!(applied, 0);
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 3); // login, public info, GET item only (no POST!)
        assert!(!store.has_pending(alice));
        assert!(store.has_pending(bob));
        assert!(store.has_pending(alice_other_server));
    }

    #[test]
    fn transient_retry_failure_retains_entry_and_subsequent_live_success_clears_it() {
        let temp = TempDir::new();
        let store = temp.store();
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:05:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:15:00Z").unwrap();

        let acct = "srv-retry:usr-alice";
        store.upsert(
            acct,
            Pending {
                item: "film-1".into(),
                source: "src-1".into(),
                position_ticks: 2_000_000_000,
                started_at_ms: t0,
                recorded_at_ms: t_fail,
                synced_ticks: None,
                synced_at_ms: None,
                synced_server_ms: None,
            },
        );
        store.upsert(
            acct,
            Pending {
                item: "film-2".into(),
                source: "src-2".into(),
                position_ticks: 3_000_000_000,
                started_at_ms: t0,
                recorded_at_ms: t_fail + 1_000,
                synced_ticks: None,
                synced_at_ms: None,
                synced_server_ms: None,
            },
        );

        // A separate lookup confirms deletion of the omitted film. Keep the other
        // record when its Stopped request fails temporarily.
        let (reconnected, worker) = connect_account(
            "srv-retry",
            "usr-alice",
            "tok-1",
            vec![
                (
                    200,
                    Some("Wed, 16 Dec 2026 10:15:00 GMT"),
                    json!({
                        "Items": [{
                            "Id": "film-2",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {}
                        }]
                    }),
                ),
                (404, None, json!({})),
                (503, None, json!({})),
            ],
        );
        let applied = reconnected.sync_pending_progress_in(&store, || t_reconnect);
        assert_eq!(applied, 0);
        worker.join().unwrap();

        let remaining = store.load(acct).unwrap();
        assert_eq!(remaining.items.len(), 1);
        assert_eq!(remaining.items[0].item, "film-2");

        // Later live playback of film-2 succeeds -> clears pending entry immediately.
        let (live, worker) = connect_account(
            "srv-retry",
            "usr-alice",
            "tok-2",
            vec![
                (
                    200,
                    None,
                    json!({"PlaySessionId":"play-2","MediaSources":[{"Id":"src-2","SupportsDirectPlay":true}]}),
                ),
                (204, Some("Wed, 16 Dec 2026 10:20:00 GMT"), json!({})),
            ],
        );
        let (movie, src) = disposable_movie(&live.id, "film-2", "src-2");
        let stream = live.stream(&movie, &src).unwrap();
        {
            let mut reporter =
                Reporter::with_store(stream, Some(live.id.clone()), store.clone(), t_reconnect);
            reporter.report_at("progress", 320.0, false, true, t_reconnect + 60_000);
        }
        worker.join().unwrap();
        assert!(!store.has_pending(acct));
    }

    #[test]
    fn active_playback_item_is_skipped_during_reconnect_sync() {
        let temp = TempDir::new();
        let store = temp.store();
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:05:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:10:00Z").unwrap();
        let acct = format!("srv-{}:usr-active", Uuid::new_v4().simple());
        let (srv_id, usr_id) = acct.split_once(':').unwrap();

        let (server, worker) = connect_account(
            srv_id,
            usr_id,
            "tok-active",
            vec![(
                200,
                None,
                json!({"PlaySessionId":"play-a","MediaSources":[{"Id":"src-1","SupportsDirectPlay":true}]}),
            )],
        );
        store.upsert(
            &server.id,
            Pending {
                item: "film-active".into(),
                source: "src-1".into(),
                position_ticks: 2_000_000_000,
                started_at_ms: t0,
                recorded_at_ms: t_fail,
                synced_ticks: None,
                synced_at_ms: None,
                synced_server_ms: None,
            },
        );
        let (movie, src) = disposable_movie(&server.id, "film-active", "src-1");
        let stream = server.stream(&movie, &src).unwrap();
        let reporter =
            Reporter::with_store(stream, Some(server.id.clone()), store.clone(), t_reconnect);

        // No HTTP calls are sent for film-active while its Reporter is alive.
        assert_eq!(server.sync_pending_progress_in(&store, || t_reconnect), 0);
        assert!(store.has_pending(&server.id));
        drop(reporter);
        worker.join().unwrap();
    }

    #[test]
    fn corrupt_and_oversized_records_are_rejected_without_panicking() {
        let temp = TempDir::new();
        let store = temp.store();
        let acct = "srv-alpha:usr-corrupt";
        let path = store.path(acct).unwrap();

        fs::write(&path, b"{not valid json").unwrap();
        assert!(store.load(acct).is_none());

        // Mismatched account inside file must be rejected.
        fs::write(
            &path,
            br#"{"version":1,"account":"srv-alpha:usr-other","items":[]}"#,
        )
        .unwrap();
        assert!(store.load(acct).is_none());

        // Unknown fields (e.g. accidental title/token) must be rejected.
        fs::write(
            &path,
            br#"{"version":1,"account":"srv-alpha:usr-corrupt","title":"Leaked","items":[]}"#,
        )
        .unwrap();
        assert!(store.load(acct).is_none());

        // Entry cap bounds file size to MAX_ENTRIES.
        fs::remove_file(&path).unwrap();
        for i in 0..(MAX_ENTRIES + 10) {
            store.upsert(
                acct,
                Pending {
                    item: format!("film-{i}"),
                    source: "src-1".into(),
                    position_ticks: 100_000_000,
                    started_at_ms: 1_000,
                    recorded_at_ms: 2_000 + i as i64,
                    synced_ticks: None,
                    synced_at_ms: None,
                    synced_server_ms: None,
                },
            );
        }
        let capped = store.load(acct).unwrap();
        assert_eq!(capped.items.len(), MAX_ENTRIES);
        assert!(!capped.items.iter().any(|p| p.item == "film-0"));
        assert!(
            capped
                .items
                .iter()
                .any(|p| p.item == format!("film-{}", MAX_ENTRIES + 9))
        );
    }

    #[gpui::test]
    fn connected_hook_reconciles_pending_progress_before_loading_library(
        cx: &mut gpui::TestAppContext,
    ) {
        let srv_id = format!("srv{}", Uuid::new_v4().simple());
        let usr_id = "usr-reconnect";
        let account = format!("{srv_id}:{usr_id}");
        let (_scoped, store) = ScopedAccountDir::register(&account);
        let t0 = now_ms() - 600_000;
        let t_fail = now_ms() - 300_000;
        store.upsert(
            &account,
            Pending {
                item: "film-9".into(),
                source: "src-9".into(),
                position_ticks: 4_500_000_000, // 450s
                started_at_ms: t0,
                recorded_at_ms: t_fail,
                synced_ticks: None,
                synced_at_ms: None,
                synced_server_ms: None,
            },
        );
        let (server, worker) = connect_account(
            &srv_id,
            usr_id,
            "tok-reconnect",
            vec![
                // 1. Recovery batched GET Items
                (
                    200,
                    None,
                    json!({
                        "Items": [{
                            "Id": "film-9",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {}
                        }]
                    }),
                ),
                // 2. Recovery POST stopped
                (204, None, json!({})),
                // 3. Library load GET Items (reflecting updated server position)
                (
                    200,
                    None,
                    json!({
                        "Items": [{
                            "Id": "film-9",
                            "Type": "Movie",
                            "Name": "Recovered Film",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {"PlaybackPositionTicks": 4_500_000_000u64},
                            "MediaSources": [{"Id": "src-9", "SupportsDirectPlay": true}]
                        }]
                    }),
                ),
                // 4. Library load GET UserItems/Resume
                (
                    200,
                    None,
                    json!({
                        "Items": [{
                            "Id": "film-9",
                            "Type": "Movie",
                            "Name": "Recovered Film",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {"PlaybackPositionTicks": 4_500_000_000u64},
                            "MediaSources": [{"Id": "src-9", "SupportsDirectPlay": true}]
                        }]
                    }),
                ),
            ],
        );

        let (second, other) = connect_account(
            &format!("{srv_id}b"),
            usr_id,
            "tok-other",
            vec![
                (200, None, json!({"Items":[]})),
                (200, None, json!({"Items":[]})),
            ],
        );
        let (view, vcx) = crate::tests::setup(cx);
        vcx.update(|w, app| {
            view.update(app, |session, cx| {
                session.connected_batch(vec![server, second], w, cx);
                assert_eq!(session.library.servers().len(), 2);
            });
        });
        vcx.run_until_parked();
        let other_requests = other.join().unwrap();
        assert_eq!(other_requests.len(), 4);
        assert!(other_requests[2].0.starts_with("GET /base/Items?"));
        assert!(
            other_requests[3]
                .0
                .starts_with("GET /base/UserItems/Resume?")
        );

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 6);
        assert!(requests[2].0.starts_with(&format!(
            "GET /base/Items?UserId={usr_id}&Ids=film-9&Recursive=true&CollapseBoxSetItems=false&EnableUserData=true&EnableImages=false&EnableTotalRecordCount=false&Limit=1 "
        )));
        assert!(
            requests[3]
                .0
                .starts_with("POST /base/Sessions/Playing/Stopped ")
        );
        assert_eq!(requests[3].1["PositionTicks"], 4_500_000_000u64);
        assert!(requests[4].0.starts_with("GET /base/Items?"));
        assert!(requests[5].0.starts_with("GET /base/UserItems/Resume?"));
        assert!(!store.has_pending(&account));
        let resumed = view.read_with(vcx, |session, _| {
            session.library.source(0, 0).unwrap().1.resume
        });
        assert_eq!(resumed, 450.0);
    }

    #[test]
    fn concurrent_reconnect_sync_for_same_account_is_deduplicated() {
        let temp = TempDir::new();
        let store = temp.store();
        let srv_id = format!("srv{}", Uuid::new_v4().simple());
        let usr_id = "usr-dedup";
        let account = format!("{srv_id}:{usr_id}");
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        store.upsert(
            &account,
            Pending {
                item: "film-1".into(),
                source: "src-1".into(),
                position_ticks: 2_000_000_000,
                started_at_ms: t0,
                recorded_at_ms: t0 + 60_000,
                synced_ticks: None,
                synced_at_ms: None,
                synced_server_ms: None,
            },
        );
        let (server, worker) = connect_account(&srv_id, usr_id, "tok-dedup", vec![]);
        let _active_sync = SyncGuard::try_acquire(&account).unwrap();
        assert_eq!(server.sync_pending_progress_in(&store, || t0 + 120_000), 0);
        assert!(store.has_pending(&account));
        worker.join().unwrap();
    }

    #[gpui::test]
    fn connected_hook_preserves_newer_remote_progress_and_clears_stale_pending(
        cx: &mut gpui::TestAppContext,
    ) {
        let srv_id = format!("srv{}", Uuid::new_v4().simple());
        let usr_id = "usr-newer-hook";
        let account = format!("{srv_id}:{usr_id}");
        let (_scoped, store) = ScopedAccountDir::register(&account);
        let t0 = now_ms() - 600_000;
        let t_fail = now_ms() - 300_000;
        store.upsert(
            &account,
            Pending {
                item: "film-9".into(),
                source: "src-9".into(),
                position_ticks: 3_000_000_000, // 300s stale local progress
                started_at_ms: t0,
                recorded_at_ms: t_fail,
                synced_ticks: None,
                synced_at_ms: None,
                synced_server_ms: None,
            },
        );
        let (server, worker) = connect_account(
            &srv_id,
            usr_id,
            "tok-newer",
            vec![
                // 1. Recovery batched GET Items -> server already at 900s (newer than local 300s)
                (
                    200,
                    None,
                    json!({
                        "Items": [{
                            "Id": "film-9",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {"PlaybackPositionTicks": 9_000_000_000u64}
                        }]
                    }),
                ),
                // No POST Sessions/Playing/Stopped! Straight to Library GET Items & Resume.
                (
                    200,
                    None,
                    json!({
                        "Items": [{
                            "Id": "film-9",
                            "Type": "Movie",
                            "Name": "Newer Remote Film",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {"PlaybackPositionTicks": 9_000_000_000u64},
                            "MediaSources": [{"Id": "src-9", "SupportsDirectPlay": true}]
                        }]
                    }),
                ),
                (
                    200,
                    None,
                    json!({
                        "Items": [{
                            "Id": "film-9",
                            "Type": "Movie",
                            "Name": "Newer Remote Film",
                            "RunTimeTicks": 36_000_000_000u64,
                            "UserData": {"PlaybackPositionTicks": 9_000_000_000u64},
                            "MediaSources": [{"Id": "src-9", "SupportsDirectPlay": true}]
                        }]
                    }),
                ),
            ],
        );

        let (view, vcx) = crate::tests::setup(cx);
        vcx.update(|w, app| {
            view.update(app, |session, cx| {
                session.connected(server, w, cx);
            });
        });
        vcx.run_until_parked();

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[2].0.starts_with(&format!(
            "GET /base/Items?UserId={usr_id}&Ids=film-9&Recursive=true&CollapseBoxSetItems=false&EnableUserData=true&EnableImages=false&EnableTotalRecordCount=false&Limit=1 "
        )));
        assert!(requests[3].0.starts_with("GET /base/Items?"));
        assert!(requests[4].0.starts_with("GET /base/UserItems/Resume?"));
        assert!(!store.has_pending(&account));
        let resumed = view.read_with(vcx, |session, _| {
            session.library.source(0, 0).unwrap().1.resume
        });
        assert_eq!(resumed, 900.0);
    }

    #[test]
    fn batch_recovery_fetches_once_replays_concurrently_and_flushes_disk_once() {
        let temp = TempDir::new();
        let store = temp.store();
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:05:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:15:00Z").unwrap();
        let srv_id = format!("srv{}", Uuid::new_v4().simple());
        let usr_id = "usr-batch";
        let acct = format!("{srv_id}:{usr_id}");

        // 5 items: 3 apply, 1 dropped (remote ahead), 1 gone (deleted on server), plus 1 malformed kept.
        for (item, src, pos) in [
            ("film-1", "src-1", 2_000_000_000),
            ("film-2", "src-2", 3_000_000_000),
            ("film-3", "src-3", 4_000_000_000),
            ("film-stale", "src-4", 1_000_000_000),
            ("film-gone", "src-5", 1_500_000_000),
            ("film-bad", "src-6", 2_500_000_000),
        ] {
            store.upsert(
                &acct,
                Pending {
                    item: item.into(),
                    source: src.into(),
                    position_ticks: pos,
                    started_at_ms: t0,
                    recorded_at_ms: t_fail,
                    synced_ticks: None,
                    synced_at_ms: None,
                    synced_server_ms: None,
                },
            );
        }

        let (server, worker) = connect_account(
            &srv_id,
            usr_id,
            "tok-batch",
            vec![
                // Single batched GET for all 6 items!
                (
                    200,
                    Some("Wed, 16 Dec 2026 10:15:00 GMT"),
                    json!({
                        "Items": [
                            {"Id": "film-1", "RunTimeTicks": 36_000_000_000u64, "UserData": {}},
                            {"Id": "film-2", "RunTimeTicks": 36_000_000_000u64, "UserData": {}},
                            {"Id": "film-3", "RunTimeTicks": 36_000_000_000u64, "UserData": {}},
                            {"Id": "film-stale", "RunTimeTicks": 36_000_000_000u64, "UserData": {"PlaybackPositionTicks": 9_000_000_000u64}},
                            {"Id": "film-bad", "RunTimeTicks": 36_000_000_000u64}
                        ]
                    }),
                ),
                (404, None, json!({})), // confirm film-gone
                // 3 POST Stopped replies for film-1, film-2, film-3.
                (204, Some("Wed, 16 Dec 2026 10:15:00 GMT"), json!({})),
                (204, Some("Wed, 16 Dec 2026 10:15:00 GMT"), json!({})),
                (204, Some("Wed, 16 Dec 2026 10:15:00 GMT"), json!({})),
            ],
        );

        let flushes_before = store.flush_count();
        let applied = server.sync_pending_progress_in(&store, || t_reconnect);
        let flushes_after = store.flush_count();

        assert_eq!(applied, 3);
        // Single disk flush for all 5 reconciled items (not 5 separate fsyncs!).
        assert_eq!(
            flushes_after - flushes_before,
            1,
            "expected exactly 1 batched disk flush"
        );

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 7);
        assert!(requests[3].0.starts_with("GET /base/Items/film-gone?"));
        assert!(requests[2].0.starts_with(&format!(
            "GET /base/Items?UserId={usr_id}&Ids=film-1%2Cfilm-2%2Cfilm-3%2Cfilm-stale%2Cfilm-gone%2Cfilm-bad&Recursive=true&CollapseBoxSetItems=false&EnableUserData=true&EnableImages=false&EnableTotalRecordCount=false&Limit=6 "
        )));
        let posted_ids: HashSet<String> = requests[4..7]
            .iter()
            .map(|(head, body)| {
                assert!(head.starts_with("POST /base/Sessions/Playing/Stopped "));
                body["ItemId"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            posted_ids,
            ["film-1", "film-2", "film-3"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );

        // Only film-bad (missing UserData -> transient) remains persisted; all 5 others removed.
        let remaining = store.load(&acct).unwrap();
        assert_eq!(remaining.items.len(), 1);
        assert_eq!(remaining.items[0].item, "film-bad");
    }

    #[test]
    fn remove_batch_if_unchanged_preserves_newer_offline_updates() {
        let temp = TempDir::new();
        let store = temp.store();
        let acct = "srv-race:usr-alice";
        let old = Pending {
            item: "film-1".into(),
            source: "src-1".into(),
            position_ticks: 2_000_000_000,
            started_at_ms: 1_000,
            recorded_at_ms: 5_000,
            synced_ticks: None,
            synced_at_ms: None,
            synced_server_ms: None,
        };
        let untouched = Pending {
            item: "film-2".into(),
            source: "src-2".into(),
            position_ticks: 3_000_000_000,
            started_at_ms: 1_000,
            recorded_at_ms: 5_000,
            synced_ticks: None,
            synced_at_ms: None,
            synced_server_ms: None,
        };
        store.upsert(acct, old.clone());
        store.upsert(acct, untouched.clone());
        // Simulate a newer offline failure overwriting film-1 while network sync ran.
        let newer = Pending {
            position_ticks: 6_000_000_000,
            recorded_at_ms: 9_000,
            ..old.clone()
        };
        store.upsert(acct, newer.clone());

        // A new session can save the same position after a clock adjustment.
        let replaced = Pending {
            source: "alternate-copy".into(),
            recorded_at_ms: 4_000,
            ..untouched.clone()
        };
        store.upsert(acct, replaced.clone());
        store.remove_batch_if_unchanged(acct, &[old, untouched]);
        let remaining = store.load(acct).unwrap();
        assert_eq!(remaining.items, vec![newer, replaced]);
    }

    #[test]
    fn an_incomplete_list_and_unavailable_detail_do_not_erase_progress() {
        let temp = TempDir::new();
        let store = temp.store();
        let (server, worker) = connect_account(
            "srv-partial",
            "usr-alice",
            "tok-partial",
            vec![(200, None, json!({"Items": []})), (503, None, json!({}))],
        );
        let pending = Pending {
            item: "film-omitted".into(),
            source: "src-1".into(),
            position_ticks: 1_000_000_000,
            started_at_ms: 1_000,
            recorded_at_ms: 5_000,
            synced_ticks: None,
            synced_at_ms: None,
            synced_server_ms: None,
        };
        store.upsert(&server.id, pending.clone());
        assert_eq!(server.sync_pending_progress_in(&store, || 10_000), 0);
        assert_eq!(store.load(&server.id).unwrap().items, vec![pending]);
        let requests = worker.join().unwrap();
        assert!(
            requests[3]
                .0
                .contains("/Items/film-omitted?UserId=usr-alice")
        );
    }

    #[test]
    fn multi_item_batch_400_falls_back_to_isolate_bad_id_and_recover_valid_items() {
        let temp = TempDir::new();
        let store = temp.store();
        let t0 = parse_rfc3339_ms("2026-12-16T10:00:00Z").unwrap();
        let t_fail = parse_rfc3339_ms("2026-12-16T10:05:00Z").unwrap();
        let t_reconnect = parse_rfc3339_ms("2026-12-16T10:15:00Z").unwrap();
        let srv_id = format!("srv{}", Uuid::new_v4().simple());
        let usr_id = "usr-fallback";
        let acct = format!("{srv_id}:{usr_id}");

        for (item, src, pos) in [
            ("poison-id", "src-bad", 1_000_000_000),
            ("film-ok", "src-ok", 2_000_000_000),
            ("film-later", "src-later", 3_000_000_000),
            ("film-unprobed", "src-unprobed", 4_000_000_000),
        ] {
            store.upsert(
                &acct,
                Pending {
                    item: item.into(),
                    source: src.into(),
                    position_ticks: pos,
                    started_at_ms: t0,
                    recorded_at_ms: t_fail,
                    synced_ticks: None,
                    synced_at_ms: None,
                    synced_server_ms: None,
                },
            );
        }

        let (server, worker) = connect_account(
            &srv_id,
            usr_id,
            "tok-fallback",
            vec![
                // Batch GET fails with 400 due to poison-id.
                (400, None, json!({})),
                // Fallback single probe 1: poison-id -> 400 (ItemGone -> removed).
                (400, None, json!({})),
                // Fallback single probe 2: film-ok -> 200 (recovered via POST).
                (
                    200,
                    Some("Wed, 16 Dec 2026 10:15:00 GMT"),
                    json!({
                        "Id": "film-ok",
                        "RunTimeTicks": 36_000_000_000u64,
                        "UserData": {}
                    }),
                ),
                // Fallback single probe 3: film-later -> 503 (transient -> stop probing;
                // both film-later and unprobed film-unprobed must stay persisted!).
                (503, None, json!({})),
                // POST Stopped for film-ok -> 204.
                (204, Some("Wed, 16 Dec 2026 10:15:00 GMT"), json!({})),
            ],
        );

        let flushes_before = store.flush_count();
        let applied = server.sync_pending_progress_in(&store, || t_reconnect);
        assert_eq!(applied, 1);
        assert_eq!(store.flush_count() - flushes_before, 1);

        let requests = worker.join().unwrap();
        // 2 auth + 1 batch GET + 3 fallback GETs + 1 POST = 7 requests.
        assert_eq!(requests.len(), 7);
        assert!(
            requests[2]
                .0
                .contains("Ids=poison-id%2Cfilm-ok%2Cfilm-later%2Cfilm-unprobed")
        );
        assert!(requests[3].0.contains("/Items/poison-id?UserId="));
        assert!(requests[4].0.contains("/Items/film-ok?UserId="));
        assert!(requests[5].0.contains("/Items/film-later?UserId="));
        assert!(
            requests[6]
                .0
                .starts_with("POST /base/Sessions/Playing/Stopped ")
        );
        assert_eq!(requests[6].1["ItemId"], "film-ok");

        let remaining = store.load(&acct).unwrap();
        let remaining_ids: Vec<&str> = remaining.items.iter().map(|p| p.item.as_str()).collect();
        assert_eq!(remaining_ids, vec!["film-later", "film-unprobed"]);
    }
}
