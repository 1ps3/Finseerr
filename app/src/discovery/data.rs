use super::*;
use crate::seerr::{
    Credit, Seerr,
    discovery::{Feed, Query},
};
use std::collections::{HashMap, HashSet};

pub(super) type Key = (u64, bool);
pub(super) type Accounts = Vec<(usize, Server, Arc<jellyfin::DiscoveryIndex>)>;
pub(super) const ROWS: [&str; 8] = [
    "Trending Now",
    "Popular Movies",
    "Popular TV Shows",
    "Upcoming Releases",
    "Top Rated",
    "Hidden Gems",
    "Because You Watched",
    "Available in Your Library",
];

pub(super) struct Entry {
    pub item: Item,
    pub owned: Option<(usize, Arc<Movie>)>,
    pub checked: bool,
}
impl Entry {
    pub fn key(&self) -> Key {
        (self.item.credit.tmdb, self.item.credit.tv)
    }
    pub fn poster(&self) -> Option<Art> {
        if !self.item.credit.poster.is_empty() {
            Some(Art::Seerr(self.item.credit.poster.clone(), 342))
        } else {
            self.owned.as_ref().and_then(|(i, m)| {
                m.has_poster
                    .then(|| Art::Jellyfin(*i, m.id.clone(), "Primary", 342, m.poster_tag.clone()))
            })
        }
    }
    pub fn banner(&self) -> Option<Art> {
        if !self.item.backdrop.is_empty() {
            Some(Art::Seerr(self.item.backdrop.clone(), 1600))
        } else {
            self.owned.as_ref().and_then(|(i, m)| {
                let (id, kind, tag) = m.landscape_art_with_tag()?;
                Some(Art::Jellyfin(
                    *i,
                    id.to_owned(),
                    kind,
                    1920,
                    tag.map(str::to_owned),
                ))
            })
        }
    }
    pub fn available(&self, mode: &str) -> bool {
        match mode {
            "owned" => self.owned.is_some(),
            "missing" => self.checked && self.owned.is_none(),
            "requested" => self
                .item
                .status
                .as_deref()
                .is_some_and(|s| s.starts_with("Requested") || s.starts_with("Processing")),
            _ => true,
        }
    }
}

#[derive(Default)]
pub(super) struct Shelf {
    pub name: String,
    pub entries: Vec<Entry>,
    pub more: bool,
    pub start: usize,
    pub note: Option<String>,
}
impl Shelf {
    pub fn empty(name: &str) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

fn library_row(accounts: &Accounts) -> Shelf {
    let mut row = Shelf::empty(ROWS[7]);
    let mut seen = HashSet::new();
    let batches: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = accounts
            .iter()
            .map(|(i, server, _)| scope.spawn(move || (*i, server.discovery_movies())))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    for (i, result) in batches {
        let Ok(movies) = result else {
            row.note = Some("Some libraries couldn’t load.".into());
            continue;
        };
        for movie in movies {
            let Some(tmdb) = movie.tmdb() else { continue };
            if movie.series || !seen.insert(tmdb) {
                continue;
            }
            let credit = Credit {
                tmdb,
                tv: false,
                title: movie.title.clone(),
                date: movie.year.clone(),
                score: movie.score(),
                poster: String::new(),
                overview: movie.overview.clone(),
                acting: false,
                crew: false,
                role: String::new(),
                crew_role: String::new(),
            };
            let item = Item {
                credit,
                genres: vec![],
                language: String::new(),
                popularity: 0.,
                backdrop: String::new(),
                votes: 0,
                status: None,
                person: false,
            };
            row.entries.push(Entry {
                item,
                owned: Some((i, Arc::new(movie))),
                checked: true,
            });
        }
    }
    row.entries.sort_by(|a, b| {
        b.owned
            .as_ref()
            .unwrap()
            .1
            .added
            .cmp(&a.owned.as_ref().unwrap().1.added)
    });
    row.entries.truncate(20);
    row
}

pub(super) fn apply_cached_ownership(row: &mut Shelf, accounts: &Accounts) -> bool {
    if accounts.is_empty() || row.entries.is_empty() || row.name == ROWS[7] {
        return false;
    }
    let ids: Vec<_> = row.entries.iter().map(Entry::key).collect();
    let mut known = HashMap::new();
    let mut complete = true;
    for (index, server, cache) in accounts {
        match server.discovery_matches_if_ready(cache, &ids) {
            Some(Ok(movies)) => {
                for movie in movies {
                    if let Some(id) = movie.tmdb() {
                        known
                            .entry((id, movie.series))
                            .or_insert_with(|| (*index, Arc::new(movie)));
                    }
                }
            }
            Some(Err(_)) => complete = false,
            None => return false,
        }
    }
    let mut changed = false;
    for entry in &mut row.entries {
        let next_owned = known
            .remove(&entry.key())
            .or_else(|| (!complete).then(|| entry.owned.clone()).flatten());
        let next_checked = complete || next_owned.is_some();
        let owned_changed = match (&entry.owned, &next_owned) {
            (Some((ai, am)), Some((bi, bm))) => ai != bi || am.id != bm.id,
            (None, None) => false,
            _ => true,
        };
        if owned_changed || entry.checked != next_checked {
            entry.owned = next_owned;
            entry.checked = next_checked;
            changed = true;
        }
    }
    if !complete && row.note.is_none() {
        row.note = Some("Some library matches couldn’t be checked.".into());
        changed = true;
    }
    changed
}

fn enrich(row: &mut Shelf, items: Vec<Item>, accounts: &Accounts, f: &Filters) {
    let mut seen = HashSet::new();
    let mut entries: Vec<_> = items
        .into_iter()
        .filter(|item| f.accepts(item) && seen.insert((item.credit.tmdb, item.credit.tv)))
        .map(|item| Entry {
            item,
            owned: None,
            checked: false,
        })
        .collect();
    let ids: Vec<_> = entries.iter().map(Entry::key).collect();
    if ids.is_empty() {
        return;
    }
    let needs_ownership = matches!(f.availability.as_str(), "owned" | "missing");
    let mut known = HashMap::new();
    let mut complete = true;
    let mut pending = false;
    if needs_ownership {
        let outcomes: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = accounts
                .iter()
                .map(|(index, server, cache)| {
                    let ids = &ids;
                    scope.spawn(move || (*index, server.discovery_matches(cache, ids)))
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for (index, outcome) in outcomes {
            match outcome {
                Ok(movies) => {
                    for movie in movies {
                        if let Some(id) = movie.tmdb() {
                            known
                                .entry((id, movie.series))
                                .or_insert_with(|| (index, Arc::new(movie)));
                        }
                    }
                }
                Err(_) => complete = false,
            }
        }
    } else {
        for (index, server, cache) in accounts {
            match server.discovery_matches_if_ready(cache, &ids) {
                Some(Ok(movies)) => {
                    for movie in movies {
                        if let Some(id) = movie.tmdb() {
                            known
                                .entry((id, movie.series))
                                .or_insert_with(|| (*index, Arc::new(movie)));
                        }
                    }
                }
                Some(Err(_)) => complete = false,
                None => pending = true,
            }
        }
    }
    if !complete {
        row.note = Some("Some library matches couldn’t be checked.".into());
    }
    for mut entry in entries.drain(..) {
        entry.owned = known.remove(&entry.key());
        entry.checked = if pending {
            entry.owned.is_some()
        } else {
            complete || entry.owned.is_some()
        };
        if entry.available(&f.availability) {
            row.entries.push(entry);
        }
    }
}

fn sort_items(items: &mut [Item], f: &Filters) {
    items.sort_by(|a, b| match f.sort.as_str() {
        "vote_average.desc" => b
            .credit
            .score
            .partial_cmp(&a.credit.score)
            .unwrap_or(std::cmp::Ordering::Equal),
        "release_date.desc" => b.credit.date.cmp(&a.credit.date),
        "release_date.asc" => a
            .credit
            .date
            .is_empty()
            .cmp(&b.credit.date.is_empty())
            .then_with(|| a.credit.date.cmp(&b.credit.date)),
        _ => b.popularity.total_cmp(&a.popularity),
    });
}

// People-only pages and local filters can leave a page sparse or empty.
// Bound remote work per request so restrictive filters cannot scan an entire catalogue.
pub(super) fn batch(
    text: &str,
    start: u32,
    f: &Filters,
    seerr: &Seerr,
    accounts: &Accounts,
) -> Result<(Shelf, u32), String> {
    let mut page = start;
    let mut combined: Option<Shelf> = None;
    let mut seen = HashSet::new();
    let max_pages = if f.active() { 5 } else { 3 };
    let target = if f.active() && text.is_empty() { 12 } else { 1 };
    loop {
        let next = if text.is_empty() {
            fetch(0, page, f, seerr, accounts)?
        } else {
            search(text, page, f, seerr, accounts)?
        };
        let more = next.more;
        match &mut combined {
            None => {
                for entry in &next.entries {
                    seen.insert(entry.key());
                }
                combined = Some(next);
            }
            Some(row) => {
                row.more = more;
                if row.note.is_none() {
                    row.note = next.note;
                }
                for entry in next.entries {
                    if seen.insert(entry.key()) {
                        row.entries.push(entry);
                    }
                }
            }
        }
        let count = combined.as_ref().map_or(0, |r| r.entries.len());
        if !more || count >= target || page - start >= max_pages || page == u32::MAX {
            return Ok((combined.unwrap(), page));
        }
        page += 1;
    }
}

pub(super) fn search(
    text: &str,
    page: u32,
    f: &Filters,
    seerr: &Seerr,
    accounts: &Accounts,
) -> Result<Shelf, String> {
    if f.kind == "person" {
        let results = seerr.search_people(text, page)?;
        let mut row = Shelf::empty("Actors");
        row.more = results.more;
        row.entries = results
            .items
            .into_iter()
            .map(|item| Entry {
                item,
                owned: None,
                checked: true,
            })
            .collect();
        return Ok(row);
    }
    let mut results = seerr.search_titles(text, page)?;
    let mut row = Shelf::empty("Search results");
    row.more = results.more;
    if let Some(network) = f.network {
        let candidates: Vec<_> = results
            .items
            .into_iter()
            .filter(|item| item.credit.tv && f.accepts(item))
            .collect();
        let checked: Vec<Result<Option<Item>, String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = candidates
                .into_iter()
                .map(|item| {
                    scope.spawn(move || {
                        if seerr.on_network(item.credit.tmdb, network)? {
                            Ok(Some(item))
                        } else {
                            Ok(None)
                        }
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut matches = Vec::new();
        for outcome in checked {
            if let Some(item) = outcome? {
                matches.push(item);
            }
        }
        results.items = matches;
    }
    if f.min > 0 || f.max > 0 {
        let candidates: Vec<_> = results
            .items
            .into_iter()
            .filter(|item| f.accepts(item))
            .collect();
        let min = u64::from(f.min);
        let max = u64::from(f.max);
        results.items = std::thread::scope(|scope| {
            let handles: Vec<_> = candidates
                .into_iter()
                .map(|item| {
                    scope.spawn(move || {
                        let ok = seerr
                            .runtime_minutes(item.credit.tmdb, item.credit.tv)
                            .is_some_and(|minutes| minutes >= min && (max == 0 || minutes <= max));
                        ok.then_some(item)
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok().flatten())
                .collect()
        });
    }
    if !f.sort.is_empty() {
        sort_items(&mut results.items, f);
    }
    enrich(&mut row, results.items, accounts, f);
    Ok(row)
}

pub(super) fn fetch(
    index: usize,
    page: u32,
    f: &Filters,
    seerr: &Seerr,
    accounts: &Accounts,
) -> Result<Shelf, String> {
    if f.kind == "person" {
        let mut row = Shelf::empty("Actors");
        row.note = Some("Type an actor's name in Search to browse actors.".into());
        return Ok(row);
    }
    if !f.active() && index == 7 {
        return Ok(library_row(accounts));
    }
    let mut row = Shelf::empty(if f.active() { "Results" } else { ROWS[index] });
    let mut items = vec![];
    if f.active() {
        let mut errors = vec![];
        let queries: Vec<_> = [false, true]
            .into_iter()
            .flat_map(|tv| {
                f.queries(tv, page)
                    .into_iter()
                    .map(move |query| (tv, query))
            })
            .collect();
        let outcomes: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = queries
                .into_iter()
                .map(|(tv, query)| {
                    scope.spawn(move || {
                        seerr.discover(if tv { Feed::Tv } else { Feed::Movies }, &query)
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for outcome in outcomes {
            match outcome {
                Ok(result) => {
                    row.more |= result.more;
                    items.extend(result.items);
                }
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() {
            if items.is_empty() {
                return Err(errors.remove(0));
            }
            row.note = Some(errors.remove(0));
        }
        sort_items(&mut items, f);
    } else {
        let mut q = Query {
            page: 1,
            ..Query::default()
        };
        let feed = match index {
            0 => Feed::Trending,
            1 => Feed::Movies,
            2 => Feed::Tv,
            3 => Feed::Upcoming,
            4 => {
                q.sort = "vote_average.desc".into();
                q.min_votes = 500;
                Feed::Movies
            }
            5 => {
                q.sort = "vote_average.desc".into();
                q.min_votes = 80;
                q.max_votes = 5000;
                q.min_score = 7.;
                Feed::Movies
            }
            6 => {
                let last = std::thread::scope(|scope| {
                    let handles: Vec<_> = accounts
                        .iter()
                        .map(|(_, s, _)| scope.spawn(move || s.last_watched_movie().ok().flatten()))
                        .collect();
                    handles
                        .into_iter()
                        .filter_map(|h| h.join().ok().flatten())
                        .max_by(|a, b| a.last_played.cmp(&b.last_played))
                });
                let Some((movie, id)) = last.and_then(|m| m.tmdb().map(|id| (m, id))) else {
                    row.note =
                        Some("Finish a movie in Jellyfin for personalised recommendations.".into());
                    return Ok(row);
                };
                row.name = format!("Because You Watched {}", movie.title);
                Feed::Recommendations(id)
            }
            _ => unreachable!(),
        };
        items = seerr.discover(feed, &q)?.items;
        if index == 5 {
            items.retain(|i| {
                (80..=5000).contains(&i.votes) && i.credit.score.is_some_and(|r| r >= 7.)
            });
        }
    }
    enrich(&mut row, items, accounts, f);
    Ok(row)
}

pub(super) fn candidates(
    rows: &[Shelf],
    filters: &Filters,
    previous: Option<Key>,
) -> Vec<(usize, usize)> {
    let mut seen = HashSet::new();
    let mut choices = vec![];
    for (i, row) in rows.iter().enumerate() {
        for (j, e) in row.entries.iter().enumerate() {
            if !e.item.credit.tv
                && Some(e.key()) != previous
                && filters.accepts(&e.item)
                && e.available(&filters.availability)
                && seen.insert(e.key())
            {
                choices.push((i, j));
            }
        }
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surprise_uses_strict_grid_predicate_and_never_relaxes_a_filter() {
        let mut filters = Filters {
            rating: Some(750),
            ..Filters::default()
        };
        filters.genres[10] = genre::Choice::Must;
        let mut shelf = Shelf::empty("Results");
        for (id, score, genres, tv) in [
            (1, Some(7.5), vec![27], false),
            (2, Some(9.), vec![18], false),
            (3, None, vec![27], false),
            (4, Some(7.6), vec![27], false),
            (5, Some(9.), vec![27], true),
            (4, Some(7.6), vec![27], false),
        ] {
            let credit = Credit {
                tmdb: id,
                tv,
                score,
                title: "Movie".into(),
                date: "2025".into(),
                poster: String::new(),
                overview: String::new(),
                acting: false,
                crew: false,
                role: String::new(),
                crew_role: String::new(),
            };
            let item = Item {
                credit,
                genres,
                language: String::new(),
                popularity: 0.,
                backdrop: String::new(),
                votes: 0,
                status: None,
                person: false,
            };
            shelf.entries.push(Entry {
                item,
                owned: None,
                checked: true,
            });
        }
        let rows = [shelf];
        assert_eq!(candidates(&rows, &filters, None), vec![(0, 3)]);
        assert!(candidates(&rows, &filters, Some((4, false))).is_empty());
        filters.availability = "owned".into();
        assert!(candidates(&rows, &filters, None).is_empty());
    }

    #[test]
    fn apply_cached_ownership_preserves_direct_library_shelf_and_confirmed_matches() {
        let (server, worker) = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = format!("http://{}/base", listener.local_addr().unwrap());
            let worker = std::thread::spawn(move || {
                for (status, body) in [
                    (
                        200,
                        r#"{"User":{"Id":"me","Name":"Alex"},"ServerId":"srv","AccessToken":"tok"}"#,
                    ),
                    (200, r#"{"Id":"srv","ServerName":"Home"}"#),
                    (500, r#"{}"#),
                ] {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut buf = [0u8; 4096];
                    let _ = std::io::Read::read(&mut stream, &mut buf);
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                }
            });
            let srv = Server::login(&addr, "Alex", "pw").unwrap();
            (srv, worker)
        };
        let index = Arc::new(jellyfin::DiscoveryIndex::default());
        assert!(server.warm_discovery_index(&index).is_err());

        let movie = Arc::new(
            Movie::parse(
                &serde_json::json!({"Id":"m1","Type":"Movie","Name":"Film","ProviderIds":{"Tmdb":"42"}}),
                &server.id,
            )
            .unwrap(),
        );
        let make_entry = || Entry {
            item: Item {
                credit: Credit {
                    tmdb: 42,
                    tv: false,
                    score: None,
                    title: "Film".into(),
                    date: "2025".into(),
                    poster: String::new(),
                    overview: String::new(),
                    acting: false,
                    crew: false,
                    role: String::new(),
                    crew_role: String::new(),
                },
                genres: vec![],
                language: String::new(),
                popularity: 0.,
                backdrop: String::new(),
                votes: 0,
                status: None,
                person: false,
            },
            owned: Some((0, movie.clone())),
            checked: true,
        };

        let accounts: Accounts = vec![(0, server, index)];

        // Direct "Available in Your Library" shelf is untouched and gets no spurious warning note.
        let mut library_shelf = Shelf::empty(ROWS[7]);
        library_shelf.entries.push(make_entry());
        assert!(!apply_cached_ownership(&mut library_shelf, &accounts));
        assert!(library_shelf.entries[0].owned.is_some());
        assert!(library_shelf.note.is_none());

        // Even on other shelves, a partial/failed index must preserve already-confirmed ownership.
        let mut trending = Shelf::empty(ROWS[0]);
        trending.entries.push(make_entry());
        apply_cached_ownership(&mut trending, &accounts);
        assert!(trending.entries[0].owned.is_some());
        assert!(trending.entries[0].checked);
        assert!(trending.note.is_some());

        worker.join().unwrap();
    }
}
