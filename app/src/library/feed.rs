use crate::jellyfin::{Movie, PAGE_SIZE};
use std::collections::{HashMap, HashSet};

pub(super) type MovieCopy = (usize, Movie);

/// Stop auto-chaining empty-growth batches when overlapping multi-server pages
/// keep returning titles already merged into the grid.
pub(super) const MAX_CONSECUTIVE_EMPTY_BATCHES: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LibraryKind {
    #[default]
    All,
    Movies,
    Tv,
    Watchlist,
}

impl LibraryKind {
    pub(crate) fn from_id(id: &str) -> Self {
        match id {
            "movies" => Self::Movies,
            "tv" => Self::Tv,
            "watchlist" => Self::Watchlist,
            _ => Self::All,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::All | Self::Watchlist => "all",
            Self::Movies => "movies",
            Self::Tv => "tv",
        }
    }

    pub(crate) fn matches(self, movie: &Movie) -> bool {
        match self {
            Self::All | Self::Watchlist => !movie.is_episode(),
            Self::Movies => !movie.is_series() && !movie.is_episode(),
            Self::Tv => movie.is_series(),
        }
    }

    pub(super) fn loading_label(self) -> &'static str {
        match self {
            Self::All => "Loading library",
            Self::Movies => "Loading movies",
            Self::Tv => "Loading TV shows",
            Self::Watchlist => "Loading watchlist",
        }
    }

    pub(super) fn empty_title(self) -> &'static str {
        match self {
            Self::All => "No titles found",
            Self::Movies => "No movies found",
            Self::Tv => "No TV shows found",
            Self::Watchlist => "No saved watchlist titles in library",
        }
    }

    pub(super) fn loading_more_label(self) -> &'static str {
        match self {
            Self::All => "Loading more titles",
            Self::Movies => "Loading more movies",
            Self::Tv => "Loading more TV shows",
            Self::Watchlist => "Scanning library for watchlist",
        }
    }
}

fn media_kind_tag(movie: &Movie) -> u8 {
    if movie.is_episode() {
        2
    } else if movie.is_series() {
        1
    } else {
        0
    }
}

/// Canonical grouping key so movies, TV series and episodes never coalesce
/// even when provider IDs or raw keys overlap across media types.
pub(super) fn title_key(movie: &Movie) -> String {
    if movie.is_episode() {
        // Resume and the next episode belong to one Jellyfin account and
        // item. Provider IDs and season numbering can vary between replies.
        format!("episode:{}:{}", movie.account(), movie.id)
    } else if movie.is_series() {
        format!("series:{}", movie.key)
    } else {
        format!("movie:{}", movie.key)
    }
}

#[derive(Debug, Clone)]
pub(super) struct ServerCursor {
    pub(super) server: usize,
    pub(super) next_offset: usize,
    pub(super) exhausted: bool,
    pub(super) failed: bool,
    seen_ids: HashSet<(u8, String)>,
    last_added: String,
}

impl ServerCursor {
    pub(super) fn new(server: usize, initial_offset: usize) -> Self {
        Self {
            server,
            next_offset: initial_offset,
            exhausted: false,
            failed: false,
            seen_ids: HashSet::new(),
            last_added: String::new(),
        }
    }

    pub(super) fn can_fetch(&self) -> bool {
        !self.exhausted && !self.failed
    }

    /// Filter out IDs already received from this server and advance the cursor.
    /// A short page or a page with zero unseen IDs marks the server exhausted so
    /// a server that ignores `StartIndex` cannot trigger an infinite fetch loop.
    pub(super) fn record_page_with_raw(
        &mut self,
        items: Vec<Movie>,
        raw_len: usize,
        page_size: usize,
    ) -> Vec<Movie> {
        let items_len = items.len();
        let effective_raw = raw_len.max(items_len);
        if let Some(last) = items.last() {
            self.last_added.clone_from(&last.added);
        }
        let mut fresh = Vec::with_capacity(items_len);
        for movie in items {
            if self
                .seen_ids
                .insert((media_kind_tag(&movie), movie.id.clone()))
            {
                fresh.push(movie);
            }
        }
        if effective_raw == 0 || (fresh.is_empty() && items_len > 0) {
            self.exhausted = true;
        } else {
            self.next_offset = self.next_offset.saturating_add(effective_raw);
            if effective_raw < page_size {
                self.exhausted = true;
            }
        }
        fresh
    }

    pub(super) fn record_error(&mut self) {
        self.failed = true;
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct BatchOutcome {
    pub(super) server: usize,
    pub(super) result: Result<Vec<Movie>, String>,
}

pub(super) struct PageOutcome {
    pub(super) server: usize,
    pub(super) result: Result<(Vec<Movie>, usize), String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct BatchSummary {
    #[cfg(test)]
    pub(super) added_grid: usize,
    pub(super) errors: Vec<String>,
}

#[derive(Default)]
pub(super) struct FeedState {
    // Older rows wait until every server has reached their date. This keeps
    // the scroll position stable even when one server gets many more titles.
    pending: HashMap<usize, String>,
    pub(super) filters: crate::discovery::Filters,
    pub(super) kind: LibraryKind,
    pub(super) watchlist: crate::watchlist::Watchlist,
    pub(super) cursors: Vec<ServerCursor>,
    /// Ordered title indices shown in the main Library grid (newest-first, append-only per generation).
    pub(super) grid: Vec<usize>,
    /// Stable lookup from canonical media/provider key to index inside `titles`.
    pub(super) title_by_key: HashMap<String, usize>,
    /// Fast membership set ensuring every title appears at most once in `grid`.
    pub(super) in_grid: HashSet<usize>,
    pub(super) consecutive_empty_batches: usize,
}

impl FeedState {
    pub(super) fn reset(
        &mut self,
        server_count: usize,
        account_filter: Option<usize>,
        initial_offset: usize,
    ) {
        self.grid.clear();
        self.pending.clear();
        self.title_by_key.clear();
        self.in_grid.clear();
        self.consecutive_empty_batches = 0;
        self.cursors = (0..server_count)
            .filter(|i| account_filter.is_none_or(|idx| idx == *i))
            .map(|server| ServerCursor::new(server, initial_offset))
            .collect();
    }

    fn frontier(&self) -> &str {
        self.cursors
            .iter()
            .filter(|c| c.can_fetch())
            .map(|c| c.last_added.as_str())
            .max()
            .unwrap_or_default()
    }

    pub(super) fn next_requests(&self) -> Vec<(usize, usize)> {
        let frontier = self.frontier();
        self.cursors
            .iter()
            .filter(|cursor| {
                cursor.can_fetch()
                    && (cursor.last_added.is_empty() || cursor.last_added == frontier)
            })
            .map(|cursor| (cursor.server, cursor.next_offset))
            .collect()
    }

    pub(super) fn has_more(&self) -> bool {
        self.consecutive_empty_batches < MAX_CONSECUTIVE_EMPTY_BATCHES
            && self.cursors.iter().any(ServerCursor::can_fetch)
    }

    pub(super) fn mark_all_exhausted(&mut self) {
        for cursor in &mut self.cursors {
            cursor.exhausted = true;
        }
    }

    /// Explicit downward scrolling clears an empty-batch auto-fetch pause so a
    /// viewer can still reach unique titles past overlapping multi-server pages.
    pub(super) fn resume_on_scroll(&mut self) -> bool {
        if self.consecutive_empty_batches >= MAX_CONSECUTIVE_EMPTY_BATCHES
            && self.cursors.iter().any(ServerCursor::can_fetch)
        {
            self.consecutive_empty_batches = 0;
            true
        } else {
            false
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn apply_batch<T>(
        &mut self,
        outcomes: Vec<BatchOutcome>,
        titles: &mut Vec<T>,
        make_title: impl FnMut(Vec<MovieCopy>) -> T,
        copies_of: impl FnMut(&mut T) -> &mut Vec<MovieCopy>,
    ) -> BatchSummary {
        let pages = outcomes
            .into_iter()
            .map(|o| PageOutcome {
                server: o.server,
                result: o.result.map(|list| {
                    let len = list.len();
                    (list, len)
                }),
            })
            .collect();
        self.apply_batch_pages(pages, titles, make_title, copies_of)
    }

    pub(super) fn apply_batch_pages<T>(
        &mut self,
        outcomes: Vec<PageOutcome>,
        titles: &mut Vec<T>,
        mut make_title: impl FnMut(Vec<MovieCopy>) -> T,
        mut copies_of: impl FnMut(&mut T) -> &mut Vec<MovieCopy>,
    ) -> BatchSummary {
        let mut errors = Vec::new();
        let mut fresh_rows = Vec::new();
        let had_outcomes = !outcomes.is_empty();
        for outcome in outcomes {
            let Some(cursor) = self.cursors.iter_mut().find(|c| c.server == outcome.server) else {
                continue;
            };
            match outcome.result {
                Ok((list, raw_len)) => {
                    let fresh = cursor.record_page_with_raw(list, raw_len, PAGE_SIZE);
                    fresh_rows.extend(fresh.into_iter().map(|movie| (outcome.server, movie)));
                }
                Err(error) => {
                    cursor.record_error();
                    errors.push(error);
                }
            }
        }

        let before_filter = fresh_rows.len();
        fresh_rows.retain(|(_, movie)| {
            self.kind.matches(movie)
                && (self.kind != LibraryKind::Watchlist || self.watchlist.contains_movie(movie))
                && (!self.filters.active() || self.filters.matches_movie(movie))
        });
        let scanning =
            before_filter > fresh_rows.len() || (self.filters.active() && before_filter > 0);
        let mut ready = Vec::new();
        let frontier = self.frontier().to_owned();
        self.pending.retain(|&idx, date| {
            if *date >= frontier {
                ready.push((idx, date.clone()));
                false
            } else {
                true
            }
        });
        for copies_group in group(fresh_rows) {
            let key = title_key(&copies_group[0].1);
            let date = copies_group[0].1.added.clone();
            let idx = if let Some(&existing_idx) = self.title_by_key.get(&key) {
                merge_copies(copies_of(&mut titles[existing_idx]), copies_group);
                existing_idx
            } else {
                let idx = titles.len();
                titles.push(make_title(copies_group));
                self.title_by_key.insert(key, idx);
                idx
            };
            if self.in_grid.contains(&idx) {
                continue;
            }
            if date >= frontier {
                self.pending.remove(&idx);
                ready.push((idx, date));
            } else {
                let prior = self.pending.entry(idx).or_default();
                if date > *prior {
                    *prior = date;
                }
            }
        }
        ready.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut added_grid = 0;
        for (idx, _) in ready {
            if self.in_grid.insert(idx) {
                self.grid.push(idx);
                added_grid += 1;
            }
        }

        if added_grid > 0 || scanning {
            self.consecutive_empty_batches = 0;
        } else if had_outcomes {
            self.consecutive_empty_batches = self.consecutive_empty_batches.saturating_add(1);
        }

        BatchSummary {
            #[cfg(test)]
            added_grid,
            errors,
        }
    }

    /// Merge resume entries into `titles` without changing existing `grid` order
    /// or duplicating copies. Resume-only older titles live in `titles` without
    /// entering `grid` until their chronological batch arrives.
    pub(super) fn merge_resumes<T>(
        &mut self,
        mut resumes: Vec<MovieCopy>,
        titles: &mut Vec<T>,
        mut make_title: impl FnMut(Vec<MovieCopy>) -> T,
        mut copies_of: impl FnMut(&mut T) -> &mut Vec<MovieCopy>,
    ) -> Vec<(usize, usize)> {
        resumes.retain(|(_, movie)| !movie.is_series() && movie.resume > 0.);
        resumes.sort_by(|a, b| b.1.last_played.cmp(&a.1.last_played));
        let mut order = Vec::new();
        for (server, movie) in resumes {
            let key = title_key(&movie);
            let index = if let Some(&existing) = self.title_by_key.get(&key) {
                existing
            } else {
                let idx = titles.len();
                titles.push(make_title(vec![(server, movie)]));
                self.title_by_key.insert(key, idx);
                if !order.iter().any(|&(i, _)| i == idx) {
                    order.push((idx, 0));
                }
                continue;
            };
            let copies = copies_of(&mut titles[index]);
            let version = if let Some(pos) = copies
                .iter()
                .position(|(id, m)| *id == server && m.id == movie.id)
            {
                copies[pos].1.resume = movie.resume;
                if !movie.last_played.is_empty() {
                    copies[pos].1.last_played = movie.last_played;
                }
                if !copies[pos].1.playback_hydrated && movie.playback_hydrated {
                    copies[pos].1.sources = movie.sources;
                    copies[pos].1.chapters = movie.chapters;
                    copies[pos].1.playback_hydrated = true;
                }
                pos
            } else {
                copies.push((server, movie));
                copies.len() - 1
            };
            if !order.iter().any(|&(i, _)| i == index) {
                order.push((index, version));
            }
        }
        order
    }

    /// Keep a playable detail or episode copy in `titles` without mutating `grid` order.
    pub(super) fn upsert_detail<T>(
        &mut self,
        account: usize,
        movie: Movie,
        titles: &mut Vec<T>,
        make_title: impl FnOnce(Vec<MovieCopy>) -> T,
        copies_of: impl FnOnce(&mut T) -> &mut Vec<MovieCopy>,
    ) -> usize {
        let key = title_key(&movie);
        if let Some(&index) = self.title_by_key.get(&key) {
            let copies = copies_of(&mut titles[index]);
            if let Some((_, existing)) = copies
                .iter_mut()
                .find(|(id, m)| *id == account && m.id == movie.id)
            {
                *existing = movie;
            } else {
                copies.push((account, movie));
            }
            index
        } else {
            let index = titles.len();
            self.title_by_key.insert(key, index);
            titles.push(make_title(vec![(account, movie)]));
            index
        }
    }
}

fn merge_copies(target: &mut Vec<MovieCopy>, incoming: Vec<MovieCopy>) {
    for (server, movie) in incoming {
        if let Some((_, existing)) = target
            .iter_mut()
            .find(|(id, m)| *id == server && m.id == movie.id)
        {
            if movie.resume > 0. && existing.resume == 0. {
                existing.resume = movie.resume;
            }
            if !movie.last_played.is_empty() && existing.last_played.is_empty() {
                existing.last_played = movie.last_played;
            }
            if !existing.playback_hydrated && movie.playback_hydrated {
                existing.sources = movie.sources;
                existing.chapters = movie.chapters;
                existing.playback_hydrated = true;
            }
        } else {
            target.push((server, movie));
        }
    }
}

pub(super) fn group(mut results: Vec<MovieCopy>) -> Vec<Vec<MovieCopy>> {
    results.sort_by(|a, b| b.1.added.cmp(&a.1.added));
    let mut indexes = HashMap::new();
    let mut groups: Vec<Vec<MovieCopy>> = Vec::new();
    for copy in results {
        let index = *indexes.entry(title_key(&copy.1)).or_insert_with(|| {
            groups.push(vec![]);
            groups.len() - 1
        });
        groups[index].push(copy);
    }
    groups
}

#[cfg(test)]
pub(super) fn add_resumes(
    groups: &mut Vec<Vec<MovieCopy>>,
    mut resumes: Vec<MovieCopy>,
) -> Vec<(usize, usize)> {
    resumes.sort_by(|a, b| b.1.last_played.cmp(&a.1.last_played));
    let mut order = Vec::new();
    for (server, movie) in resumes {
        let key = title_key(&movie);
        let index = groups
            .iter()
            .position(|g| title_key(&g[0].1) == key)
            .unwrap_or_else(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
        let copies = &mut groups[index];
        let version = if let Some(i) = copies
            .iter()
            .position(|(id, m)| *id == server && m.id == movie.id)
        {
            copies[i].1.resume = movie.resume;
            i
        } else {
            copies.push((server, movie));
            copies.len() - 1
        };
        if !order.iter().any(|&(i, _)| i == index) {
            order.push((index, version));
        }
    }
    order
}
