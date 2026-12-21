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
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod apple;
mod dates;
mod diagnostics;
mod queue;
use crate::jellyfin::Server;
pub(crate) use diagnostics::{Diagnostics, Failure};
pub(crate) use queue::{Next, Queue};
mod helper;
mod reel;
pub(crate) use reel::year_reel;
mod resolver;

mod selection;
pub(crate) use selection::unwanted;
#[cfg(test)]
mod tests;

use dates::Day;

#[derive(Clone)]
pub struct Trailer {
    pub title: String,
    pub(crate) media: Media,
    retry: Option<Arc<resolver::Retry>>,
}

#[derive(Clone)]
pub(crate) enum Media {
    Jellyfin(crate::jellyfin::LocalTrailer),
    Files {
        video: PathBuf,
        audio: Option<PathBuf>,
    },
    Public {
        url: String,
        audio: Option<String>,
        headers: Vec<(String, String)>,
    },
}

impl Trailer {
    pub(crate) fn new(title: String, media: Media) -> Self {
        Self {
            title,
            media,
            retry: None,
        }
    }

    pub(crate) fn can_retry(&self) -> bool {
        self.retry.is_some()
    }

    pub(crate) fn invalidate(&self) {
        if let Media::Files { video, audio } = &self.media {
            for path in std::iter::once(video).chain(audio) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    #[cfg(test)]
    pub fn fixture(title: &str) -> Self {
        Self::new(
            title.into(),
            Media::Public {
                url: "https://example.invalid/video".into(),
                audio: None,
                headers: vec![],
            },
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Site {
    Youtube,
    Vimeo,
}

#[derive(Clone)]
struct Cut {
    site: Site,
    key: String,
    name: String,
    advertised_height: u64,
}

#[derive(Clone)]
struct Film {
    tmdb: u64,
    title: String,
    release: Day,
    cuts: Vec<Cut>,
}

#[derive(Clone)]
struct Screening<'a> {
    verification_required: Arc<AtomicBool>,
    region: &'a str,
    opening: Day,
    until: Day,
    deadline: Instant,
    cancel: &'a AtomicBool,
}

impl Screening<'_> {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }

    fn candidate(&self, raw: &Value) -> Option<Film> {
        self.film(raw, false)
    }

    fn film(&self, raw: &Value, reel: bool) -> Option<Film> {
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
            let Some(site) = selection::site(video["site"].as_str(), key) else {
                continue;
            };
            if video["type"] != "Trailer"
                || selection::unwanted(name, "")
                || reel::reissue_cut(name, title, release.year)
                || !seen.insert((site, key))
            {
                continue;
            }
            cuts.push(Cut {
                site,
                key: key.to_owned(),
                name: name.to_owned(),
                advertised_height: video["size"].as_u64().unwrap_or_default(),
            });
        }
        let year = release.year.to_string();
        cuts.sort_by_key(|c| {
            let mut rank = reel::cut_rank(c, &year);
            if !reel {
                rank.1 = false;
                rank.3 = false;
            }
            (c.site == Site::Youtube, Reverse(rank))
        });
        let mut per_site = [0; 2];
        cuts.retain(|c| {
            per_site[c.site as usize] += 1;
            per_site[c.site as usize] <= 2
        });
        Some(Film {
            tmdb: raw["id"].as_u64().filter(|id| *id > 0)?,
            title: title.to_owned(),
            release,
            cuts,
        })
    }
}

pub(crate) struct Sources {
    pub servers: Vec<Server>,
    pub diagnostics: Diagnostics,
}

pub(crate) fn programme(
    client: &Seerr,
    movie: &Movie,
    region: &str,
    count: usize,
    cancel: &AtomicBool,
    sources: &Sources,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    if count == 0 || cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let id = movie
        .tmdb()
        .filter(|_| !movie.series)
        .ok_or("No regional trailer data for this film.")?;
    select(
        client,
        id,
        region,
        count.min(8),
        cancel,
        |screening, film| resolver::resolve(sources, screening, film, false),
        emit,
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
    resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)>,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(75);
    let feature = client.cinema_movie(id)?;
    let opening = dates::theatrical(&feature, region)
        .ok_or("No original theatrical date for the selected region.")?;
    let until = opening.offset(120);
    let mut screening = Screening {
        verification_required: Arc::default(),
        region,
        opening,
        until,
        deadline,
        cancel,
    };
    if screening.stopped() {
        return Ok(());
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
    let (results, tried) = fill(
        client,
        &mut screening,
        pool.into_iter().take(16),
        count,
        false,
        resolve,
        emit,
    );
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    if results.is_empty() {
        return Err(if screening.verification_required.load(Ordering::Relaxed) {
            "YouTube blocked trailer requests. No other trailer was available. Starting the film."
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
        history.push_back((id, results));
    }
    Ok(())
}

// Bound time to the next playable cut, excluding time spent waiting for
// playback to consume the previous one. Never race uploads or candidates.
fn fill(
    client: &Seerr,
    screening: &mut Screening<'_>,
    ids: impl Iterator<Item = u64>,
    count: usize,
    reel: bool,
    resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)>,
    emit: &mut dyn FnMut(Trailer),
) -> (Vec<u64>, usize) {
    let mut results = Vec::new();
    let mut used_keys = HashSet::new();
    let mut tried = 0;
    for tmdb in ids {
        // Once YouTube is disabled, keep looking for independent sources
        // within the existing candidate pool and time limit.
        let blocked = screening.verification_required.load(Ordering::Acquire);
        if screening.stopped() || results.len() >= count || (!blocked && tried >= count + 3) {
            break;
        }
        let Ok(meta) = client.cinema_movie(tmdb) else {
            continue;
        };
        let Some(mut film) = (if reel {
            reel::candidate(screening, &meta)
        } else {
            screening.candidate(&meta)
        }) else {
            continue;
        };
        let had_cuts = !film.cuts.is_empty();
        film.cuts
            .retain(|cut| used_keys.insert((cut.site, cut.key.clone())));
        // Shared video links don't rule out a distinct Jellyfin or Apple
        // trailer. With YouTube disabled this cannot trigger a new search.
        if !blocked && had_cuts && film.cuts.is_empty() {
            continue;
        }
        tried += 1;
        if screening.stopped() {
            break;
        }
        let result = if reel {
            // Upload timing is relative to the film itself in Time Machine.
            let cut_window = Screening {
                opening: film.release,
                ..screening.clone()
            };
            resolve(&cut_window, &film)
        } else {
            resolve(screening, &film)
        };
        if let Some(((tier, _), clip)) = result
            && (!reel || tier >= 2)
            && !screening.cancel.load(Ordering::Relaxed)
        {
            emit(clip);
            results.push(tmdb);
            screening.deadline = Instant::now() + Duration::from_secs(75);
        }
    }
    (results, tried)
}
