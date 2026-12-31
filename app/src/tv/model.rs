//! Pure TV season/episode domain logic, ordering, resume selection, spoiler rules
//! and next-episode resolution. Kept UI-free so every rule is unit-testable.
use crate::jellyfin::{Movie, Season};
use std::collections::{HashMap, HashSet};

/// Local owned representation of a Jellyfin season so `tv` does not depend on
/// extra trait derives beyond `jellyfin::Season`'s public fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SeasonEntry {
    pub id: String,
    pub name: String,
    pub number: u32,
    pub played: bool,
    pub unplayed_count: Option<u32>,
}

impl From<Season> for SeasonEntry {
    fn from(season: Season) -> Self {
        Self {
            id: season.id,
            name: season.name,
            number: season.number,
            played: season.played,
            unplayed_count: season.unplayed_count,
        }
    }
}

/// Account-scoped artwork keys for the currently open series.
#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub(super) enum ArtKey {
    SeriesPoster(String),
    SeriesBackdrop(String, &'static str),
    EpisodeThumb(String),
}

/// Reference to a chosen episode inside the active series's loaded seasons.
#[derive(Clone, Copy)]
pub(super) struct EpisodeRef<'a> {
    pub season_id: &'a str,
    pub season: &'a SeasonEntry,
    pub index: usize,
    pub episode: &'a Movie,
}

/// Deduplicate seasons by ID, drop blank IDs (required by `HikSelect::replace_items`),
/// and order regular seasons (`number > 0`) ascending with Specials (`number == 0`) last.
pub(super) fn sort_seasons(seasons: Vec<Season>) -> Vec<SeasonEntry> {
    let mut seen = HashSet::with_capacity(seasons.len());
    let mut entries: Vec<(usize, SeasonEntry)> = seasons
        .into_iter()
        .map(SeasonEntry::from)
        .filter(|s| {
            let id = s.id.trim();
            !id.is_empty() && seen.insert(id.to_owned())
        })
        .enumerate()
        .collect();
    entries.sort_by_key(|(original, season)| (season.number == 0, season.number, *original));
    entries.into_iter().map(|(_, season)| season).collect()
}

/// Deduplicate episodes by ID and sort numbered episodes ascending while keeping
/// unnumbered items at the end in Jellyfin's original order.
pub(super) fn sort_episodes(episodes: Vec<Movie>) -> Vec<Movie> {
    let mut seen = HashSet::with_capacity(episodes.len());
    let mut indexed: Vec<(usize, Movie)> = episodes
        .into_iter()
        .filter(|ep| !ep.id.trim().is_empty() && seen.insert(ep.id.clone()))
        .enumerate()
        .collect();
    indexed.sort_by_key(|(original, ep)| {
        (
            ep.episode_number.is_none(),
            ep.episode_number.unwrap_or(u32::MAX),
            *original,
        )
    });
    indexed.into_iter().map(|(_, ep)| ep).collect()
}

/// Human-friendly season label with a clean fallback when Jellyfin omits `Name`.
pub(super) fn season_label(season: &SeasonEntry) -> String {
    let trimmed = season.name.trim();
    if !trimmed.is_empty() {
        trimmed.to_owned()
    } else if season.number == 0 {
        "Specials".into()
    } else {
        format!("Season {}", season.number)
    }
}

/// Short visible episode code badge (always visible, even when unwatched).
pub(super) fn short_episode_badge(season: Option<&SeasonEntry>, ep: &Movie) -> String {
    let is_special = ep
        .season_number
        .or_else(|| season.map(|s| s.number))
        .is_some_and(|n| n == 0);
    match (is_special, ep.episode_number) {
        (true, Some(n)) => format!("SP{n:02}"),
        (true, None) => "Special".into(),
        (false, Some(n)) => format!("E{n:02}"),
        (false, None) => "Episode".into(),
    }
}

/// Compact `S1 · E3` / `Special 2` episode code for Hero CTAs and accessibility labels.
pub(super) fn episode_code(season: Option<&SeasonEntry>, ep: &Movie) -> String {
    let season_num = ep.season_number.or_else(|| season.map(|s| s.number));
    match (season_num, ep.episode_number) {
        (Some(0), Some(e)) => format!("Special {e}"),
        (Some(0), None) => "Special".into(),
        (Some(s), Some(e)) => format!("S{s} · E{e}"),
        (None, Some(e)) => format!("Episode {e}"),
        (Some(s), None) => format!("Season {s}"),
        (None, None) => "Episode".into(),
    }
}

/// Safe non-empty episode display title.
pub(super) fn episode_title(ep: &Movie) -> &str {
    let trimmed = ep.title.trim();
    if trimmed.is_empty() {
        "Untitled episode"
    } else {
        trimmed
    }
}

/// Unwatched episodes hide summary and thumbnail until explicitly revealed.
pub(super) fn is_spoiler_hidden(ep: &Movie, revealed: &HashSet<String>) -> bool {
    !ep.played && !revealed.contains(&ep.id)
}

/// Normalized watch percentage `(0..100)` when the episode is actively in progress.
pub(super) fn episode_progress_percent(ep: &Movie) -> Option<f64> {
    crate::artwork::progress(ep.resume, ep.duration)
}

/// Count `(watched, total)` episodes in a season.
pub(super) fn season_watch_counts(episodes: &[Movie]) -> (usize, usize) {
    let watched = episodes.iter().filter(|ep| ep.played).count();
    (watched, episodes.len())
}

/// True when Jellyfin's season-level `UserData` already proves a regular season
/// has no unwatched episodes, allowing initial load to skip fetching its episodes
/// during auto-advance.
pub(super) fn season_known_watched(season: &SeasonEntry) -> bool {
    season.number > 0
        && match season.unplayed_count {
            Some(0) => true,
            Some(_) => false,
            None => season.played,
        }
}

/// True when a regular season is completely finished with no active rewatch resume,
/// signaling that initial series load should inspect the next regular season.
pub(super) fn should_auto_advance_season(episodes: &[Movie]) -> bool {
    !episodes.is_empty() && episodes.iter().all(|ep| ep.played && ep.resume <= 0.0)
}

/// Pick the best episode within a single season, strongly preferring episode resume:
/// 1. In-progress unwatched (`!played && resume > 0`) — newest `last_played`, then latest index.
/// 2. In-progress rewatch (`played && resume > 0`) — newest `last_played`, then latest index.
/// 3. Next unwatched (`!played`) after the highest watched episode; else first unwatched.
/// 4. First episode (rewatch fallback when all episodes are watched).
pub(super) fn pick_preferred_episode(episodes: &[Movie]) -> Option<usize> {
    if episodes.is_empty() {
        return None;
    }
    let best_in_progress = |only_unwatched: bool| -> Option<usize> {
        episodes
            .iter()
            .enumerate()
            .filter(|(_, ep)| ep.resume > 0.0 && (!only_unwatched || !ep.played))
            .max_by(|(idx_a, a), (idx_b, b)| {
                a.local_playback
                    .cmp(&b.local_playback)
                    .then_with(|| a.last_played.cmp(&b.last_played))
                    .then_with(|| idx_a.cmp(idx_b))
            })
            .map(|(idx, _)| idx)
    };
    if let Some(idx) = best_in_progress(true) {
        return Some(idx);
    }
    if let Some(idx) = best_in_progress(false) {
        return Some(idx);
    }
    if let Some(last_played_idx) = episodes.iter().rposition(|ep| ep.played)
        && let Some(rel) = episodes[last_played_idx + 1..]
            .iter()
            .position(|ep| !ep.played)
    {
        return Some(last_played_idx + 1 + rel);
    }
    episodes.iter().position(|ep| !ep.played).or(Some(0))
}

/// Pick the Hero primary CTA episode across loaded seasons, preferring any active
/// episode resume first, then the selected season's preferred episode.
pub(super) fn pick_series_cta<'a>(
    seasons: &'a [SeasonEntry],
    episodes_by_season: &'a HashMap<String, Vec<Movie>>,
    selected_season: Option<&str>,
) -> Option<EpisodeRef<'a>> {
    // 1. Prefer any in-progress unwatched episode across loaded seasons (newest first).
    let find_resume = |only_unwatched: bool| -> Option<EpisodeRef<'a>> {
        seasons
            .iter()
            .enumerate()
            .filter_map(|(s_idx, season)| {
                let eps = episodes_by_season.get(&season.id)?;
                eps.iter()
                    .enumerate()
                    .filter(|(_, ep)| ep.resume > 0.0 && (!only_unwatched || !ep.played))
                    .map(move |(ep_idx, ep)| (s_idx, season, ep_idx, ep))
                    .max_by(|(_, _, ia, a), (_, _, ib, b)| {
                        a.local_playback
                            .cmp(&b.local_playback)
                            .then_with(|| a.last_played.cmp(&b.last_played))
                            .then_with(|| ia.cmp(ib))
                    })
            })
            .max_by(|(sa, _, ia, a), (sb, _, ib, b)| {
                a.local_playback
                    .cmp(&b.local_playback)
                    .then_with(|| a.last_played.cmp(&b.last_played))
                    .then_with(|| sa.cmp(sb))
                    .then_with(|| ia.cmp(ib))
            })
            .map(|(_, season, index, episode)| EpisodeRef {
                season_id: &season.id,
                season,
                index,
                episode,
            })
    };
    if let Some(found) = find_resume(true) {
        return Some(found);
    }
    if let Some(found) = find_resume(false) {
        return Some(found);
    }

    // 2. Otherwise prefer the currently selected season's best next episode.
    if let Some(selected_id) = selected_season
        && let Some(season) = seasons.iter().find(|s| s.id == selected_id)
        && let Some(eps) = episodes_by_season.get(&season.id)
        && let Some(index) = pick_preferred_episode(eps)
    {
        return Some(EpisodeRef {
            season_id: &season.id,
            season,
            index,
            episode: &eps[index],
        });
    }

    // 3. Fallback to the first loaded season with episodes.
    for season in seasons {
        if let Some(eps) = episodes_by_season.get(&season.id)
            && let Some(index) = pick_preferred_episode(eps)
        {
            return Some(EpisodeRef {
                season_id: &season.id,
                season,
                index,
                episode: &eps[index],
            });
        }
    }
    None
}

/// Resolve the next episode for autoplay, strictly scoped to `server_account`.
/// Advances within the current season first, and across regular seasons (`number > 0`)
/// when the next regular season is already cached (never jumping automatically into Specials).
pub(super) fn next_episode(
    server_account: &str,
    active_account: &str,
    seasons: &[SeasonEntry],
    episodes_by_season: &HashMap<String, Vec<Movie>>,
    item_id: &str,
) -> Option<Movie> {
    if server_account.is_empty() || item_id.is_empty() || server_account != active_account {
        return None;
    }
    let (season_idx, ep_idx) = seasons.iter().enumerate().find_map(|(si, season)| {
        let eps = episodes_by_season.get(&season.id)?;
        let ei = eps.iter().position(|ep| ep.id == item_id)?;
        Some((si, ei))
    })?;
    let current_season = &seasons[season_idx];
    let current_eps = episodes_by_season.get(&current_season.id)?;
    if let Some(next) = current_eps.get(ep_idx + 1) {
        return (next.account() == server_account).then(|| next.clone());
    }
    // Cross-season continuation applies only between regular numbered seasons.
    if current_season.number == 0 {
        return None;
    }
    for next_season in &seasons[season_idx + 1..] {
        if next_season.number == 0 {
            continue;
        }
        let Some(eps) = episodes_by_season.get(&next_season.id) else {
            // Never skip over an unloaded season into a later season.
            return None;
        };
        if let Some(first) = eps.first() {
            return (first.account() == server_account).then(|| first.clone());
        }
    }
    None
}

/// Find the ID of the immediately following regular season for background prefetch.
pub(super) fn next_regular_season_id(
    seasons: &[SeasonEntry],
    current_season_id: &str,
) -> Option<String> {
    let current_idx = seasons.iter().position(|s| s.id == current_season_id)?;
    if seasons[current_idx].number == 0 {
        return None;
    }
    seasons[current_idx + 1..]
        .iter()
        .find(|s| s.number > 0)
        .map(|s| s.id.clone())
}

/// Apply a local playback update (pause, stop, or natural completion) to cached episodes
/// so progress bars and watched state reflect immediately on return from Player.
pub(super) fn apply_playback_update(
    episodes_by_season: &mut HashMap<String, Vec<Movie>>,
    item_id: &str,
    position: f64,
    ended: bool,
) -> bool {
    let mut updated = false;
    for eps in episodes_by_season.values_mut() {
        for ep in eps.iter_mut() {
            if ep.id != item_id {
                continue;
            }
            ep.local_playback = Some(std::time::Instant::now());
            if ended {
                ep.resume = 0.0;
                ep.played = true;
            } else if position.is_finite()
                && position > 0.0
                && (ep.duration <= 0.0 || position < ep.duration)
            {
                ep.resume = position;
            } else {
                ep.resume = 0.0;
            }
            updated = true;
        }
    }
    updated
}

pub(super) fn merge_local_playback(current: &[Movie], incoming: &mut [Movie]) {
    let recent: HashMap<_, _> = current
        .iter()
        .filter(|ep| ep.local_playback.is_some())
        .map(|ep| (ep.id.as_str(), ep))
        .collect();
    for ep in incoming {
        if let Some(old) = recent.get(ep.id.as_str())
            && old.account() == ep.account()
        {
            ep.local_playback = old.local_playback;
            ep.played = old.played;
            ep.resume = old.resume;
        }
    }
}

/// Format an ISO date (`YYYY-MM-DD`) cleanly for episode metadata, with year fallback.
pub(super) fn format_air_date(value: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = value.trim().split('-');
    let year = parts.next().unwrap_or_default();
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    if let (Some(month), Some(day)) = (parts.next(), parts.next())
        && let Ok(m @ 1..=12) = month.parse::<usize>()
        && let Ok(d @ 1..=31) = day.parse::<u8>()
    {
        return format!("{d} {} {year}", MONTHS[m - 1]);
    }
    year.to_owned()
}
