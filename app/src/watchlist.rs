//! Local "Up Next for Movie Night" Watchlist persisted alongside FinSeerr app data.
//! Works across Library filtering, Details pages, and Discovery's Movie Showdown bracket.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_WATCHLIST_BYTES: u64 = 2 * 1024 * 1024;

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
}

impl WatchlistEntry {
    pub(crate) fn from_movie(movie: &Movie) -> Self {
        let tv = movie.is_series();
        let tmdb = movie.tmdb();
        let id = match tmdb {
            Some(id) => Watchlist::key_for_tmdb(id, tv),
            None => format!("{}:key:{}", if tv { "tv" } else { "m" }, movie.key),
        };
        Self {
            id,
            title: movie.title.clone(),
            tmdb,
            tv,
            movie_key: movie.key.clone(),
        }
    }

    pub(crate) fn from_tmdb(tmdb: u64, tv: bool, title: String) -> Self {
        Self {
            id: Watchlist::key_for_tmdb(tmdb, tv),
            title,
            tmdb: Some(tmdb),
            tv,
            movie_key: String::new(),
        }
    }

    #[allow(dead_code)]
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
        }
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
        !self.movie_key.is_empty() && self.movie_key == other.movie_key
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Store {
    entries: Vec<WatchlistEntry>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Watchlist {
    path: Option<PathBuf>,
    entries: Vec<WatchlistEntry>,
    corrupt_on_disk: bool,
}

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
                path: Some(path),
                entries: store.entries,
                corrupt_on_disk: false,
            },
            Ok(None) => Self {
                path: Some(path),
                entries: Vec::new(),
                corrupt_on_disk: false,
            },
            // Preserve unreadable/corrupt watchlists on disk instead of overwriting them on toggle.
            Err(_) => Self {
                path: None,
                entries: Vec::new(),
                corrupt_on_disk: true,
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
            !entry.movie_key.is_empty() && entry.movie_key == movie.key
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

    /// Merges Jellyfin favorite movies/series into this watchlist without removing
    /// local-only entries (such as trailers or unowned Seerr titles).
    /// Returns `true` if the watchlist changed and was persisted.
    pub(crate) fn merge_jellyfin_favorites(&mut self, movies: &[Movie]) -> bool {
        if self.corrupt_on_disk || movies.is_empty() {
            return false;
        }
        let previous = self.entries.clone();
        let mut changed = false;

        for movie in movies {
            if movie.is_episode() {
                continue;
            }
            let incoming = WatchlistEntry::from_movie(movie);
            if let Some(existing) = self.entries.iter_mut().find(|e| e.matches_entry(&incoming)) {
                if existing.movie_key.is_empty() && !incoming.movie_key.is_empty() {
                    existing.movie_key = incoming.movie_key;
                    changed = true;
                }
                if existing.tmdb.is_none() && incoming.tmdb.is_some() {
                    existing.tmdb = incoming.tmdb;
                    if !existing.id.starts_with("m:tmdb:") && !existing.id.starts_with("tv:tmdb:") {
                        existing.id = incoming.id;
                    }
                    changed = true;
                }
                if existing.title.trim().is_empty() && !incoming.title.is_empty() {
                    existing.title = incoming.title;
                    changed = true;
                }
            } else {
                self.entries.push(incoming);
                changed = true;
            }
        }

        if !changed {
            return false;
        }
        if self.save().is_err() {
            self.entries = previous;
            return false;
        }
        true
    }

    /// Toggles an entry in the Watchlist and persists immediately.
    /// Returns `Ok(true)` if added, `Ok(false)` if removed, or `Err` if persistence failed.
    pub(crate) fn toggle(&mut self, entry: WatchlistEntry) -> Result<bool, String> {
        if self.corrupt_on_disk {
            return Err("Your saved watchlist file couldn’t be read and wasn’t modified.".into());
        }
        if let Some(pos) = self.entries.iter().position(|e| e.matches_entry(&entry)) {
            let removed = self.entries.remove(pos);
            if let Err(err) = self.save() {
                self.entries.insert(pos, removed);
                return Err(err);
            }
            return Ok(false);
        }
        self.entries.push(entry);
        if let Err(err) = self.save() {
            self.entries.pop();
            return Err(err);
        }
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = self.path.as_deref() else {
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
        write_atomic(path, &bytes).map_err(|_| "Could not save your watchlist to disk.".into())
    }
}

/// Best-effort blocking sync of a Watchlist toggle to all connected Jellyfin servers.
/// Intended to run on a background worker thread; never panics and ignores per-server errors.
pub(crate) fn sync_entry_to_servers(servers: &[Server], entry: &WatchlistEntry, added: bool) {
    for server in servers {
        if let Some(tmdb) = entry.tmdb.filter(|&id| id > 0) {
            if !entry.tv {
                if let Ok(movies) = server.by_tmdb(tmdb, &entry.title) {
                    for movie in movies {
                        let _ = server.set_favorite(&movie.id, added);
                    }
                }
            } else if let Ok(ids) = server.series_ids_by_tmdb(tmdb, &entry.title) {
                for id in ids {
                    let _ = server.set_favorite(&id, added);
                }
            }
        } else if let Some(item_id) = entry
            .movie_key
            .strip_prefix("item:")
            .and_then(|rest| rest.strip_prefix(&server.id))
            .and_then(|rest| rest.strip_prefix(':'))
        {
            let _ = server.set_favorite(item_id, added);
        } else if entry.tv
            && !entry.title.trim().is_empty()
            && let Ok(ids) = server.series_ids_by_tmdb(0, &entry.title)
        {
            for id in ids {
                let _ = server.set_favorite(&id, added);
            }
        }
    }
}

impl Session {
    pub(crate) fn toggle_watchlist_entry(&mut self, entry: WatchlistEntry, cx: &mut Context<Self>) {
        let added = match self.watchlist.toggle(entry.clone()) {
            Ok(added) => added,
            Err(msg) => {
                self.fail(msg, cx);
                return;
            }
        };
        let msg = if added {
            format!("Added {} to Watchlist", entry.title)
        } else {
            format!("Removed {} from Watchlist", entry.title)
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
            cx.background_executor()
                .spawn(async move {
                    sync_entry_to_servers(&servers, &entry, added);
                })
                .detach();
        }
        cx.notify();
    }

    pub(crate) fn sync_watchlist_from_servers(&mut self, cx: &mut Context<Self>) {
        let servers = self.library.servers();
        if servers.is_empty() {
            return;
        }
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let favorites: Vec<Movie> = worker
                .spawn(async move {
                    let mut all = Vec::new();
                    for server in &servers {
                        if let Ok(items) = server.favorite_items() {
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
                if v.watchlist.merge_jellyfin_favorites(&favorites) {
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
}
