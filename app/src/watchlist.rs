//! Local "Up Next for Movie Night" Watchlist persisted alongside FinSeerr app data.
//! Works across Library filtering, Details pages, and Discovery's Movie Showdown bracket.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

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

#[derive(Clone, Default)]
pub(crate) struct Watchlist {
    path: Option<PathBuf>,
    entries: Vec<WatchlistEntry>,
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
        let path = dir.map(|d| d.join("watchlist-v1.json"));
        let entries = path
            .as_deref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Store>(&bytes).ok())
            .map(|store| store.entries)
            .unwrap_or_default();
        Self { path, entries }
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
    /// Returns `true` if added, `false` if removed.
    pub(crate) fn toggle(&mut self, entry: WatchlistEntry) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.matches_entry(&entry)) {
            self.entries.remove(pos);
            self.save();
            return false;
        }
        self.entries.push(entry);
        self.save();
        true
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn save(&self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let store = Store {
            entries: self.entries.clone(),
        };
        let Ok(bytes) = serde_json::to_vec(&store) else {
            return;
        };
        let _ = write_atomic(path, &bytes);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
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
        assert!(wl.toggle(WatchlistEntry::from_movie(&movie)));
        assert!(wl.contains_movie(&movie));
        assert!(wl.contains_tmdb(603, false));
        assert!(!wl.contains_tmdb(603, true));

        assert!(wl.toggle(WatchlistEntry::from_tmdb(1396, true, "Breaking Bad".into())));
        assert!(wl.contains_movie(&series));
        assert_eq!(wl.len(), 2);

        let reopened = Watchlist::open(Some(dir.path().to_owned()));
        assert!(reopened.contains_movie(&movie));
        assert!(reopened.contains_movie(&series));

        assert!(!wl.toggle(WatchlistEntry::from_tmdb(603, false, "The Matrix".into())));
        assert!(!wl.contains_movie(&movie));
        assert_eq!(wl.len(), 1);
    }
}
