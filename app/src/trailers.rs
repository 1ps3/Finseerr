//! A plausible local theatrical programme, never a claim about an actual screening.
//! Run off the UI thread. yt-dlp receives public trailer IDs or a candidate title and year.
use crate::{
    Movie,
    seerr::{
        Seerr,
        discovery::{Feed, Query},
    },
};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::HashSet,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

mod dates;
mod helper;
mod reel;
pub(crate) use reel::year_reel;
mod resolver;
pub(crate) use resolver::invalidate;
mod selection;
#[cfg(test)]
mod tests;

use dates::Day;

#[derive(Clone)]
pub struct Trailer {
    pub title: String,
    pub url: String,
    pub audio: Option<String>,
    pub user_agent: Option<String>,
    pub local_path: Option<PathBuf>,
}

struct Cut {
    key: String,
    name: String,
    advertised_height: u64,
}

struct Film {
    title: String,
    release: Day,
    cuts: Vec<Cut>,
}

struct Screening<'a> {
    verification_required: AtomicBool,
    region: &'a str,
    opening: Day,
    until: Day,
    deadline: Instant,
    cancel: &'a AtomicBool,
}

impl Screening<'_> {
    fn stopped(&self) -> bool {
        // A challenge rejects that upload only. Keep other candidates and workers alive.
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }

    fn candidate(&self, raw: &Value) -> Option<Film> {
        let release = dates::theatrical(raw, self.region)?;
        if release <= self.opening || release > self.until {
            return None;
        }
        let title = raw["title"].as_str()?.trim();
        if title.is_empty() {
            return None;
        }
        let mut cuts = Vec::new();
        let mut seen = HashSet::new();
        for video in raw["relatedVideos"].as_array().into_iter().flatten() {
            let Some(key) = video["key"].as_str() else {
                continue;
            };
            let name = video["name"].as_str().unwrap_or_default();
            if video["site"] != "YouTube"
                || video["type"] != "Trailer"
                || !selection::valid_key(key)
                || selection::unwanted(name, "")
                || !seen.insert(key)
            {
                continue;
            }
            cuts.push(Cut {
                key: key.to_owned(),
                name: name.to_owned(),
                advertised_height: video["size"].as_u64().unwrap_or_default(),
            });
        }
        cuts.sort_by_key(|c| {
            let name = c.name.to_ascii_lowercase();
            Reverse((
                name.contains("theatrical") || name.contains("original trailer"),
                name.contains("official"),
                c.advertised_height,
            ))
        });
        cuts.truncate(2);
        Some(Film {
            title: title.to_owned(),
            release,
            cuts,
        })
    }
}

/// Blocking. The caller may abandon the pre-show at any point. No helpers
/// or requests are started when the user selects zero trailers.
pub(crate) fn programme(
    client: &Seerr,
    movie: &Movie,
    region: &str,
    count: usize,
    cancel: &AtomicBool,
) -> Result<Vec<Trailer>, String> {
    if count == 0 || cancel.load(Ordering::Relaxed) {
        return Ok(vec![]);
    }
    let id = movie
        .tmdb()
        .filter(|_| !movie.series)
        .ok_or("No regional trailer data for this film.")?;
    let path =
        helper::installed().ok_or("Couldn’t prepare the trailer helper. Starting the film.")?;
    select(
        client,
        id,
        region,
        count.min(8),
        cancel,
        |screening, film| resolver::resolve(&path, screening, film),
    )
}

// Retain only the last programme's public IDs for each feature in this process.
static RECENT: std::sync::Mutex<std::collections::VecDeque<(u64, Vec<u64>)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

fn rotate(ids: &mut [u64], previous: &[u64]) {
    ids.sort_by_cached_key(|id| (previous.contains(id), uuid::Uuid::new_v4()));
}

fn select(
    client: &Seerr,
    id: u64,
    region: &str,
    count: usize,
    cancel: &AtomicBool,
    resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)> + Sync,
) -> Result<Vec<Trailer>, String> {
    let deadline = Instant::now() + Duration::from_secs(75);
    let feature = client.cinema_movie(id)?;
    let opening = dates::theatrical(&feature, region)
        .ok_or("No original theatrical date for the selected region.")?;
    let until = opening.offset(120);
    let screening = Screening {
        verification_required: AtomicBool::new(false),
        region,
        opening,
        until,
        deadline,
        cancel,
    };
    if screening.stopped() {
        return Ok(vec![]);
    }
    // A regional opening can lag the world premiere. Verify actual regional
    // dates on each detail record, never substitute the primary date.
    let query = Query {
        page: 1,
        from: opening.offset(-60).iso(),
        until: until.iso(),
        sort: "popularity.desc".into(),
        ..Default::default()
    };
    let titles = client.discover(Feed::Movies, &query)?.items;
    let mut pool: Vec<_> = titles
        .iter()
        .map(|item| item.credit.tmdb)
        .filter(|other| *other != id)
        .collect();
    let previous = RECENT
        .lock()
        .ok()
        .and_then(|history| {
            history
                .iter()
                .find(|(feature, _)| *feature == id)
                .map(|(_, ids)| ids.clone())
        })
        .unwrap_or_default();
    rotate(&mut pool, &previous);
    let mut ids = pool.into_iter().take(16);
    let mut results = Vec::new();
    let mut used_keys = HashSet::new();
    let mut tried = 0;
    while !screening.stopped() && results.len() < count && tried < count + 3 {
        let mut batch = vec![];
        for tmdb in ids.by_ref() {
            if screening.stopped() {
                break;
            }
            let Ok(meta) = client.cinema_movie(tmdb) else {
                continue;
            };
            let Some(mut film) = screening.candidate(&meta) else {
                continue;
            };
            let had_cuts = !film.cuts.is_empty();
            film.cuts.retain(|cut| used_keys.insert(cut.key.clone()));
            if had_cuts && film.cuts.is_empty() {
                continue;
            }
            batch.push((tmdb, film));
            if batch.len() == (count - results.len()).min(3) {
                break;
            }
        }
        if batch.is_empty() || screening.stopped() {
            break;
        }
        tried += batch.len();
        // Independent candidates, never more than three concurrent processes.
        std::thread::scope(|scope| {
            let (resolve, screening) = (&resolve, &screening);
            let probes: Vec<_> = batch
                .iter()
                .map(|(tmdb, film)| {
                    scope.spawn(move || resolve(screening, film).map(|(_, clip)| (*tmdb, clip)))
                })
                .collect();
            results.extend(
                probes
                    .into_iter()
                    .filter_map(|job| job.join().ok().flatten()),
            );
        });
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(vec![]);
    }
    if results.is_empty() {
        return Err(if screening.verification_required.load(Ordering::Relaxed) {
            "No playable trailer found after trying alternatives. YouTube requested sign-in."
        } else if tried == 0 {
            "No suitable regional trailers for this screening."
        } else {
            "No suitable trailers were available. Starting the film."
        }
        .into());
    }
    if let Ok(mut history) = RECENT.lock() {
        history.retain(|(feature, _)| *feature != id);
        while history.len() >= 64 {
            history.pop_front();
        }
        history.push_back((id, results.iter().map(|(tmdb, _)| *tmdb).collect()));
    }
    Ok(results.into_iter().map(|(_, trailer)| trailer).collect())
}
