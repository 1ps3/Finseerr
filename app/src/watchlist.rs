//! Local "Up Next for Movie Night" Watchlist persisted alongside FinSeerr app data.
//! Works across Library filtering, Details pages, and Discovery's Movie Showdown bracket.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

const MAX_WATCHLIST_BYTES: u64 = 2 * 1024 * 1024;
static NEXT_WATCHLIST_INSTANCE: AtomicU64 = AtomicU64::new(1);

fn next_watchlist_instance() -> u64 {
    NEXT_WATCHLIST_INSTANCE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WatchlistEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tmdb: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) tv: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) movie_key: String,
    /// Exact Jellyfin items behind this entry, as `(server_id, item_id)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) jellyfin_ids: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) poster: Option<String>,
}

impl WatchlistEntry {
    pub(crate) fn from_movie(movie: &Movie) -> Self {
        let tv = movie.is_series();
        let tmdb = movie.tmdb();
        let id = match tmdb {
            Some(id) => Watchlist::key_for_tmdb(id, tv),
            None => format!("{}:key:{}", if tv { "tv" } else { "m" }, movie.key),
        };
        let jellyfin_ids = if movie.account().is_empty() || movie.id.is_empty() {
            Vec::new()
        } else {
            vec![(movie.account().to_owned(), movie.id.clone())]
        };
        Self {
            id,
            title: movie.title.clone(),
            tmdb,
            tv,
            movie_key: movie.key.clone(),
            jellyfin_ids,
            year: movie.year.parse::<i32>().ok(),
            poster: None,
        }
    }

    pub(crate) fn from_tmdb(tmdb: u64, tv: bool, title: String) -> Self {
        Self {
            id: Watchlist::key_for_tmdb(tmdb, tv),
            title,
            tmdb: Some(tmdb),
            tv,
            movie_key: String::new(),
            jellyfin_ids: Vec::new(),
            year: None,
            poster: None,
        }
    }

    pub(crate) fn from_trailer(title: String, tmdb: Option<u64>) -> Self {
        fn normalize_title_key(title: &str) -> String {
            title
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
                .join(" ")
        }

        let tmdb = tmdb.filter(|&id| id > 0);
        let trimmed = title.trim();
        let title = if trimmed.len() == title.len() {
            title
        } else {
            trimmed.to_owned()
        };
        let id = match tmdb {
            Some(id) => Watchlist::key_for_tmdb(id, false),
            None => format!("m:title:{}", normalize_title_key(&title)),
        };
        Self {
            id,
            title,
            tmdb,
            tv: false,
            movie_key: String::new(),
            jellyfin_ids: Vec::new(),
            year: None,
            poster: None,
        }
    }

    pub(crate) fn with_meta(mut self, year: Option<i32>, poster: Option<String>) -> Self {
        if self.year.is_none() {
            self.year = year;
        }
        if self.poster.is_none() {
            self.poster = poster.filter(|p| !p.trim().is_empty());
        }
        self
    }

    #[cfg(test)]
    pub(crate) fn matches_movie(&self, movie: &Movie) -> bool {
        let tv = movie.is_series();
        if self.tv != tv {
            return false;
        }
        let tmdb = movie.tmdb();
        if let (Some(a), Some(b)) = (self.tmdb, tmdb)
            && a == b
        {
            return true;
        }
        let prefix = if tv { "tv:" } else { "m:" };
        if let Some(rest) = self.id.strip_prefix(prefix) {
            match tmdb {
                Some(id) => {
                    if rest
                        .strip_prefix("tmdb:")
                        .and_then(|s| s.parse::<u64>().ok())
                        == Some(id)
                    {
                        return true;
                    }
                }
                None => {
                    if rest.strip_prefix("key:") == Some(movie.key.as_str()) {
                        return true;
                    }
                }
            }
        }
        if !self.movie_key.is_empty() && self.movie_key == movie.key {
            return true;
        }
        let account = movie.account();
        !account.is_empty()
            && !movie.id.is_empty()
            && self
                .jellyfin_ids
                .iter()
                .any(|(server, item)| server == account && item == &movie.id)
    }

    fn matches_entry(&self, other: &Self) -> bool {
        if self.tv != other.tv {
            return false;
        }
        if self.id == other.id {
            return true;
        }
        if let (Some(a), Some(b)) = (self.tmdb, other.tmdb)
            && a == b
        {
            return true;
        }
        if !self.movie_key.is_empty() && self.movie_key == other.movie_key {
            return true;
        }
        self.jellyfin_ids
            .iter()
            .any(|id| other.jellyfin_ids.contains(id))
    }

    /// Fills gaps from another record of the same title. Returns `true` if anything changed.
    fn absorb(&mut self, other: &Self) -> bool {
        let mut changed = false;
        if self.movie_key.is_empty() && !other.movie_key.is_empty() {
            self.movie_key = other.movie_key.clone();
            changed = true;
        }
        if self.tmdb.is_none() && other.tmdb.is_some() {
            self.tmdb = other.tmdb;
            if !self.id.starts_with("m:tmdb:") && !self.id.starts_with("tv:tmdb:") {
                self.id = other.id.clone();
            }
            changed = true;
        }
        if self.title.trim().is_empty() && !other.title.is_empty() {
            self.title = other.title.clone();
            changed = true;
        }
        for id in &other.jellyfin_ids {
            if !self.jellyfin_ids.contains(id) {
                self.jellyfin_ids.push(id.clone());
                changed = true;
            }
        }
        if self.year.is_none() && other.year.is_some() {
            self.year = other.year;
            changed = true;
        }
        if self.poster.is_none() && other.poster.is_some() {
            self.poster = other.poster.clone();
            changed = true;
        }
        changed
    }

    /// Every key that identifies this title, used to remember removals.
    fn identity_keys(&self) -> Vec<String> {
        let mut keys = vec![self.id.clone()];
        if !self.movie_key.is_empty() {
            keys.push(self.movie_key.clone());
        }
        if let Some(tmdb) = self.tmdb {
            keys.push(Watchlist::key_for_tmdb(tmdb, self.tv));
            keys.push(format!(
                "{}:tmdb:{tmdb}",
                if self.tv { "series" } else { "movie" }
            ));
        }
        keys.extend(
            self.jellyfin_ids
                .iter()
                .map(|(server, item)| format!("item:{server}:{item}")),
        );
        keys
    }

    /// Item IDs known to belong to this title on one server. Entries saved before
    /// `jellyfin_ids` existed may only carry the ID inside their `item:` key.
    pub(crate) fn items_on(&self, server_id: &str) -> Vec<&str> {
        let mut items: Vec<&str> = self
            .jellyfin_ids
            .iter()
            .filter(|(server, _)| server == server_id)
            .map(|(_, item)| item.as_str())
            .collect();
        if let Some(item) = self
            .movie_key
            .strip_prefix("item:")
            .and_then(|rest| rest.strip_prefix(server_id))
            .and_then(|rest| rest.strip_prefix(':'))
            && !items.contains(&item)
        {
            items.push(item);
        }
        items
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Store {
    entries: Vec<WatchlistEntry>,
}

#[derive(Default)]
struct PendingWrite {
    revision: u64,
    bytes: Arc<[u8]>,
    queued: bool,
}

enum WriteRequest {
    Write,
    Flush(u64, mpsc::Sender<io::Result<()>>),
    Stop,
}

struct WriterThread {
    requests: mpsc::Sender<WriteRequest>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// Coalescing background writer matching `kit::PreferenceStore`: UI-thread saves
/// encode and validate in memory, then hand off atomic disk writes (`sync_all` +
/// rename) to one dedicated worker thread. Dropping the last owner drains any
/// queued snapshot cleanly.
struct WatchlistWriter {
    path: PathBuf,
    pending: Arc<Mutex<PendingWrite>>,
    thread: Mutex<Option<WriterThread>>,
}

impl WatchlistWriter {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            pending: Arc::new(Mutex::new(PendingWrite::default())),
            thread: Mutex::new(None),
        }
    }

    fn enqueue(&self, bytes: Vec<u8>) -> Result<(), String> {
        // Lock ordering: always acquire `thread` before `pending` so `flush()`
        // can never observe a bumped revision before a worker exists and is signaled.
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let next_rev = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .revision
            .checked_add(1)
            .ok_or_else(|| "Could not save your watchlist to disk.".to_owned())?;

        if slot.is_none() {
            let (requests, rx) = mpsc::channel::<WriteRequest>();
            let path = self.path.clone();
            let pending = self.pending.clone();
            let handle = std::thread::Builder::new()
                .name("watchlist-writer".into())
                .spawn(move || watchlist_write_loop(path, pending, rx))
                .map_err(|_| "Could not save your watchlist to disk.".to_owned())?;
            *slot = Some(WriterThread {
                requests,
                handle: Some(handle),
            });
        }

        let need_signal = {
            let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            state.revision = next_rev;
            state.bytes = bytes.into();
            let was_queued = state.queued;
            state.queued = true;
            !was_queued
        };

        if need_signal {
            let sent = slot
                .as_ref()
                .is_some_and(|w| w.requests.send(WriteRequest::Write).is_ok());
            if !sent {
                if let Some(mut dead) = slot.take()
                    && let Some(handle) = dead.handle.take()
                {
                    let _ = handle.join();
                }
                let (requests, rx) = mpsc::channel::<WriteRequest>();
                let path = self.path.clone();
                let pending = self.pending.clone();
                let handle = match std::thread::Builder::new()
                    .name("watchlist-writer".into())
                    .spawn(move || watchlist_write_loop(path, pending, rx))
                {
                    Ok(handle) => handle,
                    Err(_) => {
                        self.pending
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .queued = false;
                        return Err("Could not save your watchlist to disk.".to_owned());
                    }
                };
                if requests.send(WriteRequest::Write).is_err() {
                    self.pending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .queued = false;
                    let _ = handle.join();
                    return Err("Could not save your watchlist to disk.".to_owned());
                }
                *slot = Some(WriterThread {
                    requests,
                    handle: Some(handle),
                });
            }
        }
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        let rx = {
            let slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
            let target = self
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .revision;
            if target == 0 {
                return Ok(());
            }
            let Some(worker) = slot.as_ref() else {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "watchlist writer stopped",
                ));
            };
            let (reply, rx) = mpsc::channel();
            worker
                .requests
                .send(WriteRequest::Flush(target, reply))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "watchlist writer stopped")
                })?;
            rx
        };
        rx.recv()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "watchlist writer stopped"))?
    }
}

impl Drop for WatchlistWriter {
    fn drop(&mut self) {
        if let Some(mut worker) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = worker.requests.send(WriteRequest::Stop);
            if let Some(handle) = worker.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

fn watchlist_write_loop(
    path: PathBuf,
    pending: Arc<Mutex<PendingWrite>>,
    requests: mpsc::Receiver<WriteRequest>,
) {
    let mut committed_rev = 0u64;
    let mut last_outcome: io::Result<()> = Ok(());
    for request in requests {
        let reply = match request {
            WriteRequest::Stop => {
                let (rev, bytes) = {
                    let mut state = pending.lock().unwrap_or_else(PoisonError::into_inner);
                    state.queued = false;
                    (state.revision, state.bytes.clone())
                };
                if rev > committed_rev {
                    let _ = write_atomic(&path, &bytes);
                }
                break;
            }
            WriteRequest::Write => None,
            WriteRequest::Flush(target, reply) if committed_rev >= target => {
                let _ = reply.send(Ok(()));
                continue;
            }
            WriteRequest::Flush(_, reply) => Some(reply),
        };
        let (rev, bytes) = {
            let mut state = pending.lock().unwrap_or_else(PoisonError::into_inner);
            if reply.is_none() {
                state.queued = false;
            }
            (state.revision, state.bytes.clone())
        };
        if rev > committed_rev {
            last_outcome = write_atomic(&path, &bytes);
            if last_outcome.is_ok() {
                committed_rev = rev;
            }
        }
        if let Some(reply) = reply {
            let _ = reply.send(std::mem::replace(&mut last_outcome, Ok(())));
        }
    }
}

#[derive(Clone)]
pub(crate) struct Watchlist {
    writer: Option<Arc<WatchlistWriter>>,
    entries: Vec<WatchlistEntry>,
    corrupt_on_disk: bool,
    instance_id: u64,
    /// Counts successful toggles, so a favorites fetch can tell it is out of date.
    generation: u64,
    /// Counts every mutation of `entries` (toggles and favorites merges) for O(1) UI staleness checks.
    revision: u64,
    /// Identity keys of titles removed since launch. Jellyfin may still list them
    /// as favorites until its own removal succeeds.
    session_removed: HashSet<String>,
}

impl Default for Watchlist {
    fn default() -> Self {
        Self {
            writer: None,
            entries: Vec::new(),
            corrupt_on_disk: false,
            instance_id: next_watchlist_instance(),
            generation: 0,
            revision: 0,
            session_removed: HashSet::new(),
        }
    }
}

/// Only the saved titles matter to observers, not session bookkeeping.
impl PartialEq for Watchlist {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Eq for Watchlist {}

fn profile_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    #[cfg(windows)]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    #[cfg(not(windows))]
    let root = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
    Some(root.join(ID.product))
}

impl Watchlist {
    pub(crate) fn new() -> Self {
        Self::open(profile_dir())
    }

    pub(crate) fn open(dir: Option<PathBuf>) -> Self {
        let Some(dir) = dir else {
            return Self::default();
        };
        let path = dir.join("watchlist-v1.json");
        match read_store(&path) {
            Ok(Some(store)) => Self {
                writer: Some(Arc::new(WatchlistWriter::new(path))),
                entries: store.entries,
                ..Self::default()
            },
            Ok(None) => Self {
                writer: Some(Arc::new(WatchlistWriter::new(path))),
                ..Self::default()
            },
            // Preserve unreadable/corrupt watchlists on disk instead of overwriting them on toggle.
            Err(_) => Self {
                corrupt_on_disk: true,
                ..Self::default()
            },
        }
    }

    pub(crate) fn key_for_tmdb(tmdb: u64, tv: bool) -> String {
        format!("{}:tmdb:{tmdb}", if tv { "tv" } else { "m" })
    }

    pub(crate) fn contains_movie(&self, movie: &Movie) -> bool {
        if movie.is_episode() {
            return false;
        }
        let tv = movie.is_series();
        let tmdb = movie.tmdb();
        self.entries.iter().any(|entry| {
            if entry.tv != tv {
                return false;
            }
            if let (Some(a), Some(b)) = (entry.tmdb, tmdb)
                && a == b
            {
                return true;
            }
            if !entry.movie_key.is_empty() && entry.movie_key == movie.key {
                return true;
            }
            entry
                .jellyfin_ids
                .iter()
                .any(|(server, item)| server == movie.account() && *item == movie.id)
        })
    }

    pub(crate) fn contains_tmdb(&self, tmdb: u64, tv: bool) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.tv == tv && entry.tmdb == Some(tmdb))
    }

    pub(crate) fn contains_entry(&self, target: &WatchlistEntry) -> bool {
        self.entries.iter().any(|entry| entry.matches_entry(target))
    }

    #[allow(dead_code)]
    pub(crate) fn entries(&self) -> &[WatchlistEntry] {
        &self.entries
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn version(&self) -> (u64, u64) {
        (self.instance_id, self.revision)
    }

    pub(crate) fn flush(&self) -> io::Result<()> {
        match self.writer.as_deref() {
            Some(writer) => writer.flush(),
            None => Ok(()),
        }
    }

    /// Merges Jellyfin favorite movies/series into this watchlist without removing
    /// local-only entries (such as trailers or unowned Seerr titles) or restoring
    /// titles removed this session.
    /// Returns `true` if the watchlist changed and was queued for persistence.
    pub(crate) fn merge_jellyfin_favorites(&mut self, movies: &[Movie]) -> bool {
        if self.corrupt_on_disk || movies.is_empty() {
            return false;
        }
        // Build O(W) lookup indices once so merging F favorites runs in O(F + W)
        // instead of O(F * W) linear scans.
        let cap = self.entries.len();
        let mut by_id: [HashMap<String, usize>; 2] = [HashMap::with_capacity(cap), HashMap::new()];
        let mut by_tmdb: [HashMap<u64, usize>; 2] = [HashMap::with_capacity(cap), HashMap::new()];
        let mut by_movie_key: [HashMap<String, usize>; 2] =
            [HashMap::with_capacity(cap), HashMap::new()];
        let mut by_jf_item: [HashMap<String, Vec<(String, usize)>>; 2] =
            [HashMap::with_capacity(cap), HashMap::new()];

        let index_entry =
            |idx: usize,
             entry: &WatchlistEntry,
             by_id: &mut [HashMap<String, usize>; 2],
             by_tmdb: &mut [HashMap<u64, usize>; 2],
             by_movie_key: &mut [HashMap<String, usize>; 2],
             by_jf_item: &mut [HashMap<String, Vec<(String, usize)>>; 2]| {
                let bucket = usize::from(entry.tv);
                by_id[bucket]
                    .entry(entry.id.clone())
                    .and_modify(|cur| *cur = (*cur).min(idx))
                    .or_insert(idx);
                if let Some(tmdb) = entry.tmdb {
                    by_tmdb[bucket]
                        .entry(tmdb)
                        .and_modify(|cur| *cur = (*cur).min(idx))
                        .or_insert(idx);
                }
                if !entry.movie_key.is_empty() {
                    by_movie_key[bucket]
                        .entry(entry.movie_key.clone())
                        .and_modify(|cur| *cur = (*cur).min(idx))
                        .or_insert(idx);
                }
                for (server, item) in &entry.jellyfin_ids {
                    let list = by_jf_item[bucket].entry(item.clone()).or_default();
                    if let Some((_, cur)) = list.iter_mut().find(|(s, _)| s == server) {
                        *cur = (*cur).min(idx);
                    } else {
                        list.push((server.clone(), idx));
                    }
                }
            };

        for (idx, entry) in self.entries.iter().enumerate() {
            index_entry(
                idx,
                entry,
                &mut by_id,
                &mut by_tmdb,
                &mut by_movie_key,
                &mut by_jf_item,
            );
        }

        let mut previous: Option<Vec<WatchlistEntry>> = None;
        let mut changed = false;

        for movie in movies {
            if movie.is_episode() {
                continue;
            }
            let incoming = WatchlistEntry::from_movie(movie);
            let bucket = usize::from(incoming.tv);
            let mut matched: Option<usize> = None;
            let mut consider = |candidate: Option<usize>| {
                if let Some(idx) = candidate {
                    matched = Some(matched.map_or(idx, |cur| cur.min(idx)));
                }
            };
            consider(by_id[bucket].get(incoming.id.as_str()).copied());
            if let Some(tmdb) = incoming.tmdb {
                consider(by_tmdb[bucket].get(&tmdb).copied());
            }
            if !incoming.movie_key.is_empty() {
                consider(
                    by_movie_key[bucket]
                        .get(incoming.movie_key.as_str())
                        .copied(),
                );
            }
            for (server, item) in &incoming.jellyfin_ids {
                if let Some(list) = by_jf_item[bucket].get(item.as_str()) {
                    consider(list.iter().find(|(s, _)| s == server).map(|&(_, idx)| idx));
                }
            }

            if let Some(idx) = matched {
                if previous.is_none() {
                    let mut probe = self.entries[idx].clone();
                    if probe.absorb(&incoming) {
                        previous = Some(self.entries.clone());
                        self.entries[idx] = probe;
                        changed = true;
                        index_entry(
                            idx,
                            &self.entries[idx],
                            &mut by_id,
                            &mut by_tmdb,
                            &mut by_movie_key,
                            &mut by_jf_item,
                        );
                    }
                } else if self.entries[idx].absorb(&incoming) {
                    changed = true;
                    index_entry(
                        idx,
                        &self.entries[idx],
                        &mut by_id,
                        &mut by_tmdb,
                        &mut by_movie_key,
                        &mut by_jf_item,
                    );
                }
            } else if !self.session_removed.is_empty()
                && incoming
                    .identity_keys()
                    .iter()
                    .any(|key| self.session_removed.contains(key))
            {
                continue;
            } else {
                if previous.is_none() {
                    previous = Some(self.entries.clone());
                }
                let idx = self.entries.len();
                self.entries.push(incoming);
                changed = true;
                index_entry(
                    idx,
                    &self.entries[idx],
                    &mut by_id,
                    &mut by_tmdb,
                    &mut by_movie_key,
                    &mut by_jf_item,
                );
            }
        }

        if !changed {
            return false;
        }
        if self.save().is_err() {
            if let Some(previous) = previous {
                self.entries = previous;
            }
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Toggles an entry and queues a save. Returns whether it was added,
    /// or `Err` if the save could not be queued.
    #[cfg(test)]
    pub(crate) fn toggle(&mut self, entry: WatchlistEntry) -> Result<bool, String> {
        self.toggle_resolved(entry).map(|(added, _)| added)
    }

    /// Like `toggle`, and also returns the entry with everything the saved copy knew
    /// about it, so a removal reaches the exact Jellyfin items.
    fn toggle_resolved(&mut self, entry: WatchlistEntry) -> Result<(bool, WatchlistEntry), String> {
        if self.corrupt_on_disk {
            return Err("Your saved watchlist file couldn’t be read and wasn’t modified.".into());
        }
        let previous = self.entries.clone();
        let mut resolved = entry.clone();
        self.entries.retain(|saved| {
            let matched = saved.matches_entry(&entry);
            if matched {
                resolved.absorb(saved);
            }
            !matched
        });
        let added = self.entries.len() == previous.len();
        if added {
            self.entries.push(entry);
        }
        if let Err(err) = self.save() {
            self.entries = previous;
            return Err(err);
        }
        self.generation = self.generation.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        for key in resolved.identity_keys() {
            if added {
                self.session_removed.remove(&key);
            } else {
                self.session_removed.insert(key);
            }
        }
        Ok((added, resolved))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn save(&self) -> Result<(), String> {
        let Some(writer) = self.writer.as_deref() else {
            return Ok(());
        };
        let store = Store {
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec(&store)
            .map_err(|_| "Could not encode your watchlist.".to_owned())?;
        if bytes.len() as u64 > MAX_WATCHLIST_BYTES {
            return Err(
                "Your watchlist has reached its maximum size and couldn’t be saved.".into(),
            );
        }
        writer.enqueue(bytes)
    }
}

/// Best-effort blocking sync of a Watchlist toggle to all connected Jellyfin servers.
/// Intended to run on a background worker thread; never panics and ignores per-server errors.
///
/// Only exact item IDs and verified provider IDs are used. A shared title never is,
/// since it could change an unrelated show's favorite.
pub(crate) fn sync_entry_to_servers(servers: &[Server], entry: &WatchlistEntry, added: bool) {
    for server in servers {
        let known = entry.items_on(&server.id);
        for item_id in &known {
            let _ = server.set_favorite(item_id, added);
        }
        // Adding the known item is enough. A removal also has to clear any other
        // copies, or the title would come back with the next favorites sync.
        if added && !known.is_empty() {
            continue;
        }
        let Some(tmdb) = entry.tmdb.filter(|&id| id > 0) else {
            continue;
        };
        let found = if entry.tv {
            server.series_ids_by_tmdb(tmdb, &entry.title)
        } else {
            server
                .by_tmdb(tmdb, &entry.title)
                .map(|movies| movies.into_iter().map(|movie| movie.id).collect())
        };
        for item_id in found.unwrap_or_default() {
            if !known.contains(&item_id.as_str()) {
                let _ = server.set_favorite(&item_id, added);
            }
        }
    }
}

struct SyncJob {
    servers: Vec<Server>,
    entry: WatchlistEntry,
    added: bool,
}

/// Runs Jellyfin writes one at a time, in the order they were queued, so rapid
/// toggles can't overtake each other. The worker thread starts on first use.
struct SyncQueue(Mutex<Option<mpsc::Sender<SyncJob>>>);

static SYNC_QUEUE: SyncQueue = SyncQueue::new();

impl SyncQueue {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn push(&self, job: SyncJob) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let job = match slot.as_ref() {
            Some(sender) => match sender.send(job) {
                Ok(()) => return,
                // The worker is gone, so start another.
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        let (sender, jobs) = mpsc::channel::<SyncJob>();
        let _ = sender.send(job);
        *slot = std::thread::Builder::new()
            .name("watchlist-sync".into())
            .spawn(move || {
                for job in jobs {
                    sync_entry_to_servers(&job.servers, &job.entry, job.added);
                }
            })
            .is_ok()
            .then_some(sender);
    }
}

impl Session {
    pub(crate) fn toggle_watchlist_entry(&mut self, entry: WatchlistEntry, cx: &mut Context<Self>) {
        let title = entry.title.clone();
        let (added, entry) = match self.watchlist.toggle_resolved(entry) {
            Ok(toggled) => toggled,
            Err(msg) => {
                self.fail(msg, cx);
                return;
            }
        };
        let msg = if added {
            format!("Added {title} to Watchlist")
        } else {
            format!("Removed {title} from Watchlist")
        };
        self.alerts.host.update(cx, |h, cx| {
            h.push_with_options(
                Some("watchlist".into()),
                msg,
                if added {
                    ToastTone::Ok
                } else {
                    ToastTone::Neutral
                },
                3200,
                cx,
            )
        });
        let servers = self.library.servers();
        if !servers.is_empty() {
            SYNC_QUEUE.push(SyncJob {
                servers,
                entry,
                added,
            });
        }
        cx.notify();
    }

    pub(crate) fn sync_watchlist_from_servers(&mut self, cx: &mut Context<Self>) {
        let servers = self.library.servers();
        if servers.is_empty() {
            return;
        }
        let start_gen = self.watchlist.generation();
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let favorites: Vec<Movie> = worker
                .spawn(async move {
                    let mut all = Vec::new();
                    for server in &servers {
                        if let Ok(items) = server.favorite_watchlist_items() {
                            all.extend(items);
                        }
                    }
                    all
                })
                .await;
            if favorites.is_empty() {
                return;
            }
            let _ = this.update(cx, |v, cx| {
                // A toggle since the fetch began makes this snapshot out of date.
                if v.watchlist.generation() == start_gen
                    && v.watchlist.merge_jellyfin_favorites(&favorites)
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn read_store(path: &Path) -> io::Result<Option<Store>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !meta.file_type().is_file() || meta.len() > MAX_WATCHLIST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid watchlist file",
        ));
    }
    let file = fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_WATCHLIST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_WATCHLIST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Watchlist file exceeds maximum size",
        ));
    }
    let store: Store = serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Corrupt watchlist JSON"))?;
    Ok(Some(store))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Missing watchlist directory")
    })?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_movie(id: &str, tmdb: u64, series: bool) -> Movie {
        Movie::parse(
            &serde_json::json!({
                "Id": id,
                "Type": if series { "Series" } else { "Movie" },
                "Name": format!("Title {tmdb}"),
                "ProviderIds": { "Tmdb": tmdb.to_string() },
            }),
            "test",
        )
        .unwrap()
    }

    #[test]
    fn watchlist_toggles_matches_and_persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut wl = Watchlist::open(Some(dir.path().to_owned()));
        let movie = sample_movie("jf-1", 603, false);
        let series = sample_movie("jf-2", 1396, true);

        assert!(!wl.contains_movie(&movie));
        assert!(wl.toggle(WatchlistEntry::from_movie(&movie)).unwrap());
        assert!(wl.contains_movie(&movie));
        assert!(wl.contains_tmdb(603, false));
        assert!(!wl.contains_tmdb(603, true));

        assert!(
            wl.toggle(WatchlistEntry::from_tmdb(1396, true, "Breaking Bad".into()))
                .unwrap()
        );
        assert!(wl.contains_movie(&series));
        assert_eq!(wl.len(), 2);
        wl.flush().unwrap();

        let reopened = Watchlist::open(Some(dir.path().to_owned()));
        assert!(reopened.contains_movie(&movie));
        assert!(reopened.contains_movie(&series));

        assert!(
            !wl.toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
                .unwrap()
        );
        assert!(!wl.contains_movie(&movie));
        assert_eq!(wl.len(), 1);
    }

    #[gpui::test]
    fn quit_retries_the_latest_watchlist_after_a_disk_error(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watchlist-v1.json");
        let (session, vcx) = crate::tests::setup(cx);
        vcx.update(|_, app| {
            session.update(app, |view, cx| {
                view.watchlist = Watchlist::open(Some(dir.path().to_owned()));
                // Block the atomic rename after opening an initially writable store.
                fs::create_dir(&path).unwrap();
                view.watchlist
                    .toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
                    .unwrap();
                assert!(!view.prepare_quit(cx));
                assert!(!view.ready_to_quit && !view.quitting);
                assert_eq!(
                    view.error.as_deref(),
                    Some("Could not save your watchlist before quitting.")
                );

                fs::remove_dir(&path).unwrap();
                assert!(view.prepare_quit(cx));
                let saved = Watchlist::open(Some(dir.path().to_owned()));
                assert_eq!(saved.entries(), view.watchlist.entries());
            });
        });
    }

    #[test]
    fn corrupt_watchlist_is_not_overwritten_on_toggle() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("watchlist-v1.json");
        fs::write(&file, "{not-valid-json").unwrap();
        let mut wl = Watchlist::open(Some(dir.path().to_owned()));
        assert_eq!(wl.len(), 0);
        assert!(
            wl.toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
                .is_err()
        );
        assert_eq!(wl.len(), 0);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{not-valid-json");
    }

    #[test]
    fn oversized_watchlist_write_is_rejected_and_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut wl = Watchlist::open(Some(dir.path().to_owned()));
        let huge =
            WatchlistEntry::from_tmdb(1, false, "x".repeat((MAX_WATCHLIST_BYTES as usize) + 1024));
        assert!(wl.toggle(huge).is_err());
        assert_eq!(wl.len(), 0);
    }

    #[test]
    fn from_trailer_uses_tmdb_or_normalized_title_key() {
        let with_tmdb = WatchlistEntry::from_trailer("Dune: Part Two".into(), Some(693134));
        assert_eq!(with_tmdb.id, "m:tmdb:693134");
        assert_eq!(with_tmdb.tmdb, Some(693134));
        assert!(!with_tmdb.tv);
        assert!(with_tmdb.movie_key.is_empty());

        let zero_tmdb = WatchlistEntry::from_trailer("  The   Matrix  ".into(), Some(0));
        assert_eq!(zero_tmdb.id, "m:title:the matrix");
        assert_eq!(zero_tmdb.title, "The   Matrix");
        assert_eq!(zero_tmdb.tmdb, None);
        assert!(!zero_tmdb.tv);

        let no_tmdb = WatchlistEntry::from_trailer("THE MATRIX".into(), None);
        assert_eq!(no_tmdb.id, "m:title:the matrix");
        assert!(zero_tmdb.matches_entry(&no_tmdb));

        let mut wl = Watchlist::default();
        assert!(wl.toggle(no_tmdb.clone()).unwrap());
        assert!(wl.contains_entry(&zero_tmdb));
        assert!(!wl.toggle(zero_tmdb).unwrap());
        assert_eq!(wl.entries().len(), 0);
    }

    #[test]
    fn merge_jellyfin_favorites_dedups_enriches_preserves_local_and_respects_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let mut wl = Watchlist::open(Some(dir.path().to_owned()));

        // Pre-seed: a TMDB-only Seerr movie (will be enriched) and a local-only trailer.
        wl.toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
            .unwrap();
        wl.toggle(WatchlistEntry::from_trailer("Upcoming Indie".into(), None))
            .unwrap();
        assert_eq!(wl.entries().len(), 2);
        assert!(wl.entries()[0].movie_key.is_empty());

        let matrix = sample_movie("jf-matrix", 603, false);
        let matrix_4k = sample_movie("jf-matrix-4k", 603, false);
        let severance = sample_movie("jf-sev", 95396, true);

        assert!(wl.merge_jellyfin_favorites(&[matrix.clone(), matrix_4k, severance.clone()]));
        assert_eq!(wl.entries().len(), 3);
        // Existing TMDB-only entry enriched with movie_key, not duplicated.
        assert_eq!(wl.entries()[0].movie_key, matrix.key);
        // Local-only trailer preserved.
        assert_eq!(wl.entries()[1].id, "m:title:upcoming indie");
        // New Jellyfin favorite series added.
        assert_eq!(wl.entries()[2].tmdb, Some(95396));
        assert!(wl.entries()[2].tv);
        assert_eq!(wl.entries()[2].movie_key, severance.key);

        // Merging the same favorites again reports no change.
        assert!(!wl.merge_jellyfin_favorites(&[matrix.clone(), severance.clone()]));

        // Persisted cleanly to disk.
        wl.flush().unwrap();
        let reopened = Watchlist::open(Some(dir.path().to_owned()));
        assert_eq!(reopened.entries(), wl.entries());

        // Corrupt watchlist on disk is neither mutated nor overwritten.
        let corrupt_dir = tempfile::tempdir().unwrap();
        let corrupt_file = corrupt_dir.path().join("watchlist-v1.json");
        fs::write(&corrupt_file, "{bad-json").unwrap();
        let mut corrupt_wl = Watchlist::open(Some(corrupt_dir.path().to_owned()));
        assert!(!corrupt_wl.merge_jellyfin_favorites(&[matrix, severance]));
        assert!(corrupt_wl.entries().is_empty());
        assert_eq!(fs::read_to_string(&corrupt_file).unwrap(), "{bad-json");
    }

    fn mock_jellyfin(
        replies: Vec<(u16, serde_json::Value)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (code, reply) in replies {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&mut conn);
                let mut length = 0usize;
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0u8; length];
                reader.read_exact(&mut body).unwrap();
                requests.push(head);
                let text = reply.to_string();
                write!(
                    conn,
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
    fn sync_entry_to_servers_syncs_movies_and_series_best_effort() {
        let creds = serde_json::json!({"User":{"Id":"me"}, "ServerId":"main", "AccessToken":"tok"});
        let (address, worker) = mock_jellyfin(vec![
            (200, creds),
            (200, serde_json::json!({"ServerName": "Home"})),
            // 1. Movie add lookup -> 2 copies
            (
                200,
                serde_json::json!({
                    "Items": [
                        {"Id": "m-1080", "Type": "Movie", "Name": "The Matrix", "ProviderIds": {"Tmdb": "603"}},
                        {"Id": "m-4k", "Type": "Movie", "Name": "The Matrix", "ProviderIds": {"Tmdb": "603"}}
                    ]
                }),
            ),
            // POST favorite for m-1080 (succeeds) and m-4k (server error ignored cleanly)
            (200, serde_json::json!({"IsFavorite": true})),
            (500, serde_json::json!({"error": "temporary"})),
            // 2. Series remove lookup -> 1 series
            (
                200,
                serde_json::json!({
                    "Items": [
                        {"Id": "s-bb", "Type": "Series", "Name": "Breaking Bad", "ProviderIds": {"Tmdb": "1396"}}
                    ]
                }),
            ),
            // DELETE favorite for s-bb
            (200, serde_json::json!({"IsFavorite": false})),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let servers = vec![server];

        let movie_entry = WatchlistEntry::from_tmdb(603, false, "The Matrix".into());
        sync_entry_to_servers(&servers, &movie_entry, true);

        let series_entry = WatchlistEntry::from_tmdb(1396, true, "Breaking Bad".into());
        sync_entry_to_servers(&servers, &series_entry, false);

        // Trailer without TMDB makes no server requests and does not panic.
        let trailer_entry = WatchlistEntry::from_trailer("Unowned Trailer".into(), None);
        sync_entry_to_servers(&servers, &trailer_entry, true);

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 7);
        assert!(requests[2].contains("IncludeItemTypes=Movie"));
        assert!(requests[2].contains("AnyProviderIdEquals=Tmdb.603"));
        assert!(requests[3].starts_with("POST /base/Users/me/FavoriteItems/m-1080 "));
        assert!(requests[4].starts_with("POST /base/Users/me/FavoriteItems/m-4k "));
        assert!(requests[5].contains("IncludeItemTypes=Series"));
        assert!(requests[5].contains("AnyProviderIdEquals=Tmdb.1396"));
        assert!(requests[6].starts_with("DELETE /base/Users/me/FavoriteItems/s-bb "));
    }

    fn login_replies() -> Vec<(u16, serde_json::Value)> {
        vec![
            (
                200,
                serde_json::json!({"User":{"Id":"me"}, "ServerId":"main", "AccessToken":"tok"}),
            ),
            (200, serde_json::json!({"ServerName": "Home"})),
        ]
    }

    fn parsed(server: &str, item: serde_json::Value) -> Movie {
        Movie::parse(&item, server).unwrap()
    }

    #[test]
    fn imdb_only_movie_keeps_its_item_id_and_syncs_the_exact_delete() {
        let mut replies = login_replies();
        replies.push((200, serde_json::json!({"IsFavorite": false})));
        let (address, worker) = mock_jellyfin(replies);
        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = parsed(
            &server.id,
            serde_json::json!({
                "Id": "imdb-1", "Type": "Movie", "Name": "Obscure",
                "ProviderIds": {"Imdb": "tt1234567"},
            }),
        );
        let ids = vec![(server.id.clone(), "imdb-1".to_owned())];

        // An entry saved before item IDs were kept picks its ID up from the favorites.
        let dir = tempfile::tempdir().unwrap();
        let mut wl = Watchlist::open(Some(dir.path().to_owned()));
        let mut legacy = WatchlistEntry::from_movie(&movie);
        assert_eq!(legacy.tmdb, None);
        assert_eq!(legacy.jellyfin_ids, ids);
        legacy.jellyfin_ids.clear();
        wl.toggle(legacy.clone()).unwrap();
        wl.flush().unwrap();
        assert!(
            !fs::read_to_string(dir.path().join("watchlist-v1.json"))
                .unwrap()
                .contains("jellyfin_ids")
        );
        assert!(wl.merge_jellyfin_favorites(std::slice::from_ref(&movie)));
        assert!(!wl.merge_jellyfin_favorites(std::slice::from_ref(&movie)));
        wl.flush().unwrap();

        let mut wl = Watchlist::open(Some(dir.path().to_owned()));
        assert_eq!(wl.entries()[0].jellyfin_ids, ids);

        // Removing by an ID-less entry still resolves to the saved item.
        let (added, resolved) = wl.toggle_resolved(legacy).unwrap();
        assert!(!added);
        sync_entry_to_servers(&[server], &resolved, added);

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[2].starts_with("DELETE /base/Users/me/FavoriteItems/imdb-1 "));
    }

    #[test]
    fn title_only_series_never_touches_another_server() {
        let mut replies = login_replies();
        replies.push((200, serde_json::json!({})));
        let (address, worker) = mock_jellyfin(replies);
        let server = Server::login(&address, "me", "secret").unwrap();
        let series = parsed(
            "another-account",
            serde_json::json!({"Id": "s-1", "Type": "Series", "Name": "The Office"}),
        );
        let entry = WatchlistEntry::from_movie(&series);
        assert_eq!(entry.tmdb, None);

        for added in [true, false] {
            assert!(entry.items_on(&server.id).is_empty());
            sync_entry_to_servers(std::slice::from_ref(&server), &entry, added);
        }
        // Any lookup or write above would have taken the third reply instead.
        server.set_favorite("sentinel", true).unwrap();
        let requests = worker.join().unwrap();
        assert!(requests[2].starts_with("POST /base/Users/me/FavoriteItems/sentinel "));
        assert_eq!(entry.items_on("another-account"), ["s-1"]);
    }

    #[test]
    fn removal_clears_other_copies_while_adding_uses_only_the_known_item() {
        let copies = serde_json::json!({
            "Items": [
                {"Id": "m-1080", "Type": "Movie", "Name": "The Matrix", "ProviderIds": {"Tmdb": "603"}},
                {"Id": "m-4k", "Type": "Movie", "Name": "The Matrix", "ProviderIds": {"Tmdb": "603"}}
            ]
        });
        let mut replies = login_replies();
        replies.extend([
            (200, serde_json::json!({})),
            (200, serde_json::json!({})),
            (200, copies),
            (200, serde_json::json!({})),
        ]);
        let (address, worker) = mock_jellyfin(replies);
        let server = Server::login(&address, "me", "secret").unwrap();
        let mut entry = WatchlistEntry::from_tmdb(603, false, "The Matrix".into());
        entry.jellyfin_ids = vec![(server.id.clone(), "m-1080".into())];
        sync_entry_to_servers(std::slice::from_ref(&server), &entry, true);
        sync_entry_to_servers(&[server], &entry, false);

        let requests = worker.join().unwrap();
        assert!(requests[2].starts_with("POST /base/Users/me/FavoriteItems/m-1080 "));
        assert!(requests[3].starts_with("DELETE /base/Users/me/FavoriteItems/m-1080 "));
        assert!(requests[4].contains("AnyProviderIdEquals=Tmdb.603"));
        assert!(requests[5].starts_with("DELETE /base/Users/me/FavoriteItems/m-4k "));
    }

    #[test]
    fn removed_titles_stay_removed_until_added_again() {
        let mut wl = Watchlist::default();
        let matrix = sample_movie("jf-matrix", 603, false);
        let other = sample_movie("jf-other", 604, false);
        assert_eq!(wl.generation(), 0);
        assert!(wl.merge_jellyfin_favorites(std::slice::from_ref(&matrix)));
        assert_eq!(wl.generation(), 0);

        // Removed through a different surface that only knows the TMDB ID.
        let by_tmdb = WatchlistEntry::from_tmdb(603, false, "The Matrix".into());
        assert!(!wl.toggle(by_tmdb.clone()).unwrap());
        assert_eq!(wl.generation(), 1);
        assert!(!wl.merge_jellyfin_favorites(std::slice::from_ref(&matrix)));
        assert!(!wl.contains_movie(&matrix));
        // Unrelated favorites still arrive.
        assert!(wl.merge_jellyfin_favorites(&[matrix.clone(), other.clone()]));
        assert!(wl.contains_movie(&other) && !wl.contains_movie(&matrix));

        // The same item stays removed even if its provider IDs change.
        let relabelled = parsed(
            "test",
            serde_json::json!({
                "Id": "jf-matrix", "Type": "Movie", "Name": "The Matrix",
                "ProviderIds": {"Imdb": "tt0133093"},
            }),
        );
        assert!(!wl.merge_jellyfin_favorites(&[relabelled]));

        // Adding it again lifts the block, so favorites can merge as usual.
        assert!(wl.toggle(by_tmdb).unwrap());
        assert_eq!(wl.generation(), 2);
        assert!(wl.merge_jellyfin_favorites(std::slice::from_ref(&matrix)));
        assert_eq!(
            wl.entries()[1].jellyfin_ids,
            [("test".to_owned(), "jf-matrix".to_owned())]
        );
        assert_eq!(wl.len(), 2);
        assert!(!wl.session_removed.contains("m:tmdb:603"));
        assert!(!wl.session_removed.contains("movie:tmdb:603"));
    }

    #[test]
    fn equality_ignores_session_bookkeeping() {
        let mut wl = Watchlist::default();
        let entry = WatchlistEntry::from_tmdb(603, false, "The Matrix".into());
        wl.toggle(entry.clone()).unwrap();
        assert!(wl != Watchlist::default());
        wl.toggle(entry).unwrap();
        assert!(wl == Watchlist::default());
    }

    #[test]
    fn sync_queue_delivers_rapid_toggles_in_order() {
        const TOGGLES: usize = 9;
        let mut replies = login_replies();
        replies.extend((0..TOGGLES).map(|_| (200, serde_json::json!({}))));
        let (address, worker) = mock_jellyfin(replies);
        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = parsed(
            &server.id,
            serde_json::json!({
                "Id": "rapid", "Type": "Movie", "Name": "Rapid",
                "ProviderIds": {"Imdb": "tt7654321"},
            }),
        );

        let queue = SyncQueue::new();
        let mut wl = Watchlist::default();
        for _ in 0..TOGGLES {
            let (added, entry) = wl
                .toggle_resolved(WatchlistEntry::from_movie(&movie))
                .unwrap();
            queue.push(SyncJob {
                servers: vec![server.clone()],
                entry,
                added,
            });
        }

        let requests = worker.join().unwrap();
        let methods: Vec<_> = requests[2..]
            .iter()
            .map(|head| head.split(' ').next().unwrap())
            .collect();
        assert_eq!(
            methods,
            [
                "POST", "DELETE", "POST", "DELETE", "POST", "DELETE", "POST", "DELETE", "POST"
            ]
        );
        assert!(wl.contains_movie(&movie));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn favorites_fetched_before_a_toggle_are_ignored(cx: &mut gpui::TestAppContext) {
        let favorites = serde_json::json!({
            "TotalRecordCount": 1,
            "Items": [{"Id": "m1", "Type": "Movie", "Name": "Arrival", "ProviderIds": {"Tmdb": "329865"}}]
        });
        let mut replies = login_replies();
        replies.extend([(200, favorites.clone()), (200, favorites)]);
        let (address, worker) = mock_jellyfin(replies);
        let server = Server::login(&address, "me", "secret").unwrap();

        let (view, cx) = crate::tests::setup(cx);
        view.update(cx, |v, cx| {
            v.library.push_account_for_test(server);
            v.sync_watchlist_from_servers(cx);
            // No server write here: only the local change matters to the fetch.
            v.watchlist
                .toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
                .unwrap();
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert_eq!(v.watchlist.len(), 1);
            v.sync_watchlist_from_servers(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.watchlist.len(), 2);
            assert!(v.watchlist.contains_tmdb(329865, false));
        });
        assert_eq!(worker.join().unwrap().len(), 4);
    }

    #[test]
    fn background_writer_coalesces_bursts_and_flushes_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut wl = Watchlist::open(Some(dir.path().to_owned()));
            for i in 1..=40u64 {
                assert!(
                    wl.toggle(WatchlistEntry::from_tmdb(
                        i,
                        i % 2 == 0,
                        format!("Title {i}")
                    ))
                    .unwrap()
                );
            }
            // Drop without explicit flush: Drop must drain the latest snapshot to disk.
        }
        let reopened = Watchlist::open(Some(dir.path().to_owned()));
        assert_eq!(reopened.len(), 40);
        assert!(reopened.contains_tmdb(1, false));
        assert!(reopened.contains_tmdb(40, true));
    }

    #[test]
    fn version_advances_on_favorites_merge_while_generation_tracks_only_toggles() {
        let mut wl = Watchlist::default();
        let initial_ver = wl.version();
        let matrix = sample_movie("jf-matrix", 603, false);
        assert!(wl.merge_jellyfin_favorites(std::slice::from_ref(&matrix)));
        assert_eq!(wl.generation(), 0);
        assert_ne!(wl.version(), initial_ver);

        let after_merge = wl.version();
        // No-op merge must not bump version.
        assert!(!wl.merge_jellyfin_favorites(std::slice::from_ref(&matrix)));
        assert_eq!(wl.version(), after_merge);

        // Toggle bumps both generation and version.
        assert!(
            !wl.toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
                .unwrap()
        );
        assert_eq!(wl.generation(), 1);
        assert_ne!(wl.version(), after_merge);
    }

    #[test]
    fn zero_alloc_matches_movie_equals_from_movie_matching() {
        let movie_tmdb = sample_movie("jf-1", 603, false);
        let series_tmdb = sample_movie("jf-2", 603, true);
        let movie_imdb = parsed(
            "srv-a",
            serde_json::json!({
                "Id": "imdb-1", "Type": "Movie", "Name": "Obscure",
                "ProviderIds": {"Imdb": "tt1234567"}
            }),
        );
        let series_local = parsed(
            "srv-a",
            serde_json::json!({"Id": "s-local", "Type": "Series", "Name": "Local Show"}),
        );
        let movies = [&movie_tmdb, &series_tmdb, &movie_imdb, &series_local];
        let entries = [
            WatchlistEntry::from_movie(&movie_tmdb),
            WatchlistEntry::from_movie(&series_tmdb),
            WatchlistEntry::from_movie(&movie_imdb),
            WatchlistEntry::from_movie(&series_local),
            WatchlistEntry::from_tmdb(603, false, "Matrix".into()),
            WatchlistEntry::from_tmdb(603, true, "Matrix Show".into()),
            WatchlistEntry::from_trailer("No Tmdb".into(), None),
            WatchlistEntry {
                id: format!("m:key:{}", movie_imdb.key),
                title: "Legacy key only".into(),
                tmdb: None,
                tv: false,
                movie_key: String::new(),
                jellyfin_ids: Vec::new(),
                year: None,
                poster: None,
            },
        ];
        for entry in &entries {
            for movie in &movies {
                assert_eq!(
                    entry.matches_movie(movie),
                    entry.matches_entry(&WatchlistEntry::from_movie(movie)),
                    "mismatch for entry {} vs movie {}",
                    entry.id,
                    movie.id
                );
            }
        }
    }

    #[test]
    fn merge_jellyfin_favorites_keeps_first_match_index_after_absorb() {
        // Entry 0 starts without TMDB (matched only by srv-a/jf-0); Entry 1 already carries TMDB 603.
        let mut wl = Watchlist::default();
        let imdb_only = parsed(
            "srv-a",
            serde_json::json!({
                "Id": "jf-0", "Type": "Movie", "Name": "The Matrix",
                "ProviderIds": {"Imdb": "tt0133093"}
            }),
        );
        wl.toggle(WatchlistEntry::from_movie(&imdb_only)).unwrap();
        wl.toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into()))
            .unwrap();
        assert_eq!(wl.entries().len(), 2);

        // Favorite 1 matches Entry 0 by (srv-a, jf-0) and enriches Entry 0 with TMDB 603.
        // Favorite 2 carries TMDB 603 on srv-b and must match Entry 0 (earliest index), not Entry 1.
        let enriched_a = parsed(
            "srv-a",
            serde_json::json!({
                "Id": "jf-0", "Type": "Movie", "Name": "The Matrix",
                "ProviderIds": {"Tmdb": "603"}
            }),
        );
        let copy_b = parsed(
            "srv-b",
            serde_json::json!({
                "Id": "jf-b", "Type": "Movie", "Name": "The Matrix (4K)",
                "ProviderIds": {"Tmdb": "603"}
            }),
        );

        assert!(wl.merge_jellyfin_favorites(&[enriched_a, copy_b]));
        assert_eq!(wl.entries()[0].tmdb, Some(603));
        assert!(
            wl.entries()[0]
                .jellyfin_ids
                .contains(&("srv-b".to_owned(), "jf-b".to_owned())),
            "expected earliest entry 0 to absorb srv-b copy, got {:?}",
            wl.entries()
        );
        assert!(wl.entries()[1].jellyfin_ids.is_empty());
    }
}
