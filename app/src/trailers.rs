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
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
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

/// The most trailers any programme or reel prefetches.
const MAX_CLIPS: usize = 8;
/// Films resolved and downloaded at the same time.
const MAX_WORKERS: usize = 3;
/// Candidate metadata lookups fetched concurrently per Seerr batch.
const META_BATCH_SIZE: usize = 8;
/// Longest wait for the next playable cut before giving up on the rest.
const CLIP_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Clone)]
pub struct Trailer {
    pub title: String,
    /// The film being advertised, never the feature about to play.
    pub tmdb: Option<u64>,
    pub year: Option<i32>,
    /// TMDB poster path (e.g. `"/abc123.jpg"`) when known from Seerr.
    pub poster: Option<String>,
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
            tmdb: None,
            year: None,
            poster: None,
            media,
            retry: None,
        }
    }

    pub(crate) fn with_metadata(
        title: String,
        tmdb: Option<u64>,
        year: Option<i32>,
        poster: Option<String>,
        media: Media,
    ) -> Self {
        Self {
            tmdb,
            year,
            poster,
            ..Self::new(title, media)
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
    poster: Option<String>,
    cuts: Vec<Cut>,
}

impl Film {
    fn trailer(&self, media: Media) -> Trailer {
        Trailer::with_metadata(
            self.title.clone(),
            Some(self.tmdb),
            Some(self.release.year),
            self.poster.clone(),
            media,
        )
    }
}

/// Time left to find the next playable cut. Shared by every worker of a
/// programme, so one success gives the clips still in flight more time too.
#[derive(Clone)]
struct Deadline(Arc<Mutex<Instant>>);

impl From<Instant> for Deadline {
    fn from(at: Instant) -> Self {
        Self(Arc::new(Mutex::new(at)))
    }
}

impl Deadline {
    fn after(wait: Duration) -> Self {
        (Instant::now() + wait).into()
    }

    fn passed(&self) -> bool {
        self.0.lock().map_or(true, |at| Instant::now() >= *at)
    }

    fn extend(&self) {
        if let Ok(mut at) = self.0.lock() {
            *at = Instant::now() + CLIP_TIMEOUT;
        }
    }
}

#[derive(Clone)]
struct Screening<'a> {
    verification_required: Arc<AtomicBool>,
    region: &'a str,
    opening: Day,
    until: Day,
    deadline: Deadline,
    cancel: &'a AtomicBool,
}

impl Screening<'_> {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.deadline.passed()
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
            poster: raw["posterPath"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            cuts,
        })
    }
}

pub(crate) struct Sources {
    pub servers: Vec<(Server, Option<Arc<crate::jellyfin::DiscoveryIndex>>)>,
    pub diagnostics: Diagnostics,
    warmed: std::sync::Once,
}

impl Sources {
    pub(crate) fn new(
        servers: Vec<(Server, Option<Arc<crate::jellyfin::DiscoveryIndex>>)>,
        diagnostics: Diagnostics,
    ) -> Self {
        Self {
            servers,
            diagnostics,
            warmed: std::sync::Once::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self::new(Vec::new(), Diagnostics::default())
    }

    pub(crate) fn warm_pending_indexes(&self, cancel: &AtomicBool) {
        self.warmed.call_once(|| {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let pending: Vec<_> = self
                .servers
                .iter()
                .filter_map(|(server, index)| {
                    let index = index.as_ref()?;
                    index.is_pending().then_some((server, index))
                })
                .collect();
            if pending.is_empty() {
                return;
            }
            if pending.len() == 1 {
                let (server, index) = pending[0];
                let _ = server.warm_discovery_index_if_pending(index, Duration::from_secs(3));
                return;
            }
            std::thread::scope(|scope| {
                for (server, index) in pending {
                    scope.spawn(move || {
                        if !cancel.load(Ordering::Relaxed) {
                            let _ = server
                                .warm_discovery_index_if_pending(index, Duration::from_secs(3));
                        }
                    });
                }
            });
        });
    }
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
    let mut dated = year.is_some();
    let mut film = Film {
        tmdb: tmdb_id,
        title: trimmed.to_owned(),
        release: Day::parse(&format!(
            "{:04}-01-01",
            year.unwrap_or(2024).clamp(1880, 9998)
        ))
        .unwrap_or_else(|| Day::parse("2024-01-01").unwrap()),
        poster: None,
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
        if let Some(path) = raw["posterPath"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            film.poster = Some(path.to_owned());
        }
        if let Some(day) = dates::theatrical(&raw, region)
            .or_else(|| raw["releaseDate"].as_str().and_then(Day::parse))
        {
            film.release = day;
            dated = true;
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
        deadline: Deadline::after(Duration::from_secs(60)),
        cancel,
    };
    // Playback starts straight away, so warming the stream first only adds delay.
    if let Some((_, mut clip)) = resolver::resolve(sources, &screening, &film, false) {
        // The placeholder release date is only for ranking cuts.
        clip.year = clip.year.filter(|_| dated);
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

#[cfg(test)]
pub(crate) fn programme(
    client: &Seerr,
    movie: &Movie,
    region: &str,
    count: usize,
    cancel: &AtomicBool,
    sources: &Sources,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    programme_seeded(client, movie, region, count, None, cancel, sources, emit)
}

/// With a seed, everyone in a Watch Together group tries the same films in the
/// same order. Personal trailer history is neither read nor updated.
#[allow(clippy::too_many_arguments)]
pub(crate) fn programme_seeded(
    client: &Seerr,
    movie: &Movie,
    region: &str,
    count: usize,
    seed: Option<u64>,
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
        count.min(MAX_CLIPS),
        seed,
        cancel,
        |screening, film| resolver::prefetch(sources, screening, film, false),
        emit,
    )
}

// Retain only the last programme's public IDs for each feature in this process.
static RECENT: Mutex<VecDeque<(u64, Vec<u64>)>> = Mutex::new(VecDeque::new());

/// SplitMix64 finalizer. Its output is part of the Watch Together contract:
/// changing it gives groups on different app versions different programmes.
fn shuffle_key(seed: u64, id: u64) -> u64 {
    let mut z = seed ^ id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn rotate(ids: &mut [u64], previous: &[u64], seed: Option<u64>) {
    if let Some(seed) = seed {
        ids.sort_by_key(|id| (shuffle_key(seed, *id), *id));
    } else {
        ids.sort_by_cached_key(|id| (previous.contains(id), uuid::Uuid::new_v4()));
    }
}

#[allow(clippy::too_many_arguments)]
fn select(
    client: &Seerr,
    id: u64,
    region: &str,
    count: usize,
    seed: Option<u64>,
    cancel: &AtomicBool,
    resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)> + Sync,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    let deadline = Deadline::after(CLIP_TIMEOUT);
    let feature = client.cinema_movie(id)?;
    let opening = dates::theatrical(&feature, region)
        .ok_or("No original theatrical date for the selected region.")?;
    let until = opening.offset(120);
    let screening = Screening {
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
    let previous = seed
        .is_none()
        .then(|| RECENT.lock().ok())
        .flatten()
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
        rotate(&mut pool, &previous, seed);
        fill_into(
            client,
            &screening,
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
    if seed.is_none()
        && let Ok(mut history) = RECENT.lock()
    {
        history.retain(|(feature, _)| *feature != id);
        while history.len() >= 64 {
            history.pop_front();
        }
        history.push_back((id, results));
    }
    Ok(())
}

fn fill(
    client: &Seerr,
    screening: &Screening<'_>,
    ids: impl Iterator<Item = u64>,
    count: usize,
    reel: bool,
    resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)> + Sync,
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

enum Slot {
    Running,
    Ready(Trailer),
    Empty,
}

/// Reports back even if its worker panics, so the programme never waits on it.
struct Job {
    index: usize,
    clip: Option<Trailer>,
    done: mpsc::Sender<(usize, Option<Trailer>)>,
}

impl Job {
    fn finish(mut self, clip: Option<Trailer>) {
        self.clip = clip;
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let _ = self.done.send((self.index, self.clip.take()));
    }
}

/// Films being prefetched, held in candidate order until everything before
/// them has settled.
#[derive(Default)]
struct Flight {
    slots: VecDeque<(u64, Slot)>,
    launched: usize,
    running: usize,
}

impl Flight {
    fn launch(&mut self, tmdb: u64) -> usize {
        self.slots.push_back((tmdb, Slot::Running));
        self.running += 1;
        self.launched += 1;
        self.launched - 1
    }

    fn land(&mut self, (index, clip): (usize, Option<Trailer>)) {
        let first = self.launched - self.slots.len();
        self.slots[index - first].1 = clip.map_or(Slot::Empty, Slot::Ready);
        self.running -= 1;
    }

    /// Emit every settled clip at the front, in candidate order.
    fn flush(
        &mut self,
        cancel: &AtomicBool,
        results: &mut Vec<u64>,
        emit: &mut dyn FnMut(Trailer),
    ) {
        while let Some((tmdb, slot)) = self
            .slots
            .pop_front_if(|(_, slot)| !matches!(slot, Slot::Running))
        {
            if let Slot::Ready(clip) = slot
                && !cancel.load(Ordering::Relaxed)
            {
                emit(clip);
                results.push(tmdb);
            }
        }
    }

    /// Clips that are ready or could still become ready.
    fn claimed(&self) -> usize {
        self.slots
            .iter()
            .filter(|(_, slot)| !matches!(slot, Slot::Empty))
            .count()
    }
}

fn fetch_candidate_batch(
    client: &Seerr,
    screening: &Screening<'_>,
    batch: &[u64],
    reel: bool,
) -> Vec<(u64, Option<Film>)> {
    let parse = |tmdb: u64| -> (u64, Option<Film>) {
        if screening.stopped() {
            return (tmdb, None);
        }
        let Ok(meta) = client.cinema_movie(tmdb) else {
            return (tmdb, None);
        };
        let film = if reel {
            reel::candidate(screening, &meta)
        } else {
            screening.candidate(&meta)
        };
        (tmdb, film)
    };
    if batch.len() <= 1 {
        return batch.iter().copied().map(parse).collect();
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = batch
            .iter()
            .copied()
            .map(|tmdb| scope.spawn(move || parse(tmdb)))
            .collect();
        handles
            .into_iter()
            .zip(batch.iter().copied())
            .map(|(handle, tmdb)| handle.join().unwrap_or((tmdb, None)))
            .collect()
    })
}

// Candidates are fetched in bounded parallel metadata batches (preserving input
// order) and admitted one at a time, then resolved in parallel. A film only
// starts if there is still an unclaimed place for it, so no finished download
// is discarded and the programme is the same one a sequential search would
// pick, whichever worker happens to finish first.
#[allow(clippy::too_many_arguments)]
fn fill_into(
    client: &Seerr,
    screening: &Screening<'_>,
    mut ids: impl Iterator<Item = u64>,
    count: usize,
    reel: bool,
    results: &mut Vec<u64>,
    used_keys: &mut HashSet<(Site, String)>,
    tried: &mut usize,
    resolve: &(impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)> + Sync),
    emit: &mut dyn FnMut(Trailer),
) {
    let normal_budget = (count + 3).max(count.saturating_mul(3).saturating_sub(2));
    let blocked = || screening.verification_required.load(Ordering::Acquire);
    let (done, landed) = mpsc::channel();
    let mut prefetched: VecDeque<(u64, Option<Film>)> = VecDeque::new();
    std::thread::scope(|scope| {
        let mut flight = Flight::default();
        loop {
            loop {
                landed.try_iter().for_each(|clip| flight.land(clip));
                flight.flush(screening.cancel, results, emit);
                // Once YouTube is disabled, keep looking for independent sources
                // within the existing candidate pool and time limit. A worker
                // still running may yet report that, so let it finish first.
                let full = flight.running >= MAX_WORKERS
                    || results.len() + flight.claimed() >= count
                    || (!blocked() && *tried >= normal_budget);
                if !full || flight.running == 0 || screening.stopped() {
                    break;
                }
                if let Ok(clip) = landed.recv() {
                    flight.land(clip);
                }
            }
            if screening.stopped()
                || results.len() >= count
                || (!blocked() && *tried >= normal_budget)
            {
                break;
            }
            if prefetched.is_empty() {
                let batch: Vec<u64> = ids.by_ref().take(META_BATCH_SIZE).collect();
                if batch.is_empty() {
                    break;
                }
                prefetched.extend(fetch_candidate_batch(client, screening, &batch, reel));
                if screening.stopped() {
                    break;
                }
            }
            let Some((tmdb, Some(mut film))) = prefetched.pop_front() else {
                continue;
            };
            let had_cuts = !film.cuts.is_empty();
            film.cuts
                .retain(|cut| used_keys.insert((cut.site, cut.key.clone())));
            // Shared video links don't rule out a distinct Jellyfin or Apple
            // trailer. With YouTube disabled this cannot trigger a new search.
            if had_cuts && film.cuts.is_empty() {
                while flight.running > 0
                    && !blocked()
                    && let Ok(clip) = landed.recv()
                {
                    flight.land(clip);
                }
                if !blocked() {
                    continue;
                }
            }
            *tried += 1;
            if screening.stopped() {
                break;
            }
            let job = Job {
                index: flight.launch(tmdb),
                clip: None,
                done: done.clone(),
            };
            scope.spawn(move || {
                // Upload timing is relative to the film itself in Time Machine.
                let window = Screening {
                    opening: if reel {
                        film.release
                    } else {
                        screening.opening
                    },
                    ..screening.clone()
                };
                let clip = resolve(&window, &film)
                    .filter(|((tier, _), _)| !reel || *tier >= 2)
                    .map(|(_, clip)| clip);
                if clip.is_some() {
                    screening.deadline.extend();
                }
                job.finish(clip);
            });
        }
        while flight.running > 0
            && let Ok(clip) = landed.recv()
        {
            flight.land(clip);
            flight.flush(screening.cancel, results, emit);
        }
        flight.flush(screening.cancel, results, emit);
    });
}
