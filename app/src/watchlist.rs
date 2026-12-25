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
            return Err("Your watchlist has reached its maximum size and couldn’t be saved.".into());
        }
        write_atomic(path, &bytes).map_err(|_| "Could not save your watchlist to disk.".into())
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
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing watchlist directory"))?;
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
            wl.toggle(WatchlistEntry::from_tmdb(
                1396,
                true,
                "Breaking Bad".into()
            ))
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
        let huge = WatchlistEntry::from_tmdb(
            1,
            false,
            "x".repeat((MAX_WATCHLIST_BYTES as usize) + 1024),
        );
        assert!(wl.toggle(huge).is_err());
        assert_eq!(wl.len(), 0);
    }
}
