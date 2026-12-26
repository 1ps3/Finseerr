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

#[allow(clippy::too_many_arguments)]
pub(crate) fn movie_trailer(
    client: Option<&Seerr>,
    tmdb: Option<u64>,
    title: &str,
    year: Option<i32>,
    region: &str,
    cancel: &AtomicBool,
    sources: &Sources,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err("No trailer details are available for this movie.".into());
    }
    let Some(tmdb_id) = tmdb.filter(|&id| id > 0) else {
        return Err("No verified TMDB identifier is available for this movie’s trailer.".into());
    };
    let mut film = Film {
        tmdb: tmdb_id,
        title: trimmed.to_owned(),
        release: Day::parse(&format!(
            "{:04}-01-01",
            year.unwrap_or(2024).clamp(1880, 9998)
        ))
        .unwrap_or_else(|| Day::parse("2024-01-01").unwrap()),
        cuts: Vec::new(),
    };
    if let (Some(client), Some(id)) = (client, tmdb.filter(|&id| id > 0))
        && let Ok(raw) = client.cinema_movie(id)
    {
        if let Some(name) = raw["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            film.title = name.to_owned();
        }
        if let Some(day) = dates::theatrical(&raw, region)
            .or_else(|| raw["releaseDate"].as_str().and_then(Day::parse))
        {
            film.release = day;
        }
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
                || !seen.insert((site, key))
            {
                continue;
            }
            film.cuts.push(Cut {
                site,
                key: key.to_owned(),
                name: name.to_owned(),
                advertised_height: video["size"].as_u64().unwrap_or_default(),
            });
        }
        let year_str = film.release.year.to_string();
        film.cuts.sort_by_key(|c| {
            (
                c.site == Site::Youtube,
                Reverse(reel::cut_rank(c, &year_str)),
            )
        });
    }
    let screening = Screening {
        verification_required: Arc::default(),
        region,
        // Single-movie trailer playback on a movie's info page accepts modern
        // official uploads as well as contemporary cuts.
        opening: Day::parse("9998-12-31").unwrap(),
        until: Day::parse("9998-12-31").unwrap(),
        deadline: Instant::now() + Duration::from_secs(60),
        cancel,
    };
    if let Some((_, clip)) = resolver::resolve(sources, &screening, &film, false) {
        if !cancel.load(Ordering::Relaxed) {
            emit(clip);
        }
        Ok(())
    } else if cancel.load(Ordering::Relaxed) {
        Ok(())
    } else if screening.verification_required.load(Ordering::Relaxed) {
        Err("YouTube blocked trailer requests and no other trailer source was available.".into())
    } else {
        Err(format!("No playable trailer was found for {}.", film.title))
    }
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
    // Lazily scan up to 4 pages of Discover results so larger trailer counts
    // and YouTube challenges still have enough regional candidates.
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
    let mut seen_ids = HashSet::from([id]);
    let mut results = Vec::new();
    let mut used_keys = HashSet::new();
    let mut tried = 0;
    let max_pages: u32 = if count > 1 { 4 } else { 2 };
    for page in 1..=max_pages {
        if screening.stopped() || results.len() >= count {
            break;
        }
        let query = Query {
            page,
            from: opening.offset(-60).iso(),
            until: until.iso(),
            sort: "popularity.desc".into(),
            ..Default::default()
        };
        let batch = match client.discover(Feed::Movies, &query) {
            Ok(batch) => batch,
            Err(err) if page == 1 => return Err(err),
            Err(_) => break,
        };
        let mut pool: Vec<_> = batch
            .items
            .iter()
            .map(|item| item.credit.tmdb)
            .filter(|other| seen_ids.insert(*other))
            .collect();
        rotate(&mut pool, &previous);
        fill_into(
            client,
            &mut screening,
            pool.into_iter(),
            count,
            false,
            &mut results,
            &mut used_keys,
            &mut tried,
            &resolve,
            emit,
        );
        if !batch.more {
            break;
        }
    }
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
    fill_into(
        client,
        screening,
        ids,
        count,
        reel,
        &mut results,
        &mut used_keys,
        &mut tried,
        &resolve,
        emit,
    );
    (results, tried)
}

#[allow(clippy::too_many_arguments)]
fn fill_into(
    client: &Seerr,
    screening: &mut Screening<'_>,
    ids: impl Iterator<Item = u64>,
    count: usize,
    reel: bool,
    results: &mut Vec<u64>,
    used_keys: &mut HashSet<(Site, String)>,
    tried: &mut usize,
    resolve: &impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)>,
    emit: &mut dyn FnMut(Trailer),
) {
    let normal_budget = (count + 3).max(count.saturating_mul(3).saturating_sub(2));
    for tmdb in ids {
        // Once YouTube is disabled, keep looking for independent sources
        // within the existing candidate pool and time limit.
        let blocked = screening.verification_required.load(Ordering::Acquire);
        if screening.stopped() || results.len() >= count || (!blocked && *tried >= normal_budget) {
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
        *tried += 1;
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
}
