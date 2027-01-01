use super::*;
use crate::artwork::Artwork as Poster;
#[cfg(test)]
use feed::BatchOutcome;
use feed::{
    FeedState, LibraryKind, MAX_CONSECUTIVE_EMPTY_BATCHES, MovieCopy, PageOutcome, title_key,
};
use gpui::{Pixels, Point, ScrollHandle, canvas};
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
};
use hik_gpui::{
    HikUiSnapshot,
    layout::{ShellLayout, should_autohide_sidebar},
    motion::{MotionFrame, Tween},
    typography::HikTextExt,
};
use posters::{
    KeyedPosterCache, MAX_CACHED_POSTERS, MAX_POSTER_WORKERS, PosterCache, plan_poster_targets,
    plan_window_poster_targets,
};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    time::Instant,
};
use viewport::{
    CARD_FOOTER_HEIGHT, CARD_GAP, CardLayout, GridMetrics, MIN_CARD_WIDTH, RowWindow,
    compute_window, reanchor_metrics_on_resize, should_load_more,
};

mod feed;
mod posters;
pub(crate) mod rail;
mod search;
#[cfg(test)]
mod tests;

#[cfg(all(test, windows))]
impl Session {
    pub(crate) fn review_scrolling(
        &mut self,
        stage: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match stage {
            61 => {
                self.library
                    .search
                    .update(cx, |s, cx| s.set_text("scroll fixture", cx));
                self.load(0, w, cx);
            }
            62..=64 => {
                let count = self.library.feed.grid.len();
                let expected = [61, 40, 1][stage - 62];
                if count < expected {
                    let scroll = &self.library.scroll;
                    scroll.set_offset(gpui::point(px(0.), -scroll.max_offset().y));
                    cx.notify();
                    return false;
                }
                assert_eq!(count, expected);
                if stage < 64 {
                    self.discovery.local_filters.rating = Some(if stage == 62 { 750 } else { 850 });
                    self.load(0, w, cx);
                } else {
                    assert_eq!(
                        self.library.titles[self.library.feed.grid[0]].copies[0]
                            .1
                            .id,
                        "scroll-59"
                    );
                }
            }
            _ => unreachable!(),
        }
        true
    }
}
mod viewport;

const HOVER_DEBOUNCE: Duration = Duration::from_millis(120);

fn poster_target_of(title: &Title) -> Option<(usize, String)> {
    title
        .copies
        .iter()
        .find_map(|(server_idx, m)| Some((*server_idx, poster_target_id(m)?.to_owned())))
}

fn build_series_index(titles: &[Title]) -> HashMap<(usize, String), usize> {
    let mut index = HashMap::new();
    for (i, title) in titles.iter().enumerate() {
        for (account, movie) in &title.copies {
            if movie.is_series() && !movie.id.is_empty() {
                index.entry((*account, movie.id.clone())).or_insert(i);
            }
        }
    }
    index
}

fn rail_backdrop_target_in(
    titles: &[Title],
    series_index: &HashMap<(usize, String), usize>,
    index: usize,
) -> Option<(usize, String, &'static str)> {
    let title = titles.get(index)?;
    if let Some((server_idx, (art_id, kind))) = title
        .copies
        .iter()
        .find_map(|(server_idx, m)| Some((*server_idx, m.landscape_art()?)))
    {
        return Some((server_idx, art_id.to_owned(), kind));
    }
    let (account, movie) = title.copies.first()?;
    if !movie.is_episode() {
        return None;
    }
    let series_id = movie.series_id.as_deref().filter(|id| !id.is_empty())?;
    let &series_idx = series_index.get(&(*account, series_id.to_owned()))?;
    titles.get(series_idx)?.copies.iter().find_map(|(s, m)| {
        (*s == *account && m.is_series() && m.id == series_id)
            .then(|| m.landscape_art())
            .flatten()
            .map(|(art_id, kind)| (*s, art_id.to_owned(), kind))
    })
}

#[derive(PartialEq, Eq, Hash)]
enum PosterKey {
    Exact(usize, String, String),
    Target(usize, String),
}

fn poster_keys(title: &Title) -> impl IntoIterator<Item = PosterKey> {
    let target = poster_target_of(title);
    let exact = target.as_ref().and_then(|(server, id)| {
        let (_, first) = title.copies.first()?;
        Some(PosterKey::Exact(*server, title_key(first), id.clone()))
    });
    let shared = target.map(|(server, id)| PosterKey::Target(server, id));
    [exact, shared].into_iter().flatten()
}

#[derive(PartialEq, Eq, Hash)]
enum BackdropKey {
    Exact(usize, String, String, &'static str),
    Art(usize, String, &'static str),
    Title(usize, String),
}

fn rail_backdrop_keys(
    titles: &[Title],
    series_index: &HashMap<(usize, String), usize>,
    index: usize,
) -> impl IntoIterator<Item = BackdropKey> {
    let art_target = rail_backdrop_target_in(titles, series_index, index);
    let title_id = titles
        .get(index)
        .and_then(|t| t.copies.first())
        .map(|(server, movie)| (*server, title_key(movie)));
    let exact = art_target.as_ref().and_then(|(server, id, kind)| {
        let (_, key) = title_id.as_ref()?;
        Some(BackdropKey::Exact(*server, key.clone(), id.clone(), kind))
    });
    let art = art_target.map(|(server, id, kind)| BackdropKey::Art(server, id, kind));
    let title = title_id.map(|(server, key)| BackdropKey::Title(server, key));
    [exact, art, title].into_iter().flatten()
}

/// Episodes never request their own `Primary` still frame (spoilers / landscape);
/// always target the parent series portrait poster when available.
fn poster_target_id(movie: &Movie) -> Option<&str> {
    if movie.is_episode() {
        movie.series_id.as_deref().filter(|id| !id.is_empty())
    } else {
        movie.has_poster.then_some(movie.id.as_str())
    }
}

fn episode_code(season: Option<u32>, episode: Option<u32>) -> Option<String> {
    match (season, episode) {
        (Some(s), Some(e)) => Some(format!("S{s:02}E{e:02}")),
        (None, Some(e)) => Some(format!("Episode {e}")),
        (Some(s), None) => Some(format!("Season {s}")),
        (None, None) => None,
    }
}

fn jellyfin_episode_code(season: Option<u32>, episode: Option<u32>) -> Option<String> {
    match (season, episode) {
        (Some(s), Some(e)) => Some(format!("S{s:02}E{e:02}")),
        (None, Some(e)) => Some(format!("E{e:02}")),
        (Some(s), None) => Some(format!("S{s:02}")),
        (None, None) => None,
    }
}

/// Extract only the leading series title from `Server::resume_movies()` episode
/// display names (`"{Series} · S01E03 · {Episode}"`), stripping the episode
/// title so spoilers never surface in Continue Watching or the source picker.
fn series_name_from_episode_title(movie: &Movie) -> Option<&str> {
    if !movie.is_episode() {
        return None;
    }
    let code = jellyfin_episode_code(movie.season_number, movie.episode_number)?;
    let marker = format!(" · {code}");
    let (series, rest) = movie.title.split_once(&marker)?;
    if !series.is_empty() && (rest.is_empty() || rest.starts_with(" · ")) {
        Some(series)
    } else {
        None
    }
}

fn continue_labels(series_name: Option<&str>, movie: &Movie) -> (String, String) {
    let resume_text = format!("Resume {}", watch::time(movie.resume));
    if !movie.is_episode() {
        return (movie.title.clone(), resume_text);
    }
    let code = episode_code(movie.season_number, movie.episode_number);
    match (series_name.filter(|s| !s.is_empty()), code) {
        (Some(series), Some(code)) => (series.to_owned(), format!("{code} · {resume_text}")),
        (Some(series), None) => (series.to_owned(), resume_text),
        (None, Some(code)) => (format!("TV · {code}"), resume_text),
        (None, None) => ("TV Episode".to_owned(), resume_text),
    }
}

fn should_prompt_cinema(cinema_enabled: bool, movie: &Movie) -> bool {
    cinema_enabled && movie.resume <= 0. && !movie.is_series() && !movie.is_episode()
}

const WATCHLIST_NOTIFY_COALESCE: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq)]
struct UnmatchedWatchlistKey {
    watchlist_version: (u64, u64),
    titles_generation: u64,
    titles_batch_seq: u64,
    titles_len: usize,
    query: String,
    year_from: u32,
    year_until: u32,
    meta_revision: u64,
}

#[derive(Clone, Copy)]
struct UnmatchedWatchlistProbe<'a> {
    watchlist_version: (u64, u64),
    titles_generation: u64,
    titles_batch_seq: u64,
    titles_len: usize,
    query: &'a str,
    year_from: u32,
    year_until: u32,
    meta_revision: u64,
}

impl UnmatchedWatchlistKey {
    fn matches(&self, probe: UnmatchedWatchlistProbe<'_>) -> bool {
        self.watchlist_version == probe.watchlist_version
            && self.titles_generation == probe.titles_generation
            && self.titles_batch_seq == probe.titles_batch_seq
            && self.titles_len == probe.titles_len
            && self.year_from == probe.year_from
            && self.year_until == probe.year_until
            && self.meta_revision == probe.meta_revision
            && self.query == probe.query
    }

    fn from_probe(probe: UnmatchedWatchlistProbe<'_>) -> Self {
        Self {
            watchlist_version: probe.watchlist_version,
            titles_generation: probe.titles_generation,
            titles_batch_seq: probe.titles_batch_seq,
            titles_len: probe.titles_len,
            query: probe.query.to_owned(),
            year_from: probe.year_from,
            year_until: probe.year_until,
            meta_revision: probe.meta_revision,
        }
    }
}

#[derive(Default)]
struct UnmatchedWatchlistCache {
    key: Option<UnmatchedWatchlistKey>,
    indices: Vec<usize>,
    #[cfg(test)]
    rebuilds: usize,
}

impl UnmatchedWatchlistCache {
    fn invalidate(&mut self) {
        self.key = None;
        self.indices.clear();
    }
}

struct LibraryMatchIndex<'a> {
    tmdb: HashSet<(bool, u64)>,
    movie_key: HashSet<(bool, &'a str)>,
    no_tmdb_key: HashSet<(bool, &'a str)>,
    jellyfin_id: HashSet<(bool, &'a str, &'a str)>,
}

impl<'a> LibraryMatchIndex<'a> {
    fn from_titles(titles: &'a [Title]) -> Self {
        let cap = titles.len();
        let mut index = Self {
            tmdb: HashSet::with_capacity(cap),
            movie_key: HashSet::with_capacity(cap),
            no_tmdb_key: HashSet::new(),
            jellyfin_id: HashSet::with_capacity(cap),
        };
        for title in titles {
            for (_, movie) in &title.copies {
                let tv = movie.is_series();
                match movie.tmdb() {
                    Some(tmdb) => {
                        index.tmdb.insert((tv, tmdb));
                    }
                    None => {
                        index.no_tmdb_key.insert((tv, movie.key.as_str()));
                    }
                }
                if !movie.key.is_empty() {
                    index.movie_key.insert((tv, movie.key.as_str()));
                }
                if !movie.account().is_empty() && !movie.id.is_empty() {
                    index
                        .jellyfin_id
                        .insert((tv, movie.account(), movie.id.as_str()));
                }
            }
        }
        index
    }

    fn matches(&self, entry: &crate::watchlist::WatchlistEntry) -> bool {
        let tv = entry.tv;
        if let Some(tmdb) = entry.tmdb
            && self.tmdb.contains(&(tv, tmdb))
        {
            return true;
        }
        let prefix = if tv { "tv:" } else { "m:" };
        if let Some(rest) = entry.id.strip_prefix(prefix) {
            if let Some(tmdb) = rest
                .strip_prefix("tmdb:")
                .and_then(|s| s.parse::<u64>().ok())
                && self.tmdb.contains(&(tv, tmdb))
            {
                return true;
            }
            if let Some(key) = rest.strip_prefix("key:")
                && self.no_tmdb_key.contains(&(tv, key))
            {
                return true;
            }
        }
        if !entry.movie_key.is_empty() && self.movie_key.contains(&(tv, entry.movie_key.as_str())) {
            return true;
        }
        entry.jellyfin_ids.iter().any(|(server, item)| {
            self.jellyfin_id
                .contains(&(tv, server.as_str(), item.as_str()))
        })
    }
}

struct WatchlistPosterJob {
    id: String,
    tmdb: Option<u64>,
    tv: bool,
    initial_year: Option<i32>,
    initial_poster: Option<String>,
}

struct Title {
    copies: Vec<MovieCopy>,
}

struct CardFocus {
    handle: FocusHandle,
    _focused: gpui::Subscription,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ObservedViewport {
    generation: u64,
    epoch: u64,
    batch_seq: u64,
    item_count: usize,
    grid_width: i32,
    viewport_height: i32,
    vis_top: i32,
    vis_bottom: i32,
    scroll_y: i32,
    max_scroll_y: i32,
}

pub(crate) enum QualityPrompt {
    BandwidthLimit {
        copy: usize,
        version: usize,
        alternative: Option<usize>,
        budget_bps: u64,
        estimated_mbps: f64,
    },
    OriginalBuffering {
        copy: usize,
        version: usize,
        budget_bps: u64,
        estimated_mbps: f64,
    },
    ConversionRequired {
        copy: usize,
        version: usize,
        cinema: bool,
        stream: Box<jellyfin::Stream>,
        explanation: String,
        can_use_auto: bool,
    },
}

pub struct Library {
    accounts: Vec<Server>,
    titles: Vec<Title>,
    feed: FeedState,
    continuing: Vec<(usize, usize)>,
    account_filter: Option<usize>,
    selected: usize,
    hovered: Option<usize>,
    hover_job: Option<gpui::Task<()>>,
    pub(super) selector: Entity<HikSelect>,
    pub(super) search: Entity<HikSearch>,
    pub(crate) kind_filter: Entity<HikSegmentedControl>,
    kind: LibraryKind,
    series_names: HashMap<(usize, String), String>,
    series_index: HashMap<(usize, String), usize>,
    lookup: search::Lookup,
    // The visible grid always uses its own committed query for subsequent batches.
    query: String,
    pub(super) scroll: ScrollHandle,
    saved_scroll: Rc<Cell<Point<Pixels>>>,
    last_probe: Rc<Cell<Option<ObservedViewport>>>,
    last_return_epoch: Rc<Cell<Option<u64>>>,
    latest_metrics: GridMetrics,
    window: RowWindow,
    card_focus: HashMap<usize, CardFocus>,
    continue_focus: HashMap<usize, FocusHandle>,
    posters: PosterCache<Poster>,
    poster_queue: VecDeque<usize>,
    poster_in_flight: HashSet<usize>,
    poster_workers: usize,
    rail_backdrops: PosterCache<Poster>,
    rail_backdrop_queue: VecDeque<usize>,
    rail_backdrop_in_flight: HashSet<usize>,
    rail_backdrop_workers: usize,
    unmatched_watchlist: UnmatchedWatchlistCache,
    watchlist_metrics: GridMetrics,
    watchlist_window: RowWindow,
    last_watchlist_probe: Rc<Cell<Option<ObservedViewport>>>,
    watchlist_posters: KeyedPosterCache<String, artwork::Artwork>,
    watchlist_meta: HashMap<String, (Option<i32>, Option<String>)>,
    watchlist_meta_revision: u64,
    watchlist_poster_queue: VecDeque<(usize, String)>,
    watchlist_in_flight: HashSet<String>,
    watchlist_poster_workers: usize,
    watchlist_poster_gen: u64,
    watchlist_notify_scheduled: bool,
    watchlist_last_notify: Option<Instant>,
    #[cfg(test)]
    watchlist_peak_workers: usize,
    #[cfg(test)]
    watchlist_notify_count: usize,
    generation: u64,
    load_seq: u64,
    batch_seq: u64,
    initial_offset: usize,
    initial_refresh_resumes: bool,
    initial_pending: bool,
    resumes_loaded: Option<Option<usize>>,
    loading_more_epoch: Option<u64>,
    more_interrupted: bool,
    last_rendered_epoch: u64,
    pub(crate) throughput: jellyfin::ThroughputTracker,
    speed_generation: u64,
    checking: usize,
    /// `(account_idx, item_id)` copies currently fetching full playback metadata via `Items/{id}`.
    hydrating: HashSet<(usize, String)>,
    source_origin: PageId,
    source_previous_selected: Option<usize>,
    pub(crate) choice: Option<(usize, usize)>,
    pub(crate) quality_prompt: Option<QualityPrompt>,
    pub(crate) quality_override: Option<jellyfin::QualityMode>,
    pub(crate) allow_conversion_once: bool,
    pub(crate) restart_from_beginning: bool,
    pub(crate) restart_once: bool,
    source_layer: std::rc::Weak<()>,
    sign_in_fade: Option<(Tween<f32>, u64)>,
}

impl Library {
    pub(crate) fn starting_from_beginning(&self) -> bool {
        self.restart_from_beginning || self.restart_once
    }

    pub(super) fn spotlight_titles(&self) -> impl Iterator<Item = (u64, usize, &Movie)> {
        self.feed.grid.iter().filter_map(|&index| {
            Some((
                self.generation,
                index,
                &self.titles.get(index)?.copies.first()?.1,
            ))
        })
    }

    pub fn new(shell: &HikAppShell<Session>, cx: &mut Context<Session>) -> Self {
        let selector = cx.new(|cx| {
            HikSelect::new(
                "servers",
                "Jellyfin server",
                SelectState::new(vec![SelectItem::new("all", "All Servers")], 0),
                shell.overlays(),
                cx,
            )
        });
        let kind_filter = cx.new(|cx| {
            HikSegmentedControl::new(
                "library-kind",
                "Library media type",
                [
                    ("all", "All"),
                    ("movies", "Movies"),
                    ("tv", "TV"),
                    ("watchlist", "Watchlist"),
                ]
                .into_iter()
                .map(|(id, label)| SegmentedItem {
                    id: id.into(),
                    label: label.into(),
                    elem_id: format!("library-kind-{id}").into(),
                    width: None,
                })
                .collect(),
                "all",
                cx,
            )
            .role(SegmentedRole::ValueSelection)
        });
        let search = cx.new(|cx| {
            HikSearch::new(
                "search",
                "Search movies and TV",
                "",
                "Search movies and TV",
                cx,
            )
        });
        Self {
            accounts: vec![],
            titles: vec![],
            feed: FeedState::default(),
            continuing: vec![],
            account_filter: None,
            selected: 0,
            hovered: None,
            hover_job: None,
            selector,
            search,
            kind_filter,
            kind: LibraryKind::All,
            series_names: HashMap::new(),
            series_index: HashMap::new(),
            lookup: search::Lookup::default(),
            query: String::new(),
            scroll: ScrollHandle::new(),
            saved_scroll: Rc::default(),
            last_probe: Rc::default(),
            last_return_epoch: Rc::default(),
            latest_metrics: GridMetrics::default(),
            window: RowWindow::default(),
            card_focus: HashMap::new(),
            continue_focus: HashMap::new(),
            posters: PosterCache::new(MAX_CACHED_POSTERS),
            poster_queue: VecDeque::new(),
            poster_in_flight: HashSet::new(),
            poster_workers: 0,
            rail_backdrops: PosterCache::new(posters::MAX_CACHED_RAIL_BACKDROPS),
            rail_backdrop_queue: VecDeque::new(),
            rail_backdrop_in_flight: HashSet::new(),
            rail_backdrop_workers: 0,
            unmatched_watchlist: UnmatchedWatchlistCache::default(),
            watchlist_metrics: GridMetrics::default(),
            watchlist_window: RowWindow::default(),
            last_watchlist_probe: Rc::default(),
            watchlist_posters: KeyedPosterCache::new(MAX_CACHED_POSTERS),
            watchlist_meta: HashMap::new(),
            watchlist_meta_revision: 0,
            watchlist_poster_queue: VecDeque::new(),
            watchlist_in_flight: HashSet::new(),
            watchlist_poster_workers: 0,
            watchlist_poster_gen: 0,
            watchlist_notify_scheduled: false,
            watchlist_last_notify: None,
            #[cfg(test)]
            watchlist_peak_workers: 0,
            #[cfg(test)]
            watchlist_notify_count: 0,
            generation: 0,
            load_seq: 0,
            batch_seq: 0,
            initial_offset: 0,
            initial_refresh_resumes: true,
            initial_pending: false,
            resumes_loaded: None,
            loading_more_epoch: None,
            more_interrupted: false,
            last_rendered_epoch: 0,
            throughput: jellyfin::ThroughputTracker::default(),
            speed_generation: 0,
            checking: 0,
            hydrating: HashSet::new(),
            source_origin: PageId::Library,
            source_previous_selected: None,
            choice: None,
            quality_prompt: None,
            quality_override: None,
            allow_conversion_once: false,
            restart_from_beginning: false,
            restart_once: false,
            source_layer: Default::default(),
            sign_in_fade: None,
        }
    }

    fn begin_sign_in_fade(&mut self, ui: HikUiSnapshot) {
        self.sign_in_fade = Some((
            Tween::settled_spec(0., ui.motion.content_fade),
            ui.theme_revision,
        ));
    }

    // Wait for the first library response so network time cannot consume the fade.
    // A fast server needs no extra delay. Later poster arrivals share this clock.
    fn entry_opacity(&mut self, ui: HikUiSnapshot, busy: bool, now: Instant) -> Option<f32> {
        let Some((fade, theme)) = &mut self.sign_in_fade else {
            return Some(1.);
        };
        if busy && fade.target() == 0. {
            return None;
        }
        fade.retarget_spec(
            1.,
            ui.motion.content_fade,
            ui.reduced_motion || *theme != ui.theme_revision,
            now,
        );
        if busy || !fade.is_running(now) {
            self.sign_in_fade = None;
            return Some(1.);
        }
        Some(fade.sample(now))
    }

    pub fn render_entry(
        &mut self,
        ui: HikUiSnapshot,
        busy: bool,
        window: &mut Window,
    ) -> Option<f32> {
        let opacity = self.entry_opacity(ui, busy, Instant::now());
        let mut frame = MotionFrame::new();
        frame.track(opacity.is_some_and(|value| value < 1.));
        frame.finish(window);
        opacity
    }

    pub fn bind(&self, window: &Window, cx: &mut Context<Session>) {
        cx.subscribe_in(&self.selector, window, |v, _, _: &SelectChanged, w, cx| {
            v.load(0, w, cx)
        })
        .detach();
        cx.subscribe_in(
            &self.kind_filter,
            window,
            |v, _, _: &SegmentedChanged, w, cx| v.load_filtered(w, cx),
        )
        .detach();
        cx.subscribe_in(&self.search, window, |v, _, q: &SearchSubmitted, w, cx| {
            v.search_library(&q.0, true, w, cx);
        })
        .detach();
        cx.subscribe_in(&self.search, window, |v, _, q: &TextInputChanged, w, cx| {
            v.search_library(&q.0, false, w, cx);
        })
        .detach();
    }

    pub(crate) fn selected_kind(&self, cx: &App) -> LibraryKind {
        LibraryKind::from_id(self.kind_filter.read(cx).selected())
    }

    fn index_series_at(&mut self, index: usize) {
        let Some(title) = self.titles.get(index) else {
            return;
        };
        for (account, movie) in &title.copies {
            if movie.is_series() && !movie.id.is_empty() {
                let key = (*account, movie.id.clone());
                self.series_index.entry(key.clone()).or_insert(index);
                if !movie.title.is_empty()
                    && (self.series_names.len() < 2048 || self.series_names.contains_key(&key))
                {
                    self.series_names.insert(key, movie.title.clone());
                }
            }
        }
    }

    fn remember_series_names(&mut self) {
        self.series_index.clear();
        for index in 0..self.titles.len() {
            self.index_series_at(index);
        }
        for title in &self.titles {
            for (account, movie) in &title.copies {
                if let Some(series_id) = movie.series_id.as_deref().filter(|id| !id.is_empty())
                    && let Some(name) = series_name_from_episode_title(movie)
                {
                    let key = (*account, series_id.to_owned());
                    if self.series_names.len() < 2048 && !self.series_names.contains_key(&key) {
                        self.series_names.insert(key, name.to_owned());
                    }
                }
            }
        }
    }

    fn series_title_index(&self, account: usize, series_id: &str) -> Option<usize> {
        self.series_index
            .get(&(account, series_id.to_owned()))
            .copied()
    }

    fn series_title_for<'a>(&'a self, account: usize, movie: &'a Movie) -> Option<&'a str> {
        if let Some(series_id) = movie.series_id.as_deref().filter(|id| !id.is_empty()) {
            if let Some(name) = self
                .series_names
                .get(&(account, series_id.to_owned()))
                .map(String::as_str)
                .filter(|name| !name.is_empty())
            {
                return Some(name);
            }
            if let Some(idx) = self.series_title_index(account, series_id)
                && let Some(name) = self
                    .titles
                    .get(idx)
                    .and_then(|title| {
                        title
                            .copies
                            .iter()
                            .find(|(s, m)| *s == account && m.is_series() && m.id == series_id)
                            .map(|(_, m)| m.title.as_str())
                    })
                    .filter(|name| !name.is_empty())
            {
                return Some(name);
            }
            if let Some((&(_, _), &idx)) = self
                .series_index
                .iter()
                .find(|((_, id), _)| id == series_id)
                && let Some(name) = self
                    .titles
                    .get(idx)
                    .and_then(|title| {
                        title
                            .copies
                            .iter()
                            .find(|(_, m)| m.is_series() && m.id == series_id)
                            .map(|(_, m)| m.title.as_str())
                    })
                    .filter(|name| !name.is_empty())
            {
                return Some(name);
            }
        }
        series_name_from_episode_title(movie)
    }

    fn series_overview_for(&self, account: usize, movie: &Movie) -> Option<&str> {
        let series_id = movie.series_id.as_deref().filter(|id| !id.is_empty())?;
        let idx = self.series_title_index(account, series_id)?;
        self.titles.get(idx)?.copies.iter().find_map(|(s, m)| {
            (*s == account && m.is_series() && m.id == series_id).then_some(m.overview.as_str())
        })
    }

    pub fn servers(&self) -> Vec<Server> {
        self.accounts.clone()
    }
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn push_account_for_test(&mut self, server: Server) {
        self.accounts.push(server);
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    pub fn restore_focus(&self, w: &mut Window, cx: &mut Context<Session>) {
        let saved = self.saved_scroll.get();
        if self.scroll.offset().y == px(0.) && saved.y < px(0.) {
            self.scroll.set_offset(saved);
        }
        let materialized = self
            .window
            .item_range(self.window.materialized.clone(), self.feed.grid.len());
        let selected_mounted = self
            .feed
            .grid
            .get(materialized.clone())
            .is_some_and(|slice| slice.contains(&self.selected));
        let focus = selected_mounted
            .then(|| {
                self.card_focus
                    .get(&self.selected)
                    .map(|f| f.handle.clone())
            })
            .flatten()
            .or_else(|| {
                self.feed
                    .grid
                    .get(materialized)
                    .and_then(|slice| slice.first())
                    .and_then(|idx| self.card_focus.get(idx).map(|f| f.handle.clone()))
            })
            .unwrap_or_else(|| self.search.focus_handle(cx));
        w.focus(&focus, cx);
    }

    pub(crate) fn refresh_server_selector(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Session>,
        reset_to_all: bool,
    ) {
        let mut items = vec![SelectItem::new("all", "All Servers")];
        for (idx, server) in self.accounts.iter().enumerate() {
            items.push(SelectItem::new(idx.to_string(), server.name.clone()));
        }
        let previous = self
            .selector
            .read(cx)
            .selected()
            .map(|s| s.value)
            .unwrap_or_else(|| "all".into());
        self.selector.update(cx, |s, cx| {
            s.replace_items(items, w, cx)
                .expect("Unique account indices");
            if reset_to_all {
                s.set_by_value("all", cx);
            } else {
                s.set_by_value(&previous, cx);
            }
        });
    }

    pub(crate) fn rename_account(&mut self, account_id: &str, nickname: &str) -> bool {
        let Some(server) = self.accounts.iter_mut().find(|s| s.id == account_id) else {
            return false;
        };
        server.apply_nickname(nickname);
        true
    }

    pub(crate) fn remove_account(
        &mut self,
        account_id: &str,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<(usize, Server)> {
        self.remove_account_opt(account_id, Some(w), cx)
    }

    pub(crate) fn remove_account_opt(
        &mut self,
        account_id: &str,
        w: Option<&mut Window>,
        cx: &mut App,
    ) -> Option<(usize, Server)> {
        let pos = self.accounts.iter().position(|s| s.id == account_id)?;
        let removed = self.accounts.remove(pos);
        self.titles.clear();
        self.continuing.clear();
        self.series_names.clear();
        self.series_index.clear();
        self.account_filter = None;
        self.selected = 0;
        self.cancel_hover();
        self.choice = None;
        self.quality_prompt = None;
        self.source_previous_selected = None;
        self.lookup = Default::default();
        self.feed.reset(self.accounts.len(), None, 0);
        self.initial_offset = 0;
        self.initial_refresh_resumes = true;
        self.initial_pending = !self.accounts.is_empty();
        self.resumes_loaded = None;
        self.generation += 1;
        self.load_seq += 1;
        self.batch_seq += 1;
        self.speed_generation += 1;
        self.hydrating.clear();
        self.loading_more_epoch = None;
        self.more_interrupted = false;
        self.poster_workers = 0;
        self.poster_queue.clear();
        self.poster_in_flight.clear();
        self.rail_backdrop_workers = 0;
        self.rail_backdrop_queue.clear();
        self.rail_backdrop_in_flight.clear();
        self.card_focus.clear();
        self.continue_focus.clear();
        let mut evicted = self.posters.clear();
        evicted.extend(self.rail_backdrops.clear());
        self.drop_unused_posters(evicted, w, cx);
        for art in self.watchlist_posters.clear() {
            art.release(cx);
        }
        self.unmatched_watchlist.invalidate();
        self.watchlist_window = RowWindow::default();
        self.last_watchlist_probe.set(None);
        self.watchlist_meta.clear();
        self.watchlist_meta_revision = self.watchlist_meta_revision.wrapping_add(1);
        self.watchlist_poster_queue.clear();
        self.watchlist_in_flight.clear();
        self.watchlist_poster_workers = 0;
        self.watchlist_poster_gen = self.watchlist_poster_gen.wrapping_add(1);
        self.watchlist_notify_scheduled = false;
        Some((pos, removed))
    }

    /// A season can be marked watched while one of its episodes is being rewatched.
    pub(crate) fn resume_season(&self, account: &str, series_id: &str) -> Option<u32> {
        self.continuing.iter().find_map(|&(index, copy)| {
            let (_, episode) = self.titles.get(index)?.copies.get(copy)?;
            if episode.account() == account
                && episode.series_id.as_deref() == Some(series_id)
                && episode.resume > 0.
            {
                episode.season_number
            } else {
                None
            }
        })
    }

    fn active(&self) -> Option<&Title> {
        self.titles.get(self.selected)
    }
    pub(crate) fn rating_id(&self) -> Option<u64> {
        let movie = &self.active()?.copies.first()?.1;
        if movie.is_series() || movie.is_episode() {
            None
        } else {
            movie.tmdb()
        }
    }

    pub fn source(&self, copy: usize, version: usize) -> Option<(Server, Movie, jellyfin::Source)> {
        let (server, movie) = self.active()?.copies.get(copy)?;
        Some((
            self.accounts.get(*server)?.clone(),
            movie.clone(),
            movie.sources.get(version)?.clone(),
        ))
    }

    #[cfg(test)]
    pub fn update_resume(&mut self, copy: usize, resume: f64) {
        let index = self.selected;
        self.update_resume_at(index, copy, resume, false);
    }
    pub(crate) fn record_playback(&mut self, server: &str, item: &str, resume: f64, ended: bool) {
        if let Some((index, copy)) = self.playback_index(server, item) {
            self.update_resume_at(index, copy, resume, ended);
        }
    }
    pub(crate) fn playback_index(&self, server: &str, item: &str) -> Option<(usize, usize)> {
        let account = self.accounts.iter().position(|s| s.id == server)?;
        self.titles.iter().enumerate().find_map(|(index, t)| {
            t.copies
                .iter()
                .position(|(s, m)| *s == account && m.id == item)
                .map(|copy| (index, copy))
        })
    }
    fn update_resume_at(&mut self, index: usize, copy: usize, resume: f64, ended: bool) {
        let Some(title) = self.titles.get_mut(index) else {
            return;
        };
        let Some((account, movie)) = title.copies.get_mut(copy) else {
            return;
        };
        movie.resume = if !ended
            && resume.is_finite()
            && resume > 0.
            && (movie.duration == 0. || resume < movie.duration)
        {
            resume
        } else {
            0.
        };
        if ended {
            movie.played = true;
        }
        if self.account_filter.is_some_and(|id| id != *account) {
            return;
        }
        self.lookup.update_resume(*account, movie);
        self.continuing.retain(|&(selected, _)| selected != index);
        if movie.resume > 0. {
            self.continuing.insert(0, (index, copy));
        } else if let Some(other) = title.copies.iter().position(|(server, m)| {
            m.resume > 0. && self.account_filter.is_none_or(|id| id == *server)
        }) {
            self.continuing.push((index, other));
        } else if self.selected == index && !self.feed.in_grid.contains(&index) {
            self.selected = self.feed.grid.first().copied().unwrap_or(0);
        }
    }

    fn poster_for(&self, index: usize) -> Option<&Poster> {
        if let Some(poster) = self.posters.get(index) {
            return Some(poster);
        }
        self.posters.get(self.episode_series_index(index)?)
    }

    fn episode_series_index(&self, index: usize) -> Option<usize> {
        let (account, movie) = self.titles.get(index)?.copies.first()?;
        if !movie.is_episode() {
            return None;
        }
        let series_id = movie.series_id.as_deref().filter(|id| !id.is_empty())?;
        self.series_title_index(*account, series_id)
    }

    fn cached_rail_backdrop_index(&self, index: usize) -> Option<usize> {
        if self.rail_backdrops.contains(index) {
            return Some(index);
        }
        let series_index = self.episode_series_index(index)?;
        self.rail_backdrops
            .contains(series_index)
            .then_some(series_index)
    }

    fn rail_artwork(&self, index: usize) -> Option<&Poster> {
        if let Some(cached) = self.cached_rail_backdrop_index(index)
            && let Some(backdrop) = self.rail_backdrops.get(cached)
        {
            return Some(backdrop);
        }
        // Avoid flashing the vertical poster while a known horizontal backdrop is still loading.
        if self.rail_backdrop_target(index).is_some() && !self.rail_backdrops.is_failed(index) {
            return None;
        }
        self.poster_for(index)
    }

    fn drop_unused_posters(
        &self,
        posters: Vec<Poster>,
        mut window: Option<&mut Window>,
        cx: &mut App,
    ) {
        let mut dropped = HashSet::new();
        for poster in posters {
            let id = poster.image.id;
            if !self.posters.any_value(|p| p.image.id == id)
                && !self.rail_backdrops.any_value(|p| p.image.id == id)
                && dropped.insert(id)
            {
                cx.drop_image(poster.image, window.as_deref_mut());
            }
        }
    }

    fn remap_artwork(&mut self, new_titles: &[Title]) -> Vec<Poster> {
        let old_titles = &self.titles;
        let old_series = &self.series_index;
        let new_series = build_series_index(new_titles);
        let mut evicted = self.posters.remap(
            old_titles.len(),
            new_titles.len(),
            |i| poster_keys(&old_titles[i]),
            |i| poster_keys(&new_titles[i]),
            |poster| poster.image.id,
        );
        evicted.extend(self.rail_backdrops.remap(
            old_titles.len(),
            new_titles.len(),
            |i| rail_backdrop_keys(old_titles, old_series, i),
            |i| rail_backdrop_keys(new_titles, &new_series, i),
            |poster| poster.image.id,
        ));
        evicted
    }

    fn remap_continue_focus(&mut self, new_titles: &[Title], new_continuing: &[(usize, usize)]) {
        let mut by_key: HashMap<String, FocusHandle> =
            HashMap::with_capacity(self.continue_focus.len());
        for (old_idx, handle) in self.continue_focus.drain() {
            if let Some((_, movie)) = self.titles.get(old_idx).and_then(|t| t.copies.first()) {
                by_key.insert(title_key(movie), handle);
            }
        }
        for &(new_idx, _) in new_continuing {
            if let Some((_, movie)) = new_titles.get(new_idx).and_then(|t| t.copies.first())
                && let Some(handle) = by_key.remove(&title_key(movie))
            {
                self.continue_focus.insert(new_idx, handle);
            }
        }
    }

    fn rail_backdrop_target(&self, index: usize) -> Option<(usize, String, &'static str)> {
        rail_backdrop_target_in(&self.titles, &self.series_index, index)
    }

    // Discovery can resolve a library ID before it has playback metadata.
    // Reuse the exact same server copy, never another account's position.
    pub(crate) fn watch_progress(&self, server: usize, movie: &Movie) -> Option<f64> {
        let key = title_key(movie);
        let known = self
            .feed
            .title_by_key
            .get(&key)
            .and_then(|&i| self.titles.get(i))
            .and_then(|t| {
                t.copies
                    .iter()
                    .find(|(s, m)| *s == server && m.id == movie.id)
            })
            .map(|(_, m)| m)
            .filter(|m| m.duration > 0.)
            .unwrap_or(movie);
        artwork::progress(known.resume, known.duration)
    }

    fn is_loading_more(&self, epoch: u64) -> bool {
        self.loading_more_epoch == Some(epoch)
    }

    fn needs_continue_focus(&self) -> bool {
        self.continuing
            .iter()
            .any(|(index, _)| !self.continue_focus.contains_key(index))
    }

    fn poster_plan(&self) -> posters::PosterPlan {
        let selected = (self.selected < self.titles.len()).then_some(self.selected);
        let continuing: Vec<usize> = self.continuing.iter().map(|&(index, _)| index).collect();
        plan_poster_targets(selected, &continuing, &self.feed.grid, &self.window)
    }

    fn metrics_with_live_scroll(&self) -> GridMetrics {
        let mut metrics = self.latest_metrics;
        let scroll_y = (-f32::from(self.scroll.offset().y)).max(0.0);
        let max_scroll_y = f32::from(self.scroll.max_offset().y).max(0.0);
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        if viewport_h.is_finite() && viewport_h > 0.0 {
            metrics.viewport_height = viewport_h;
        }
        let delta_y = scroll_y - metrics.scroll_y;
        metrics.scroll_y = scroll_y;
        metrics.max_scroll_y = max_scroll_y;
        metrics.vis_top = (metrics.vis_top + delta_y).max(0.0);
        metrics.vis_bottom = (metrics.vis_top + metrics.viewport_height).max(metrics.vis_top);
        metrics
    }

    fn initial_metrics(
        window: &Window,
        compact: bool,
        sidebar_collapsed: bool,
        shell_layout: ShellLayout,
    ) -> GridMetrics {
        let vp = window.viewport_size();
        let vw = f32::from(vp.width);
        let grid_width = if !vw.is_finite() || vw <= 0.0 {
            GridMetrics::default().grid_width
        } else if compact {
            (vw - 24.0).max(MIN_CARD_WIDTH)
        } else {
            let rail = if !should_autohide_sidebar(vw) && !sidebar_collapsed {
                shell_layout.sidebar + shell_layout.gap
            } else {
                0.0
            };
            let canvas_width = (vw - 2.0 * shell_layout.outer - rail).max(0.0);
            let inset = if canvas_width < 610.0 { 16.0 } else { 24.0 };
            (canvas_width - 2.0 * inset).max(MIN_CARD_WIDTH)
        };
        let layout = CardLayout::for_width(grid_width);
        let raw_vh = f32::from(vp.height);
        let vh = if raw_vh.is_finite() {
            raw_vh.max(layout.card_height)
        } else {
            layout.card_height
        };
        GridMetrics {
            grid_width,
            viewport_height: vh,
            vis_top: 0.0,
            vis_bottom: vh,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
        }
    }

    fn pop_poster_job(&mut self, generation: u64, page: PageId) -> Option<(usize, Server, String)> {
        if self.generation != generation || page != PageId::Library {
            return None;
        }
        while let Some(index) = self.poster_queue.pop_front() {
            if self.posters.contains(index)
                || self.posters.is_failed(index)
                || self.poster_in_flight.contains(&index)
            {
                continue;
            }
            let Some(title) = self.titles.get(index) else {
                continue;
            };
            let Some((server_idx, target_id)) = title
                .copies
                .iter()
                .find_map(|(server_idx, m)| Some((*server_idx, poster_target_id(m)?.to_owned())))
            else {
                continue;
            };
            let Some(server) = self.accounts.get(server_idx).cloned() else {
                continue;
            };
            self.poster_in_flight.insert(index);
            return Some((index, server, target_id));
        }
        None
    }

    fn finish_poster_worker(&mut self, generation: u64) {
        if self.generation == generation {
            self.poster_workers = self.poster_workers.saturating_sub(1);
        }
    }

    pub(crate) fn cancel_hover(&mut self) {
        self.hovered = None;
        self.hover_job = None;
    }

    pub(crate) fn clear_rail_backdrop_queue(&mut self) {
        self.rail_backdrop_queue.clear();
    }

    fn needs_rail_backdrop(&self, index: usize) -> bool {
        self.cached_rail_backdrop_index(index).is_none()
            && !self.rail_backdrops.is_failed(index)
            && !self.rail_backdrop_in_flight.contains(&index)
            && self.rail_backdrop_target(index).is_some()
    }

    fn pop_rail_backdrop_job(
        &mut self,
        generation: u64,
        active: bool,
    ) -> Option<(usize, Server, String, &'static str)> {
        if self.generation != generation {
            return None;
        }
        if !active {
            self.rail_backdrop_queue.clear();
            return None;
        }
        while let Some(index) = self.rail_backdrop_queue.pop_front() {
            if self.cached_rail_backdrop_index(index).is_some()
                || self.rail_backdrops.is_failed(index)
                || self.rail_backdrop_in_flight.contains(&index)
            {
                continue;
            }
            let Some((server_idx, art_id, kind)) = self.rail_backdrop_target(index) else {
                continue;
            };
            let Some(server) = self.accounts.get(server_idx).cloned() else {
                continue;
            };
            self.rail_backdrop_in_flight.insert(index);
            return Some((index, server, art_id, kind));
        }
        None
    }

    fn finish_rail_backdrop_worker(&mut self, generation: u64) {
        if self.generation == generation {
            self.rail_backdrop_workers = self.rail_backdrop_workers.saturating_sub(1);
        }
    }
}

impl Session {
    pub fn connected(&mut self, server: Server, w: &mut Window, cx: &mut Context<Self>) {
        self.connected_batch(vec![server], w, cx);
    }
    pub(crate) fn connected_batch(
        &mut self,
        servers: Vec<Server>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let recovery = self.recovery_sign_in()
            && servers.len() == 1
            && self.watch.retry.accepts_sign_in(&servers[0]);
        if recovery {
            self.watch.retry.signed_in(&servers[0]);
        } else {
            self.form.reset(w, cx);
        }
        let reconnect: Vec<_> = servers
            .iter()
            .filter(|s| s.has_pending_progress())
            .cloned()
            .collect();
        let library = &mut self.library;
        for server in servers {
            if let Some(index) = library.accounts.iter().position(|s| s.id == server.id) {
                let old = std::mem::replace(&mut library.accounts[index], server);
                // A failed vault change may leave the previous device saved.
                // Keep that session usable until it is successfully replaced.
                if old.token() != library.accounts[index].token()
                    && !self.auth.is_session_saved(&old)
                {
                    let guard = self.auth.begin_logout();
                    cx.background_executor()
                        .spawn_blocking(move || {
                            let _guard = guard;
                            old.logout();
                        })
                        .detach();
                }
            } else {
                library.accounts.push(server);
            }
        }
        library.refresh_server_selector(w, cx, !recovery);
        if recovery {
            // Retry must stay explicit. Preserve the selected library, filters,
            // episode context and exact resume point across reauthentication.
            for server in reconnect {
                cx.background_executor()
                    .spawn(async move { server.sync_pending_progress() })
                    .detach();
            }
            w.focus(&self.watch.area, cx);
            cx.notify();
            return;
        }
        library.search.update(cx, |s, cx| s.set_text("", cx));
        library.query.clear();
        library.resumes_loaded = None;
        library.begin_sign_in_fade(HikUiState::snapshot(cx));
        self.details.clear(cx);
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected("library", cx));
        self.discovery.invalidate_connections(cx);
        self.go(PageId::Library, cx);
        if reconnect.is_empty() {
            self.load(0, w, cx);
        } else {
            self.run(
                w,
                cx,
                move || {
                    std::thread::scope(|scope| {
                        for server in &reconnect {
                            scope.spawn(move || server.sync_pending_progress());
                        }
                    });
                    Ok(())
                },
                |view, (), w, cx| {
                    if view.page == PageId::Library {
                        view.load(0, w, cx);
                    }
                },
            );
        }
    }

    pub(super) fn load(&mut self, offset: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.load_library(offset, true, w, cx);
    }

    pub(super) fn load_filtered(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.load_library(0, false, w, cx);
    }

    fn load_library(
        &mut self,
        offset: usize,
        refresh_resumes: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != PageId::Library {
            return;
        }
        self.epoch += 1;
        self.busy = false;

        let selected = self
            .library
            .selector
            .read(cx)
            .selected()
            .and_then(|s| s.value.parse::<usize>().ok());
        let kind = self.library.selected_kind(cx);
        let query = self.library.search.read(cx).text().trim().to_owned();
        let filters = self.discovery.local_filters.clone();
        let server_filter = filters.jellyfin_filter();
        let watchlist = self.watchlist.clone();
        let watchlist_gen = self.watchlist.generation();
        let watchlist_entries = if kind == LibraryKind::Watchlist {
            self.watchlist.entries().to_vec()
        } else {
            Vec::new()
        };

        // Keep existing sidebar titles, Continue Watching, and cached artwork live
        // while the new filter/page fetches off-screen, then swap atomically on commit.
        let fetch_resumes = offset == 0
            && (refresh_resumes
                || self.library.resumes_loaded != Some(selected)
                || self.library.account_filter != selected);

        let library = &mut self.library;
        library.cancel_hover();
        library.lookup = search::Lookup::default();
        library.load_seq += 1;
        let load_seq = library.load_seq;
        library.initial_offset = offset;
        library.initial_refresh_resumes = refresh_resumes;
        library.initial_pending = true;
        library.loading_more_epoch = None;
        library.more_interrupted = false;
        library.last_rendered_epoch = self.epoch;
        library.last_return_epoch.set(Some(self.epoch));

        let mut staged_feed = FeedState::default();
        staged_feed.reset(library.accounts.len(), selected, offset);
        staged_feed.filters = filters;
        staged_feed.kind = kind;
        staged_feed.watchlist = watchlist;

        let servers = library.servers();
        let requests = staged_feed.next_requests();
        let request_query = query.clone();
        let kind_str = kind.as_str();
        let discovery_indexes: Vec<Option<Arc<jellyfin::DiscoveryIndex>>> =
            if kind == LibraryKind::Watchlist {
                servers
                    .iter()
                    .map(|server| Some(self.discovery.index_for(&server.id)))
                    .collect()
            } else {
                vec![None; servers.len()]
            };

        self.run(
            w,
            cx,
            move || {
                let per_server: Vec<_> = std::thread::scope(|scope| {
                    let handles: Vec<_> = requests
                        .into_iter()
                        .filter_map(|(i, start_offset)| {
                            let server = servers.get(i)?;
                            let filter = &server_filter;
                            let query = request_query.as_str();
                            let wl_entries = watchlist_entries.as_slice();
                            let discovery_index = discovery_indexes.get(i).and_then(Option::as_ref);
                            Some(scope.spawn(move || {
                                let (titles_res, server_favorites) = if kind
                                    == LibraryKind::Watchlist
                                {
                                    let query_lower = query.trim().to_ascii_lowercase();
                                    let mut seen = HashSet::new();
                                    let mut items = Vec::new();
                                    let mut favs = Vec::new();
                                    let mut fav_tmdb = HashSet::new();
                                    match server.favorite_items() {
                                        Ok(list) => {
                                            for movie in list {
                                                if seen.insert(movie.id.clone()) {
                                                    if let Some(tmdb) = movie.tmdb() {
                                                        fav_tmdb.insert((tmdb, movie.is_series()));
                                                    }
                                                    favs.push(movie.clone());
                                                    items.push(movie);
                                                }
                                            }
                                            // Resolve local-only watchlist entries not yet favorited on Jellyfin:
                                            // 1. Collect direct Jellyfin item IDs already known for this server.
                                            // 2. Resolve TMDB movie + series IDs in O(1) via single-flight DiscoveryIndex.
                                            // 3. Batch-fetch all matched IDs via chunked GET /Items?Ids=...
                                            //    (which handles both Movies and Series cleanly).
                                            let mut needed_ids = Vec::new();
                                            let mut queued_ids: HashSet<String> = seen.clone();
                                            let mut tmdb_queries: Vec<(u64, bool)> = Vec::new();
                                            let mut queued_tmdb: HashSet<(u64, bool)> =
                                                HashSet::new();
                                            for entry in wl_entries {
                                                for item_id in entry.items_on(&server.id) {
                                                    if queued_ids.insert(item_id.to_owned()) {
                                                        needed_ids.push(item_id.to_owned());
                                                    }
                                                }
                                                if let Some(tmdb) = entry.tmdb.filter(|&id| id > 0)
                                                    && !fav_tmdb.contains(&(tmdb, entry.tv))
                                                    && queued_tmdb.insert((tmdb, entry.tv))
                                                {
                                                    tmdb_queries.push((tmdb, entry.tv));
                                                }
                                            }
                                            if !tmdb_queries.is_empty()
                                                && let Some(index) = discovery_index
                                                && let Ok(resolved_ids) =
                                                    server.discovery_item_ids(index, &tmdb_queries)
                                            {
                                                for item_id in resolved_ids {
                                                    if queued_ids.insert(item_id.clone()) {
                                                        needed_ids.push(item_id);
                                                    }
                                                }
                                            }
                                            if !needed_ids.is_empty()
                                                && let Ok(fetched) =
                                                    server.items_by_ids(&needed_ids)
                                            {
                                                for movie in fetched {
                                                    if seen.insert(movie.id.clone()) {
                                                        items.push(movie);
                                                    }
                                                }
                                            }
                                            if !query_lower.is_empty() {
                                                items.retain(|m| {
                                                    m.title
                                                        .to_ascii_lowercase()
                                                        .contains(&query_lower)
                                                });
                                            }
                                            (Ok((items, 0)), favs)
                                        }
                                        Err(err) => (Err(err), Vec::new()),
                                    }
                                } else {
                                    (
                                        server.library_titles_page(
                                            start_offset,
                                            query,
                                            kind_str,
                                            filter,
                                        ),
                                        Vec::new(),
                                    )
                                };
                                match titles_res {
                                    Ok((list, raw_len)) => {
                                        // Watchlist results combine favorites and separately
                                        // resolved items, outside the usual paged list path.
                                        if kind == LibraryKind::Watchlist {
                                            for movie in &list {
                                                server.record_movie_tags(movie);
                                            }
                                        }
                                        let in_progress = if fetch_resumes {
                                            server
                                                .resume_movies()
                                                .ok()
                                                .unwrap_or_else(|| {
                                                    list.iter()
                                                        .filter(|movie| {
                                                            movie.resume > 0. && !movie.is_series()
                                                        })
                                                        .cloned()
                                                        .collect()
                                                })
                                                .into_iter()
                                                .map(|m| (i, m))
                                                .collect()
                                        } else {
                                            Vec::new()
                                        };
                                        (
                                            PageOutcome {
                                                server: i,
                                                result: Ok((list, raw_len)),
                                            },
                                            in_progress,
                                            server_favorites,
                                        )
                                    }
                                    Err(err) => (
                                        PageOutcome {
                                            server: i,
                                            result: Err(format!("{} · {err}", server.name)),
                                        },
                                        Vec::new(),
                                        Vec::new(),
                                    ),
                                }
                            }))
                        })
                        .collect();
                    handles.into_iter().filter_map(|h| h.join().ok()).collect()
                });
                let mut outcomes = Vec::with_capacity(per_server.len());
                let mut resumes = Vec::new();
                let mut favorites = Vec::new();
                for (outcome, server_resumes, server_favs) in per_server {
                    outcomes.push(outcome);
                    resumes.extend(server_resumes);
                    favorites.extend(server_favs);
                }
                Ok((load_seq, staged_feed, outcomes, resumes, favorites))
            },
            move |view,
                  (load_seq, mut new_feed, outcomes, fetched_resumes, fetched_favorites),
                  w,
                  cx| {
                if view.library.load_seq != load_seq {
                    return;
                }
                if !fetched_favorites.is_empty() && view.watchlist.generation() == watchlist_gen {
                    view.watchlist.merge_jellyfin_favorites(&fetched_favorites);
                    new_feed.watchlist = view.watchlist.clone();
                }
                let succeeded: HashSet<usize> = outcomes
                    .iter()
                    .filter(|o| o.result.is_ok())
                    .map(|o| o.server)
                    .collect();
                let mut new_titles = Vec::new();
                let summary = new_feed.apply_batch_pages(
                    outcomes,
                    &mut new_titles,
                    |copies| Title { copies },
                    |title| &mut title.copies,
                );
                if kind == LibraryKind::Watchlist {
                    // Direct favorite + watchlist lookup already fetched every matching title.
                    new_feed.mark_all_exhausted();
                }
                let mut resumes = if fetch_resumes {
                    fetched_resumes
                } else {
                    Vec::new()
                };
                if !fetch_resumes {
                    resumes.extend(
                        view.library
                            .continuing
                            .iter()
                            .filter_map(|&(i, copy)| view.library.titles.get(i)?.copies.get(copy))
                            .filter(|(s, _)| selected.is_none_or(|id| id == *s))
                            .cloned(),
                    );
                } else if view.library.account_filter == selected {
                    // Preserve continuing entries for servers whose refresh errored.
                    resumes.extend(
                        view.library
                            .continuing
                            .iter()
                            .filter_map(|&(i, copy)| view.library.titles.get(i)?.copies.get(copy))
                            .filter(|(s, _)| {
                                selected.is_none_or(|id| id == *s) && !succeeded.contains(s)
                            })
                            .cloned(),
                    );
                }
                let new_continuing = new_feed.merge_resumes(
                    resumes,
                    &mut new_titles,
                    |copies| Title { copies },
                    |title| &mut title.copies,
                );
                let prev_selected =
                    view.library
                        .titles
                        .get(view.library.selected)
                        .and_then(|title| {
                            let copies: Vec<MovieCopy> = title
                                .copies
                                .iter()
                                .filter(|(s, _)| selected.is_none_or(|id| id == *s))
                                .cloned()
                                .collect();
                            let (_, first) = copies.first()?;
                            Some((title_key(first), copies))
                        });
                let new_selected = match prev_selected {
                    Some((key, _)) if new_feed.title_by_key.contains_key(&key) => {
                        new_feed.title_by_key[&key]
                    }
                    Some((key, copies)) if !refresh_resumes => {
                        let idx = new_titles.len();
                        new_titles.push(Title { copies });
                        new_feed.title_by_key.insert(key, idx);
                        idx
                    }
                    _ => new_feed.grid.first().copied().unwrap_or(0),
                };

                let evicted = view.library.remap_artwork(&new_titles);
                view.library
                    .remap_continue_focus(&new_titles, &new_continuing);

                let compact = view.shell.is_compact();
                let sidebar_collapsed = view.preferences.snapshot().sidebar_collapsed;
                let shell_layout = ShellLayout::for_theme(HikUiState::snapshot(cx).theme_id);
                let library = &mut view.library;
                library.initial_pending = false;
                if fetch_resumes && !succeeded.is_empty() {
                    library.resumes_loaded = Some(selected);
                }
                library.account_filter = selected;
                library.kind = kind;
                library.query = query;
                library.source_previous_selected = None;
                library.generation += 1;
                library.batch_seq = 1;
                library.poster_workers = 0;
                library.poster_queue.clear();
                library.poster_in_flight.clear();
                library.rail_backdrop_workers = 0;
                library.rail_backdrop_queue.clear();
                library.rail_backdrop_in_flight.clear();
                library.card_focus.clear();
                library.feed = new_feed;
                library.titles = new_titles;
                library.continuing = new_continuing;
                library.selected = new_selected;
                library.cancel_hover();
                library.remember_series_names();
                library.saved_scroll.set(Point::default());
                library.scroll.set_offset(Default::default());
                library.last_probe.set(None);
                library.last_watchlist_probe.set(None);
                if refresh_resumes {
                    library.watchlist_posters.clear_failed();
                }
                library.latest_metrics =
                    Library::initial_metrics(w, compact, sidebar_collapsed, shell_layout);
                library.window = compute_window(library.feed.grid.len(), library.latest_metrics);
                library.drop_unused_posters(evicted, Some(w), cx);

                if !summary.errors.is_empty() {
                    view.fail(summary.errors.join("  ·  "), cx);
                }
                if !cfg!(test) && fetch_resumes && !succeeded.is_empty() {
                    view.sync_watchlist_from_servers(cx);
                }
                view.sync_after_data_change(w, cx);
                // Edits may have arrived while a new account or filter was loading.
                let text = view.library.search.read(cx).text().to_owned();
                if text.trim() != view.library.query {
                    view.search_library(&text, false, w, cx);
                }
            },
        );
    }

    pub(crate) fn refresh_watchlist_view_if_stale(
        &mut self,
        displayed: PageId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if displayed != PageId::Library {
            return;
        }
        let mut reloaded = false;
        if self.library.kind == LibraryKind::Watchlist
            && !self.library.initial_pending
            && !self.busy
            && !self.library.is_empty()
            && self.library.feed.watchlist.version() != self.watchlist.version()
        {
            self.library.feed.watchlist = self.watchlist.clone();
            self.load_filtered(w, cx);
            reloaded = true;
        }
        if self.library.selected_kind(cx) == LibraryKind::Watchlist
            && self.sync_unmatched_watchlist_cache()
            && !reloaded
            && !self.library.initial_pending
        {
            self.sync_watchlist_window_from_library();
            if self.library.kind == LibraryKind::Watchlist {
                self.fetch_watchlist_posters(cx);
            }
        }
    }

    pub(crate) fn restore_episode_selection(&mut self) {
        if self
            .library
            .active()
            .is_some_and(|t| t.copies.first().is_some_and(|(_, m)| m.is_episode()))
        {
            if let Some(prev) = self.library.source_previous_selected.take()
                && self
                    .library
                    .titles
                    .get(prev)
                    .and_then(|t| t.copies.first())
                    .is_some_and(|(_, m)| !m.is_episode())
            {
                self.library.selected = prev;
            } else if let Some(&first) = self.library.feed.grid.first() {
                self.library.selected = first;
            }
        } else {
            self.library.source_previous_selected = None;
        }
    }

    pub(super) fn library_return(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Library {
            return;
        }
        self.library.last_rendered_epoch = self.epoch;
        self.library.last_return_epoch.set(Some(self.epoch));
        if self.library.is_empty() && self.library.titles.is_empty() {
            return;
        }
        self.restore_episode_selection();
        if let Some(in_flight) = self.library.loading_more_epoch
            && in_flight != self.epoch
        {
            self.library.loading_more_epoch = None;
            self.library.more_interrupted = true;
        }
        if self.library.initial_pending {
            if !self.busy && !self.library.is_empty() {
                self.load_library(
                    self.library.initial_offset,
                    self.library.initial_refresh_resumes,
                    w,
                    cx,
                );
            }
            return;
        }
        if self.library.kind == LibraryKind::Watchlist
            && self.library.feed.watchlist.version() != self.watchlist.version()
        {
            self.library.feed.watchlist = self.watchlist.clone();
            if !self.busy && !self.library.is_empty() {
                self.load_filtered(w, cx);
                return;
            }
        }
        if self.library.lookup.interrupted(self.epoch) {
            let text = self.library.search.read(cx).text().to_owned();
            self.search_library(&text, true, w, cx);
        }
        let saved = self.library.saved_scroll.get();
        if self.library.scroll.offset().y == px(0.) && saved.y < px(0.) {
            self.library.scroll.set_offset(saved);
        }
        self.library.last_probe.set(None);
        self.library.last_watchlist_probe.set(None);
        self.sync_after_data_change(w, cx);
        let resume_more = self.library.more_interrupted
            || should_load_more(
                self.library.latest_metrics,
                self.library.feed.grid.len(),
                self.library.feed.has_more(),
                self.busy,
                self.library.is_loading_more(self.epoch),
            );
        self.library.more_interrupted = false;
        if resume_more {
            self.load_more(w, cx);
        }
        cx.notify();
    }

    fn load_more(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Library
            || self.busy
            || self.library.is_empty()
            || self.library.initial_pending
            || self.library.is_loading_more(self.epoch)
            || !self.library.feed.has_more()
        {
            return;
        }
        let requests = self.library.feed.next_requests();
        if requests.is_empty() {
            return;
        }
        let servers = self.library.servers();
        let query = self.library.query.clone();
        let kind_str = self.library.kind.as_str();
        let server_filter = self.library.feed.filters.jellyfin_filter();
        let generation = self.library.generation;
        let epoch = self.epoch;
        self.library.loading_more_epoch = Some(epoch);
        self.library.more_interrupted = false;

        let task = cx.background_executor().spawn(async move {
            search::fetch_batch(&servers, requests, &query, kind_str, &server_filter)
        });

        cx.spawn_in(w, async move |this, cx| {
            let outcomes = task.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |view, cx| {
                    if view.library.generation != generation {
                        return;
                    }
                    if view.page != PageId::Library || view.epoch != epoch {
                        if view.library.loading_more_epoch == Some(epoch) {
                            view.library.loading_more_epoch = None;
                            view.library.more_interrupted = true;
                        }
                        return;
                    }
                    view.library.loading_more_epoch = None;
                    view.library.batch_seq += 1;
                    let was_empty = view.library.feed.grid.is_empty();
                    let summary = view.library.feed.apply_batch_pages(
                        outcomes,
                        &mut view.library.titles,
                        |copies| Title { copies },
                        |title| &mut title.copies,
                    );
                    view.library.remember_series_names();
                    if was_empty
                        && view.library.titles.get(view.library.selected).is_none()
                        && let Some(&idx) = view.library.feed.grid.first()
                    {
                        view.library.selected = idx;
                    }
                    if !summary.errors.is_empty() {
                        view.fail(summary.errors.join("  ·  "), cx);
                    }
                    view.sync_after_data_change(w, cx);
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn sync_after_data_change(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let metrics = self.library.metrics_with_live_scroll();
        self.library.latest_metrics = metrics;
        self.library.window = compute_window(self.library.feed.grid.len(), metrics);
        if self.library.kind == LibraryKind::Watchlist
            || self.library.selected_kind(cx) == LibraryKind::Watchlist
        {
            self.sync_unmatched_watchlist_cache();
            self.sync_watchlist_window_from_library();
            if self.library.kind == LibraryKind::Watchlist && !self.library.initial_pending {
                self.fetch_watchlist_posters(cx);
            }
        }
        self.ensure_window_focus(w, cx);
        self.ensure_continue_focus(cx);
        self.sync_posters(w, cx);
        if self.library.feed.grid.is_empty()
            && (self.library.feed.filters.active() || self.library.feed.kind != LibraryKind::All)
        {
            self.load_more(w, cx);
        }
    }

    fn sync_library_viewport(
        &mut self,
        generation: u64,
        metrics: GridMetrics,
        scrolled_down: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != PageId::Library || self.library.generation != generation {
            return;
        }
        if self.library.last_rendered_epoch != self.epoch {
            self.library_return(w, cx);
            if self.library.generation != generation || self.busy {
                return;
            }
        }
        let item_count = self.library.feed.grid.len();
        let (metrics, scroll_update) =
            reanchor_metrics_on_resize(item_count, &self.library.window, metrics);
        if let Some(scroll_y) = scroll_update {
            let offset = gpui::point(px(0.), px(-scroll_y));
            self.library.scroll.set_offset(offset);
            self.library.saved_scroll.set(offset);
            if let Some(mut observed) = self.library.last_probe.get() {
                observed.scroll_y = scroll_y.round() as i32;
                self.library.last_probe.set(Some(observed));
            }
        }
        self.library.latest_metrics = metrics;
        let mut changed = false;
        if self.library.needs_continue_focus() {
            self.ensure_continue_focus(cx);
            changed = true;
        }
        let next_window = compute_window(item_count, metrics);
        if next_window != self.library.window {
            let items_changed = next_window.layout.cols != self.library.window.layout.cols
                || next_window.visible != self.library.window.visible
                || next_window.materialized != self.library.window.materialized
                || next_window.poster_keep != self.library.window.poster_keep;
            self.library.window = next_window;
            if items_changed {
                if let Some(hovered) = self.library.hovered {
                    let range = self.library.window.item_range(
                        self.library.window.visible.clone(),
                        self.library.feed.grid.len(),
                    );
                    if !self.library.feed.grid[range].contains(&hovered) {
                        self.library.cancel_hover();
                    }
                }
                self.ensure_window_focus(w, cx);
                self.sync_posters(w, cx);
            }
            changed = true;
        }
        if scrolled_down {
            self.library.feed.resume_on_scroll();
        }
        if should_load_more(
            metrics,
            item_count,
            self.library.feed.has_more(),
            self.busy,
            self.library.is_loading_more(self.epoch),
        ) {
            self.load_more(w, cx);
        }
        if changed {
            cx.notify();
        }
    }

    fn ensure_window_focus(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let mut keep = HashSet::new();
        let range = self.library.window.item_range(
            self.library.window.materialized.clone(),
            self.library.feed.grid.len(),
        );
        for &index in &self.library.feed.grid[range] {
            keep.insert(index);
        }
        if self.library.feed.in_grid.contains(&self.library.selected) {
            keep.insert(self.library.selected);
        }

        self.library
            .card_focus
            .retain(|index, entry| keep.contains(index) || entry.handle.is_focused(w));

        for index in keep {
            self.library.card_focus.entry(index).or_insert_with(|| {
                let handle = cx.focus_handle().tab_stop(true);
                let focused =
                    cx.on_focus(&handle, w, move |view, w, cx| view.highlight(index, w, cx));
                CardFocus {
                    handle,
                    _focused: focused,
                }
            });
        }
    }

    fn ensure_continue_focus(&mut self, cx: &mut Context<Self>) {
        let keep: HashSet<usize> = self
            .library
            .continuing
            .iter()
            .map(|&(index, _)| index)
            .collect();
        self.library
            .continue_focus
            .retain(|index, _| keep.contains(index));
        for index in keep {
            self.library
                .continue_focus
                .entry(index)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
    }

    fn sync_posters(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let plan = self.library.poster_plan();
        let evicted = self.library.posters.prune(&plan.retain, &plan.pinned);
        self.library.drop_unused_posters(evicted, Some(w), cx);
        self.sync_rail_backdrop(w, cx);

        self.library.poster_queue.clear();
        for index in plan.priority_fetch {
            let has_poster = self
                .library
                .titles
                .get(index)
                .is_some_and(|t| t.copies.iter().any(|(_, m)| poster_target_id(m).is_some()));
            if has_poster
                && !self.library.posters.contains(index)
                && !self.library.posters.is_failed(index)
                && !self.library.poster_in_flight.contains(&index)
            {
                self.library.poster_queue.push_back(index);
            }
        }

        self.spawn_poster_workers(w, cx);
    }

    fn prioritize_selected_poster(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.library.posters.touch(index) {
            return;
        }
        let has_poster = self
            .library
            .titles
            .get(index)
            .is_some_and(|t| t.copies.iter().any(|(_, m)| poster_target_id(m).is_some()));
        if has_poster
            && !self.library.posters.is_failed(index)
            && !self.library.poster_in_flight.contains(&index)
        {
            self.library.poster_queue.retain(|&queued| queued != index);
            self.library.poster_queue.push_front(index);
            self.spawn_poster_workers(w, cx);
        }
    }

    fn spawn_poster_workers(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Library || self.library.poster_queue.is_empty() {
            return;
        }

        let generation = self.library.generation;
        let to_spawn = MAX_POSTER_WORKERS
            .saturating_sub(self.library.poster_workers)
            .min(self.library.poster_queue.len());
        for _ in 0..to_spawn {
            self.library.poster_workers += 1;
            let executor = cx.background_executor().clone();
            let renderer = cx.svg_renderer();
            cx.spawn_in(w, async move |this, cx| {
                loop {
                    let next = cx.update(|_, cx| {
                        this.update(cx, |view, _| {
                            view.library.pop_poster_job(generation, view.page)
                        })
                    });
                    let Ok(Ok(Some((index, server, movie_id)))) = next else {
                        let _ = cx.update(|_, cx| {
                            let _ = this.update(cx, |view, _| {
                                view.library.finish_poster_worker(generation);
                            });
                        });
                        break;
                    };
                    let renderer = renderer.clone();
                    let decoded = executor
                        .spawn(async move {
                            let bytes = server.poster(&movie_id).ok()?;
                            Poster::decode(bytes, renderer)
                        })
                        .await;
                    let committed = cx.update(|w, cx| {
                        this.update(cx, |view, cx| {
                            view.commit_poster(generation, index, decoded, w, cx);
                        })
                    });
                    if !matches!(committed, Ok(Ok(()))) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn commit_poster(
        &mut self,
        generation: u64,
        index: usize,
        decoded: Option<Poster>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.generation != generation {
            if let Some(image) = decoded {
                cx.drop_image(image.image, Some(w));
            }
            return;
        }
        self.library.poster_in_flight.remove(&index);
        let Some(image) = decoded else {
            self.library.posters.mark_failed(index);
            return;
        };
        let plan = self.library.poster_plan();
        if !plan.retain.contains(&index) && !plan.pinned.contains(&index) {
            cx.drop_image(image.image, Some(w));
            return;
        }
        let evicted = self
            .library
            .posters
            .insert(index, image, &plan.retain, &plan.pinned);
        self.library.drop_unused_posters(evicted, Some(w), cx);
        if self.page == PageId::Library {
            cx.notify();
        }
    }

    pub(crate) fn library_rail_page(&self, cx: &App) -> bool {
        match self.page {
            PageId::Library | PageId::Series | PageId::Tickets | PageId::Requests => true,
            PageId::Details => !self.browsing_discovery(cx),
            _ => false,
        }
    }

    fn library_sidebar_visible(&self, w: &Window) -> bool {
        if self.shell.is_compact() || self.quitting {
            return false;
        }
        let vw = f32::from(w.viewport_size().width);
        if should_autohide_sidebar(vw) {
            self.rail_presence.is_rendered(w)
        } else {
            !self.preferences.snapshot().sidebar_collapsed
        }
    }

    fn rail_preview_index(&self) -> Option<usize> {
        let index = if self.page == PageId::Sources
            && self
                .library
                .active()
                .is_some_and(|t| t.copies.first().is_some_and(|(_, m)| m.is_episode()))
        {
            self.library
                .source_previous_selected
                .filter(|&i| {
                    self.library
                        .titles
                        .get(i)
                        .and_then(|t| t.copies.first())
                        .is_some_and(|(_, m)| !m.is_episode())
                })
                .unwrap_or(self.library.selected)
        } else {
            self.library.selected
        };
        (index < self.library.titles.len()).then_some(index)
    }

    pub(crate) fn sync_rail_backdrop_if_needed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.library_rail_page(cx) || !self.library_sidebar_visible(w) {
            self.library.rail_backdrop_queue.clear();
            return;
        }
        let needs_work = !self.library.rail_backdrop_queue.is_empty()
            || self
                .rail_preview_index()
                .is_some_and(|index| self.library.needs_rail_backdrop(index));
        if needs_work {
            self.sync_rail_backdrop(w, cx);
        }
    }

    pub(crate) fn sync_rail_backdrop(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.library.rail_backdrop_queue.clear();

        if !self.library_rail_page(cx) || !self.library_sidebar_visible(w) {
            return;
        }
        let Some(index) = self.rail_preview_index() else {
            return;
        };
        if let Some(cached) = self.library.cached_rail_backdrop_index(index) {
            self.library.rail_backdrops.touch(cached);
            return;
        }
        if !self.library.needs_rail_backdrop(index) {
            return;
        }
        self.library.rail_backdrop_queue.push_back(index);

        let generation = self.library.generation;
        let to_spawn = posters::MAX_RAIL_BACKDROP_WORKERS
            .saturating_sub(self.library.rail_backdrop_workers)
            .min(self.library.rail_backdrop_queue.len());
        for _ in 0..to_spawn {
            self.library.rail_backdrop_workers += 1;
            let executor = cx.background_executor().clone();
            let renderer = cx.svg_renderer();
            cx.spawn_in(w, async move |this, cx| {
                loop {
                    let next = cx.update(|w, cx| {
                        this.update(cx, |view, cx| {
                            let active =
                                view.library_rail_page(cx) && view.library_sidebar_visible(w);
                            view.library.pop_rail_backdrop_job(generation, active)
                        })
                    });
                    let Ok(Ok(Some((index, server, art_id, kind)))) = next else {
                        let _ = cx.update(|_, cx| {
                            let _ = this.update(cx, |view, _| {
                                view.library.finish_rail_backdrop_worker(generation);
                            });
                        });
                        break;
                    };
                    let renderer = renderer.clone();
                    let decoded = executor
                        .spawn(async move {
                            let bytes = server.art(&art_id, kind, 780).ok()?;
                            Poster::decode(bytes, renderer)
                        })
                        .await;
                    let committed = cx.update(|w, cx| {
                        this.update(cx, |view, cx| {
                            view.commit_rail_backdrop(generation, index, decoded, w, cx);
                        })
                    });
                    if !matches!(committed, Ok(Ok(()))) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn commit_rail_backdrop(
        &mut self,
        generation: u64,
        index: usize,
        decoded: Option<Poster>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.generation != generation {
            if let Some(image) = decoded {
                cx.drop_image(image.image, Some(w));
            }
            return;
        }
        self.library.rail_backdrop_in_flight.remove(&index);
        let pinned = self.rail_preview_index();
        let affects_preview = pinned == Some(index)
            || pinned.is_some_and(|p| self.library.episode_series_index(p) == Some(index));
        let Some(image) = decoded else {
            self.library.rail_backdrops.mark_failed(index);
            if self.library_rail_page(cx) && self.library_sidebar_visible(w) && affects_preview {
                cx.notify();
            }
            return;
        };
        if index >= self.library.titles.len()
            || !self.library_rail_page(cx)
            || !self.library_sidebar_visible(w)
        {
            cx.drop_image(image.image, Some(w));
            return;
        }
        let pinned_key = pinned.map(|p| self.library.cached_rail_backdrop_index(p).unwrap_or(p));
        let evicted = self
            .library
            .rail_backdrops
            .insert_lru(index, image, pinned_key);
        self.library.drop_unused_posters(evicted, Some(w), cx);
        if affects_preview {
            cx.notify();
        }
    }

    fn hover_library_card(
        &mut self,
        index: usize,
        hovered: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if self.library.hovered == Some(index) {
                self.library.cancel_hover();
            }
            return;
        }
        if self.page != PageId::Library || index >= self.library.titles.len() {
            self.library.cancel_hover();
            return;
        }
        if index == self.library.selected {
            self.library.cancel_hover();
            return;
        }
        if self.library.hovered == Some(index) && self.library.hover_job.is_some() {
            return;
        }
        self.library.hovered = Some(index);
        let generation = self.library.generation;
        let epoch = self.epoch;
        let executor = cx.background_executor().clone();
        self.library.hover_job = Some(cx.spawn_in(w, async move |this, cx| {
            executor.timer(HOVER_DEBOUNCE).await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.page == PageId::Library
                        && v.epoch == epoch
                        && v.library.generation == generation
                        && v.library.hovered == Some(index)
                    {
                        v.library.hover_job = None;
                        v.highlight(index, w, cx);
                    }
                });
            });
        }));
    }

    fn highlight(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.library.cancel_hover();
        if self.page != PageId::Library
            || index == self.library.selected
            || index >= self.library.titles.len()
        {
            return;
        }
        self.library.selected = index;
        self.prioritize_selected_poster(index, w, cx);
        self.sync_rail_backdrop(w, cx);
        cx.notify();
    }

    pub(super) fn displayed_page(&self) -> PageId {
        if self.page == PageId::Sources {
            self.library.source_origin
        } else if self.page == PageId::Request {
            self.request_origin()
        } else {
            self.page
        }
    }
    pub(super) fn sources_open(&self) -> bool {
        self.page == PageId::Sources && self.library.source_layer.strong_count() > 0
    }
    pub(super) fn selected_poster(&self) -> Option<Poster> {
        self.library.poster_for(self.library.selected).cloned()
    }
    pub(crate) fn active_quality_mode(&self) -> jellyfin::QualityMode {
        self.library.quality_override.unwrap_or_else(|| {
            jellyfin::QualityMode::from_original_quality(
                self.preferences.snapshot().original_quality,
            )
        })
    }
    fn proceed_to_play(&mut self, ci: usize, si: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some((_, mut movie, _)) = self.library.source(ci, si) else {
            return;
        };
        if self.library.starting_from_beginning() {
            movie.resume = 0.;
        }
        if !self.watch.retry.is_active()
            && should_prompt_cinema(self.preferences.snapshot().cinema.enabled, &movie)
        {
            self.library.choice = Some((ci, si));
            cx.notify();
        } else {
            self.start(ci, si, w, cx);
        }
    }
    pub(super) fn choose_source_from_start(
        &mut self,
        ci: usize,
        si: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.library.restart_once = true;
        self.choose_source(ci, si, w, cx);
    }
    pub(super) fn choose_source(
        &mut self,
        ci: usize,
        si: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((server, movie, _)) = self.library.source(ci, si) else {
            return;
        };
        let mode = self.active_quality_mode();
        let estimate = self.library.throughput.estimate(&server.id, Instant::now());
        match jellyfin::assess_source(mode, &movie.sources, si, estimate) {
            jellyfin::SourceAdvice::AutoPreferLowerCopy {
                alternative_index,
                budget_bps,
            } => {
                self.library.quality_prompt = Some(QualityPrompt::BandwidthLimit {
                    copy: ci,
                    version: si,
                    alternative: Some(alternative_index),
                    budget_bps,
                    estimated_mbps: estimate.map_or(0.0, |e| e.mbps()),
                });
                cx.notify();
            }
            jellyfin::SourceAdvice::AutoNeedsTranscode { budget_bps } => {
                self.library.quality_prompt = Some(QualityPrompt::BandwidthLimit {
                    copy: ci,
                    version: si,
                    alternative: None,
                    budget_bps,
                    estimated_mbps: estimate.map_or(0.0, |e| e.mbps()),
                });
                cx.notify();
            }
            jellyfin::SourceAdvice::OriginalLikelyToBuffer { budget_bps } => {
                self.library.quality_prompt = Some(QualityPrompt::OriginalBuffering {
                    copy: ci,
                    version: si,
                    budget_bps,
                    estimated_mbps: estimate.map_or(0.0, |e| e.mbps()),
                });
                cx.notify();
            }
            jellyfin::SourceAdvice::DirectPlayReady
            | jellyfin::SourceAdvice::UnverifiedDirectPlay => {
                self.proceed_to_play(ci, si, w, cx);
            }
        }
    }
    pub(crate) fn close_sources(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.watch.retry.end_source_picker();
        if self.page != PageId::Sources {
            return;
        }
        if self.shell.overlays().is_open(cx.entity_id(), cx) {
            self.shell.overlays().dismiss(w, cx);
        }
        self.library.choice = None;
        self.library.quality_prompt = None;
        self.library.quality_override = None;
        self.library.allow_conversion_once = false;
        self.library.restart_from_beginning = false;
        self.library.restart_once = false;
        self.library.speed_generation += 1;
        self.library.hydrating.clear();
        self.library.throughput.cancel_measuring();
        self.restore_episode_selection();
        self.page = self.library.source_origin;
        self.epoch += 1;
        self.busy = false;
        self.error = None;
        match self.page {
            PageId::Details => self.load_art(cx),
            PageId::Series => self.resume_series_after_sources(w, cx),
            PageId::Player => w.focus(&self.shell.focus_handle(cx), cx),
            PageId::Discovery => self.return_discovery(w, cx),
            PageId::Tickets | PageId::Requests | PageId::Request => {}
            _ => self.library_return(w, cx),
        }
        cx.notify();
    }
    pub(crate) fn show_sources(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if index >= self.library.titles.len() {
            return;
        }
        if let Some(movie) = self.library.titles[index].copies.first().map(|(_, m)| m)
            && movie.is_series()
        {
            let movie = movie.clone();
            self.open_library_series(index, movie, w, cx);
            return;
        }
        if !(matches!(
            self.page,
            PageId::Library
                | PageId::Details
                | PageId::Series
                | PageId::Discovery
                | PageId::Requests
                | PageId::Tickets
                | PageId::Request
        ) || self.page == PageId::Player && self.watch.retry.is_active())
        {
            return;
        }
        self.library.source_previous_selected =
            (self.library.selected != index).then_some(self.library.selected);
        self.library.source_origin = self.page;
        self.library.choice = None;
        self.library.quality_prompt = None;
        self.library.quality_override = None;
        self.library.allow_conversion_once = false;
        self.library.restart_from_beginning = false;
        self.library.restart_once = false;
        if self.page == PageId::Discovery {
            self.discovery.offset = self.discovery.scroll.offset();
        }
        let token = Rc::new(());
        self.library.source_layer = Rc::downgrade(&token);
        let cancel = cx.focus_handle().tab_stop(true);
        let scroll = ScrollHandle::new();
        let handles = std::cell::RefCell::new(Vec::new());
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, cancel.clone(), w.focused(cx)),
            w,
            cx,
            move |v, _, w, cx| {
                let _keep_alive = &token;
                v.source_panel(w, &cancel, &scroll, &mut handles.borrow_mut(), cx)
            },
        );
        if self.library.source_layer.strong_count() == 0 {
            self.library.source_previous_selected = None;
            return;
        }
        self.library.selected = index;
        self.library.cancel_hover();
        self.library.rail_backdrop_queue.clear();
        // Suspend browsing work without resetting the underlying canvas.
        self.discovery.dismiss_filters();
        self.epoch += 1;
        self.page = PageId::Sources;
        self.error = None;
        self.busy = false;
        self.measure(false, cx);
    }

    fn open_library_series(
        &mut self,
        index: usize,
        movie: Movie,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page == PageId::Library {
            self.library.saved_scroll.set(self.library.scroll.offset());
        }
        self.library.cancel_hover();
        self.library.selected = index;
        self.open_series(movie, w, cx);
        self.sync_rail_backdrop(w, cx);
    }

    pub(super) fn inspect_movie(
        &mut self,
        index: usize,
        version: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self.library.titles.get(index) else {
            return;
        };
        let Some((account, movie)) = title.copies.get(version).cloned() else {
            return;
        };
        self.library.cancel_hover();
        self.library.selected = index;
        if movie.is_series() {
            self.open_library_series(index, movie, w, cx);
        } else if movie.is_episode() {
            self.show_sources(index, w, cx);
        } else {
            self.open_movie(account, movie, w, cx);
            self.sync_rail_backdrop(w, cx);
        }
    }

    /// Upsert an episode into `Library::titles` without mutating the main Library grid,
    /// returning its title index for `show_sources`.
    pub(crate) fn insert_episode(
        &mut self,
        server_index: usize,
        movie: Movie,
        cx: &mut Context<Session>,
    ) -> usize {
        let index = self.library.feed.upsert_detail(
            server_index,
            movie,
            &mut self.library.titles,
            |copies| Title { copies },
            |title| &mut title.copies,
        );
        self.library.index_series_at(index);
        cx.notify();
        index
    }

    // A related title or actor credit can be outside the current loaded grid.
    // Keep a playable copy without changing the library's grid or Resume order.
    pub(super) fn play_detail(
        &mut self,
        account: usize,
        movie: Movie,
        image: Option<Poster>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.play_detail_mode(account, movie, image, false, w, cx);
    }

    pub(super) fn play_detail_from_start(
        &mut self,
        account: usize,
        movie: Movie,
        image: Option<Poster>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.play_detail_mode(account, movie, image, true, w, cx);
    }

    fn play_detail_mode(
        &mut self,
        account: usize,
        movie: Movie,
        image: Option<Poster>,
        from_start: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.library.feed.upsert_detail(
            account,
            movie,
            &mut self.library.titles,
            |copies| Title { copies },
            |title| &mut title.copies,
        );
        self.library.index_series_at(index);
        if let Some(image) = image
            && !self.library.posters.contains(index)
        {
            let mut plan = self.library.poster_plan();
            plan.retain.insert(index);
            plan.pinned.insert(index);
            let evicted = self
                .library
                .posters
                .insert(index, image, &plan.retain, &plan.pinned);
            self.library.drop_unused_posters(evicted, Some(w), cx);
        }
        self.show_sources(index, w, cx);
        self.library.restart_from_beginning = from_start;
    }

    fn measure(&mut self, force: bool, cx: &mut Context<Self>) {
        const REUSE_WINDOW: Duration = Duration::from_secs(120);
        self.library.speed_generation += 1;
        let speed_gen = self.library.speed_generation;
        self.library.hydrating.clear();
        self.library.throughput.cancel_measuring();
        let Some(title) = self.library.active() else {
            return;
        };
        let Some((_, first)) = title.copies.first() else {
            return;
        };
        let movie = first.clone();
        let original_is_episode = movie.is_episode();
        let original_is_series = movie.is_series();
        let original_key = title_key(&movie);
        let hydrate_jobs: Vec<(usize, Server, Movie)> = title
            .copies
            .iter()
            .filter_map(|(account, copy)| {
                if copy.playback_hydrated || copy.is_series() {
                    return None;
                }
                let server = self.library.accounts.get(*account)?.clone();
                Some((*account, server, copy.clone()))
            })
            .collect();
        let now = Instant::now();
        let mut servers: Vec<_> = self
            .library
            .accounts
            .iter()
            .cloned()
            .enumerate()
            .map(|(idx, s)| (idx, s, title.copies.iter().any(|(i, _)| *i == idx)))
            .collect();
        servers.sort_by_key(|(_, _, present)| !*present);
        self.library.checking = servers.iter().filter(|(_, _, known)| !*known).count();
        for (account, _, copy) in &hydrate_jobs {
            self.library.hydrating.insert((*account, copy.id.clone()));
        }
        for (_, server, known) in &servers {
            if *known
                && (force
                    || !self
                        .library
                        .throughput
                        .has_fresh_estimate(&server.id, now, REUSE_WINDOW))
            {
                self.library.throughput.begin_measure(&server.id, force);
            }
        }
        let epoch = self.epoch;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            // Hydrate slim library copies on demand via `Items/{id}` before throughput
            // probes so Play buttons appear immediately and metadata doesn't skew probes.
            let hydrate_tasks: Vec<_> = hydrate_jobs
                .into_iter()
                .map(|(account, server, copy)| {
                    let item_id = copy.id.clone();
                    let server_name = server.name.clone();
                    let task = executor.spawn(async move { server.playback_item(&copy) });
                    (account, item_id, server_name, task)
                })
                .collect();
            for (account, item_id, server_name, task) in hydrate_tasks {
                let result = task.await;
                let active = this
                    .update(cx, |view, cx| {
                        if view.epoch != epoch || view.library.speed_generation != speed_gen {
                            return false;
                        }
                        view.library.hydrating.remove(&(account, item_id.clone()));
                        match result {
                            Ok(fresh) => {
                                if let Some(title) =
                                    view.library.titles.get_mut(view.library.selected)
                                    && title
                                        .copies
                                        .first()
                                        .is_some_and(|(_, m)| title_key(m) == original_key)
                                    && let Some((_, existing)) = title
                                        .copies
                                        .iter_mut()
                                        .find(|(s, m)| *s == account && m.id == item_id)
                                {
                                    existing.sources = fresh.sources;
                                    existing.chapters = fresh.chapters;
                                    if fresh.duration > 0. {
                                        existing.duration = fresh.duration;
                                    }
                                    if !fresh.runtime.is_empty() {
                                        existing.runtime = fresh.runtime;
                                    }
                                    if existing.local_playback.is_none() {
                                        existing.resume = fresh.resume;
                                        existing.played = fresh.played;
                                        if !fresh.last_played.is_empty() {
                                            existing.last_played = fresh.last_played;
                                        }
                                    }
                                    existing.playback_hydrated = true;
                                }
                            }
                            Err(_) => {
                                view.fail(
                                    format!("Could not load versions from {server_name}."),
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    return;
                }
            }
            // Probe servers sequentially so speed tests never compete on one connection.
            for (idx, server, known) in servers {
                let active = this
                    .read_with(cx, |v, _| {
                        v.epoch == epoch && v.library.speed_generation == speed_gen
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
                if !known {
                    let client = server.clone();
                    let original = movie.clone();
                    let matches = executor
                        .spawn(async move { client.matching(&original) })
                        .await;
                    let matched = this
                        .update(cx, |view, cx| {
                            if view.epoch != epoch || view.library.speed_generation != speed_gen {
                                return false;
                            }
                            view.library.checking -= 1;
                            cx.notify();
                            match matches {
                                Ok(mut items) => {
                                    items.retain(|m| {
                                        m.is_episode() == original_is_episode
                                            && m.is_series() == original_is_series
                                    });
                                    let mut added = false;
                                    if let Some(title) =
                                        view.library.titles.get_mut(view.library.selected)
                                        && title
                                            .copies
                                            .first()
                                            .is_some_and(|(_, m)| title_key(m) == original_key)
                                    {
                                        for item in items {
                                            if !title
                                                .copies
                                                .iter()
                                                .any(|(s, m)| *s == idx && m.id == item.id)
                                            {
                                                title.copies.push((idx, item));
                                                added = true;
                                            }
                                        }
                                    }
                                    if added
                                        && (force
                                            || !view.library.throughput.has_fresh_estimate(
                                                &server.id,
                                                Instant::now(),
                                                REUSE_WINDOW,
                                            ))
                                    {
                                        view.library.throughput.begin_measure(&server.id, force);
                                    }
                                    added
                                }
                                Err(_) => {
                                    view.fail(
                                        format!(
                                            "Could not check {} for other versions.",
                                            server.name
                                        ),
                                        cx,
                                    );
                                    false
                                }
                            }
                        })
                        .unwrap_or(false);
                    if !matched {
                        continue;
                    }
                }
                let should_probe = this
                    .read_with(cx, |v, _| {
                        v.epoch == epoch
                            && v.library.speed_generation == speed_gen
                            && (force
                                || !v.library.throughput.has_fresh_estimate(
                                    &server.id,
                                    Instant::now(),
                                    REUSE_WINDOW,
                                ))
                    })
                    .unwrap_or(false);
                if !should_probe {
                    continue;
                }
                let id = server.id.clone();
                let result = executor
                    .spawn(async move { server.measure_throughput() })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.epoch == epoch && view.library.speed_generation == speed_gen {
                        view.library
                            .throughput
                            .finish_measure(&id, result, Instant::now());
                        cx.notify();
                    }
                });
            }
            let _ = this.update(cx, |view, cx| {
                if view.epoch == epoch && view.library.speed_generation == speed_gen {
                    view.library.throughput.cancel_measuring();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn continue_row(
        &self,
        title_index: usize,
        copy_index: usize,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Option<HikSidebarItem> {
        let title = self.library.titles.get(title_index)?;
        let (account, movie) = title.copies.get(copy_index)?;
        let poster = self.library.poster_for(title_index);
        let thumb = match poster {
            Some(poster) => div()
                .flex_none()
                .w(px(18.))
                .h(px(24.))
                .rounded(px(4.))
                .overflow_hidden()
                .bg(t.bg_well)
                .child(
                    img(poster.image.clone())
                        .size_full()
                        .rounded(px(4.))
                        .object_fit(gpui::ObjectFit::Cover),
                ),
            None => div()
                .flex_none()
                .w(px(18.))
                .h(px(24.))
                .rounded(px(4.))
                .overflow_hidden()
                .bg(t.bg_well)
                .flex()
                .items_center()
                .justify_center()
                .child(logo::mark(12.)),
        };
        let (primary, _) = continue_labels(self.library.series_title_for(*account, movie), movie);
        let label = if movie.is_episode() {
            match episode_code(movie.season_number, movie.episode_number) {
                Some(code) => format!("{primary} · {code}"),
                None => primary,
            }
        } else {
            primary
        };
        let selected = self.library.selected == title_index && self.page != PageId::Discovery;
        let mut item = HikSidebarItem::new(
            format!(
                "continue-{}-{title_index}-{copy_index}",
                self.library.generation
            ),
            label,
        )
        .selected(selected)
        .leading(thumb)
        .on_click(cx.listener(move |v, _, w, cx| v.show_sources(title_index, w, cx)));
        if let Some(pct) = artwork::progress(movie.resume, movie.duration)
            .filter(|_| !self.preferences.snapshot().hide_progress)
        {
            item = item.trailing(
                div()
                    .flex_none()
                    .text_metrics(hik_gpui::typography::TextRole::MonoCaption, t)
                    .opacity(if selected { 0.88 } else { 0.72 })
                    .child(format!("{pct:.0}%")),
            );
        }
        if let Some(focus) = self.library.continue_focus.get(&title_index) {
            item = item.track_focus(focus);
        }
        Some(item)
    }

    fn rail_backdrop_probe(&self, index: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let generation = self.library.generation;
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let owner = owner.clone();
                window.defer(cx, move |window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if view.library.generation == generation
                            && view.rail_preview_index() == Some(index)
                        {
                            view.sync_rail_backdrop(window, cx);
                        }
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(0.))
        .h(px(0.))
    }

    pub(super) fn sidebar(&self, t: &HikTheme, cx: &Context<Self>) -> gpui::Div {
        const PLAY_ICON: &[u8] = include_bytes!("../../artwork/phosphor/play-fill.svg");
        const TV_ICON: &[u8] = include_bytes!("../../artwork/phosphor/television.svg");
        let layout = ShellLayout::for_theme(t.id);
        let width = (layout.sidebar - if layout.glass { 24. } else { 19. }).max(140.);
        let mut rail = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(t.text_primary);
        if let Some(preview_index) = self.rail_preview_index()
            && let Some(title) = self.library.titles.get(preview_index)
            && let Some((account, movie)) = title.copies.first()
        {
            if self.library_rail_page(cx) && self.library.needs_rail_backdrop(preview_index) {
                rail = rail.child(self.rail_backdrop_probe(preview_index, cx));
            }
            let resume = title.copies.iter().any(|(_, m)| m.resume > 0.);
            if movie.is_series() {
                rail = rail.child(
                    rail::Preview {
                        poster: self.library.rail_artwork(preview_index),
                        title: &movie.title,
                        date: if movie.premiere.is_empty() {
                            &movie.year
                        } else {
                            &movie.premiere
                        },
                        runtime: "TV series",
                        media_tag: Some("TV"),
                        score: self.rating_badge(None, Some(movie), None),
                        status: None,
                        action: HikButton::new("open-series", "View series")
                            .icon(TV_ICON)
                            .tooltip(HikTooltip::new("View series"))
                            .variant(ButtonVariant::PrimaryCta)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if let Some(movie) = v
                                    .library
                                    .titles
                                    .get(preview_index)
                                    .and_then(|t| t.copies.first())
                                    .map(|(_, m)| m.clone())
                                {
                                    v.open_library_series(preview_index, movie, w, cx);
                                }
                            })),
                        synopsis: &movie.overview,
                        width,
                    }
                    .render(t),
                );
            } else if movie.is_episode() {
                let (ep_title, _) =
                    continue_labels(self.library.series_title_for(*account, movie), movie);
                let code = episode_code(movie.season_number, movie.episode_number);
                let meta = [
                    code.as_deref(),
                    (!movie.runtime.is_empty()).then_some(movie.runtime.as_str()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("  ·  ");
                let synopsis = self
                    .library
                    .series_overview_for(*account, movie)
                    .unwrap_or("");
                let label = if resume { "Resume" } else { "Play now" };
                rail =
                    rail.child(
                        rail::Preview {
                            poster: self.library.rail_artwork(preview_index),
                            title: &ep_title,
                            date: "",
                            runtime: &meta,
                            media_tag: Some("TV"),
                            score: None,
                            status: None,
                            action: HikButton::new("play-now", label)
                                .icon(PLAY_ICON)
                                .tooltip(HikTooltip::new(label))
                                .variant(ButtonVariant::PrimaryCta)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.show_sources(preview_index, w, cx)
                                })),
                            synopsis,
                            width,
                        }
                        .render(t),
                    );
            } else {
                let label = if resume { "Resume" } else { "Play now" };
                rail =
                    rail.child(
                        rail::Preview {
                            poster: self.library.rail_artwork(preview_index),
                            title: &movie.title,
                            date: if movie.premiere.is_empty() {
                                &movie.year
                            } else {
                                &movie.premiere
                            },
                            runtime: &movie.runtime,
                            media_tag: Some("MOVIE"),
                            score: self.rating_badge(movie.tmdb(), Some(movie), None),
                            status: None,
                            action: HikButton::new("play-now", label)
                                .icon(PLAY_ICON)
                                .tooltip(HikTooltip::new(label))
                                .variant(ButtonVariant::PrimaryCta)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.show_sources(preview_index, w, cx)
                                })),
                            synopsis: &movie.overview,
                            width,
                        }
                        .render(t),
                    );
            }
        }
        self.with_continuing(rail, t, cx)
    }
    pub(crate) fn with_continuing(
        &self,
        mut rail: gpui::Div,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let layout = ShellLayout::for_theme(t.id);
        let width = (layout.sidebar - if layout.glass { 24. } else { 19. }).max(140.);
        if let Some(ticket) = self.sidebar_ticket_section(width, t, cx) {
            rail = rail.child(ticket);
        }
        if !self.library.continuing.is_empty() {
            let mut list = HikSidebarItem::list();
            for &(index, copy) in &self.library.continuing {
                if let Some(item) = self.continue_row(index, copy, t, cx) {
                    list = list.child(item);
                }
            }
            rail = rail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(hik_divider(t))
                    .debug_selector(|| "rail-continuing".into())
                    .child(
                        HikDisclosure::section("rail-continuing-section", "Continue watching")
                            .open(self.rail_continuing_open.open)
                            .on_toggle(cx.listener(|v, _, _, cx| {
                                v.rail_continuing_open.toggle();
                                cx.notify();
                            }))
                            .content(div().pt(px(4.)).child(list)),
                    ),
            );
        }
        rail
    }

    fn viewport_probe(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let scroll = self.library.scroll.clone();
        let owner = cx.weak_entity();
        let saved_scroll = self.library.saved_scroll.clone();
        let last_probe = self.library.last_probe.clone();
        let last_return_epoch = self.library.last_return_epoch.clone();
        let generation = self.library.generation;
        let epoch = self.epoch;
        let batch_seq = self.library.batch_seq;
        let item_count = self.library.feed.grid.len();
        let current_window = self.library.window.clone();
        let has_more = self.library.feed.has_more();
        let paused_on_empty =
            self.library.feed.consecutive_empty_batches >= MAX_CONSECUTIVE_EMPTY_BATCHES;
        let busy = self.busy;
        let loading_more = self.library.is_loading_more(self.epoch);
        let needs_epoch_return = self.library.last_rendered_epoch != self.epoch;
        let needs_continue_focus = self.library.needs_continue_focus();

        div().absolute().inset_0().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if !needs_epoch_return {
                        saved_scroll.set(scroll.offset());
                    } else if last_return_epoch.get() != Some(epoch) {
                        last_return_epoch.set(Some(epoch));
                        let owner = owner.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                if view.page == PageId::Library && view.epoch == epoch {
                                    view.library_return(window, cx);
                                }
                            });
                        });
                        return;
                    }
                    let viewport = scroll.bounds();
                    let grid_width = f32::from(bounds.size.width);
                    let viewport_height = f32::from(viewport.size.height);
                    if !grid_width.is_finite()
                        || grid_width <= 0.0
                        || !viewport_height.is_finite()
                        || viewport_height <= 0.0
                    {
                        return;
                    }
                    let vis_top = (f32::from(viewport.top()) - f32::from(bounds.top())).max(0.0);
                    let vis_bottom =
                        (f32::from(viewport.bottom()) - f32::from(bounds.top())).max(0.0);
                    let scroll_y = (-f32::from(scroll.offset().y)).max(0.0);
                    let max_scroll_y = f32::from(scroll.max_offset().y).max(0.0);
                    let metrics = GridMetrics {
                        grid_width,
                        viewport_height,
                        vis_top,
                        vis_bottom,
                        scroll_y,
                        max_scroll_y,
                    };
                    let observed = ObservedViewport {
                        generation,
                        epoch,
                        batch_seq,
                        item_count,
                        grid_width: grid_width.round() as i32,
                        viewport_height: viewport_height.round() as i32,
                        vis_top: vis_top.round() as i32,
                        vis_bottom: vis_bottom.round() as i32,
                        scroll_y: scroll_y.round() as i32,
                        max_scroll_y: max_scroll_y.round() as i32,
                    };
                    let prev = last_probe.get();
                    if prev == Some(observed) && !needs_continue_focus {
                        return;
                    }
                    let scrolled_down = prev.is_some_and(|p| {
                        p.generation == generation
                            && p.grid_width == observed.grid_width
                            && observed.scroll_y > p.scroll_y
                    });
                    let next_window = compute_window(item_count, metrics);
                    let window_changed = next_window != current_window;
                    let want_more = !window_changed
                        && should_load_more(metrics, item_count, has_more, busy, loading_more);
                    let need_sync = needs_continue_focus
                        || window_changed
                        || want_more
                        || (paused_on_empty && scrolled_down);
                    if !need_sync {
                        return;
                    }
                    last_probe.set(Some(observed));
                    let owner = owner.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            view.sync_library_viewport(
                                generation,
                                metrics,
                                scrolled_down,
                                window,
                                cx,
                            );
                        });
                    });
                },
            )
            .size_full(),
        )
    }

    fn return_probe(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let epoch = self.epoch;
        let last_return_epoch = self.library.last_return_epoch.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if last_return_epoch.get() == Some(epoch) {
                    return;
                }
                last_return_epoch.set(Some(epoch));
                let owner = owner.clone();
                window.defer(cx, move |window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if view.page == PageId::Library && view.epoch == epoch {
                            view.library_return(window, cx);
                        }
                    });
                });
            },
        )
        .w_full()
        .h(px(0.))
    }

    fn movie_tile(
        &self,
        index: usize,
        layout: CardLayout,
        choices: &preferences::Choices,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let card_width = layout.card_width;
        let poster_height = layout.poster_height;
        let media_layout =
            CardMediaLayout::new(card_width / poster_height).footer_space(px(CARD_FOOTER_HEIGHT));
        let title = &self.library.titles[index];
        let movie = &title.copies[0].1;
        let is_series = movie.is_series();
        let id = format!("movie-{}-{index}", self.library.generation);
        let poster = self.library.poster_for(index);
        let caption = artwork::caption_colors(choices, poster, t);
        let media = match poster {
            Some(p) => p.media(choices),
            None => CardMedia::element(
                div()
                    .size_full()
                    .rounded_t(px(10.))
                    .bg(t.bg_well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(logo::mark(62.)),
            )
            .blend_strength(0.),
        };
        let score = self.rating_badge_with(
            choices.rotten_tomatoes,
            if is_series { None } else { movie.tmdb() },
            Some(movie),
            None,
        );
        let footer = div()
            .w_full()
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .text_color(caption.title)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .child(movie.title.clone()),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(caption.meta)
                    .child(div().min_w_0().truncate().child(movie.year.clone()))
                    .children(score.map(|score| {
                        div()
                            .flex_none()
                            .child(ratings::score_text(score, caption.light_surface))
                    })),
            );
        let card = HikInteractiveCard::new(id.clone(), px(card_width))
            .media_with_layout(media, media_layout)
            .top_right_badge(rail::media_tag(if is_series { "TV" } else { "MOVIE" }))
            .footer(footer)
            .on_click(cx.listener(move |v, _, w, cx| v.inspect_movie(index, 0, w, cx)));
        let resume = if is_series {
            None
        } else {
            self.library
                .continuing
                .iter()
                .find(|(i, _)| *i == index)
                .and_then(|&(_, copy)| title.copies.get(copy))
                .or_else(|| {
                    title
                        .copies
                        .iter()
                        .filter(|(_, m)| m.resume > 0.)
                        .max_by_key(|(_, m)| &m.last_played)
                })
        };
        let label = if is_series {
            if movie.year.is_empty() {
                format!("{} · TV series", movie.title)
            } else {
                format!("{} {} · TV series", movie.title, movie.year)
            }
        } else {
            format!("{} {} · Movie details", movie.title, movie.year)
        };
        let mut card = artwork::finish_card(
            choices,
            card,
            poster,
            &id,
            label,
            resume.and_then(|(_, m)| artwork::progress(m.resume, m.duration)),
        );
        if let Some(focus) = self.library.card_focus.get(&index) {
            card = card.track_focus(&focus.handle);
        }
        div()
            .id(("tile", index))
            .debug_selector(move || format!("library-card-{index}"))
            .flex_none()
            .on_hover(cx.listener(move |v, hovered: &bool, w, cx| {
                v.hover_library_card(index, *hovered, w, cx);
            }))
            .child(card)
    }

    fn movie_grid(&self, t: &HikTheme, cx: &Context<Self>) -> gpui::Div {
        let library = &self.library;
        let total_items = library.feed.grid.len();
        let expected_rows = total_items.div_ceil(library.window.layout.cols.max(1));
        let window = if total_items > 0
            && (library.window.materialized.is_empty()
                || library.window.total_rows != expected_rows)
        {
            compute_window(total_items, library.latest_metrics)
        } else {
            library.window.clone()
        };
        let layout = window.layout;
        let cols = layout.cols.max(1);
        let total_rows = window.total_rows;
        let top_spacer = window.top_spacer();
        let bottom_spacer = window.bottom_spacer();

        let mut grid = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .child(self.viewport_probe(cx));

        if top_spacer > 0.0 {
            grid = grid.child(div().w_full().h(px(top_spacer)).flex_none());
        }

        let choices = self.preferences.snapshot();

        for row in window.materialized.clone() {
            let start = row * cols;
            let end = (start + cols).min(total_items);
            let mut row_el = div()
                .w_full()
                .h(px(layout.card_height))
                .flex_none()
                .flex()
                .gap(px(CARD_GAP))
                .when(row + 1 < total_rows, |el| el.mb(px(CARD_GAP)));

            for &index in &library.feed.grid[start..end] {
                row_el = row_el.child(self.movie_tile(index, layout, &choices, t, cx));
            }
            grid = grid.child(row_el);
        }

        if bottom_spacer > 0.0 {
            grid = grid.child(div().w_full().h(px(bottom_spacer)).flex_none());
        }

        grid
    }

    pub fn library_screen(
        &self,
        t: &HikTheme,
        opacity: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        let page = self.compact_library(t, window, cx);
        let content = ShellContent::new(page.opacity(opacity));
        content.sidebar(
            self.sidebar(t, cx)
                .track_focus(&self.rail_presence)
                .opacity(opacity),
        )
    }

    pub fn compact_library(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> gpui::Div {
        self.browse_frame(
            self.library_body(t, cx),
            Some(&self.library.scroll),
            t,
            w,
            cx,
        )
    }

    fn sync_unmatched_watchlist_cache(&mut self) -> bool {
        let year_from = self.discovery.local_filters.from;
        let year_until = self.discovery.local_filters.until;
        let probe = UnmatchedWatchlistProbe {
            watchlist_version: self.watchlist.version(),
            titles_generation: self.library.generation,
            titles_batch_seq: self.library.batch_seq,
            titles_len: self.library.titles.len(),
            query: self.library.query.trim(),
            year_from,
            year_until,
            meta_revision: if year_from > 0 || year_until > 0 {
                self.library.watchlist_meta_revision
            } else {
                0
            },
        };

        if self
            .library
            .unmatched_watchlist
            .key
            .as_ref()
            .is_some_and(|k| k.matches(probe))
        {
            return false;
        }

        let query_lower = probe.query.to_ascii_lowercase();
        let match_index = LibraryMatchIndex::from_titles(&self.library.titles);
        let mut indices = Vec::new();
        for (idx, entry) in self.watchlist.entries().iter().enumerate() {
            if match_index.matches(entry) {
                continue;
            }
            if !query_lower.is_empty() && !entry.title.to_ascii_lowercase().contains(&query_lower) {
                continue;
            }
            let year = entry.year.or_else(|| {
                self.library
                    .watchlist_meta
                    .get(&entry.id)
                    .and_then(|(y, _)| *y)
            });
            if let Some(y) = year.and_then(|y| u32::try_from(y).ok()) {
                if year_from > 0 && y < year_from {
                    continue;
                }
                if year_until > 0 && y > year_until {
                    continue;
                }
            }
            indices.push(idx);
        }

        self.library.unmatched_watchlist.indices = indices;
        self.library.unmatched_watchlist.key = Some(UnmatchedWatchlistKey::from_probe(probe));
        #[cfg(test)]
        {
            self.library.unmatched_watchlist.rebuilds += 1;
        }
        true
    }

    fn sync_watchlist_window_from_library(&mut self) {
        if self.library.last_watchlist_probe.get().is_none() {
            let mut metrics = self.library.latest_metrics;
            if !self.library.feed.grid.is_empty() {
                // Estimate the unmatched section's offset below movie_grid + section gap + eyebrow
                // until saved_watchlist_viewport_probe commits exact layout bounds on paint.
                let section_offset = self.library.window.total_height() + 44.0;
                metrics.vis_top = (metrics.vis_top - section_offset).max(0.0);
                metrics.vis_bottom = (metrics.vis_bottom - section_offset).max(0.0);
            }
            self.library.watchlist_metrics = metrics;
        }
        self.library.watchlist_window = compute_window(
            self.library.unmatched_watchlist.indices.len(),
            self.library.watchlist_metrics,
        );
    }

    fn watchlist_poster_plan(&self) -> (Vec<(usize, String)>, HashSet<String>, HashSet<String>) {
        let unmatched = &self.library.unmatched_watchlist.indices;
        let total = unmatched.len();
        let expected_rows = total.div_ceil(self.library.watchlist_window.layout.cols.max(1));
        let window = if total > 0
            && (self.library.watchlist_window.materialized.is_empty()
                || self.library.watchlist_window.total_rows != expected_rows)
        {
            compute_window(total, self.library.watchlist_metrics)
        } else {
            self.library.watchlist_window.clone()
        };
        let plan = plan_window_poster_targets(total, &window);
        let entries = self.watchlist.entries();
        let entry_at = |pos: usize| -> Option<(usize, &str)> {
            let &entry_idx = unmatched.get(pos)?;
            Some((entry_idx, entries.get(entry_idx)?.id.as_str()))
        };
        let priority_fetch = plan
            .priority_fetch
            .into_iter()
            .filter_map(|pos| entry_at(pos).map(|(idx, id)| (idx, id.to_owned())))
            .collect();
        let retain = plan
            .retain
            .into_iter()
            .filter_map(|pos| entry_at(pos).map(|(_, id)| id.to_owned()))
            .collect();
        let pinned = plan
            .pinned
            .into_iter()
            .filter_map(|pos| entry_at(pos).map(|(_, id)| id.to_owned()))
            .collect();
        (priority_fetch, retain, pinned)
    }

    fn pop_watchlist_poster_job(&mut self, poster_gen: u64) -> Option<WatchlistPosterJob> {
        if self.library.watchlist_poster_gen != poster_gen
            || self.page != PageId::Library
            || self.library.kind != LibraryKind::Watchlist
        {
            return None;
        }
        while let Some((entry_idx, id)) = self.library.watchlist_poster_queue.pop_front() {
            if self.library.watchlist_posters.contains(&id)
                || self.library.watchlist_posters.is_failed(&id)
                || self.library.watchlist_in_flight.contains(&id)
            {
                continue;
            }
            let entries = self.watchlist.entries();
            let Some(entry) = entries
                .get(entry_idx)
                .filter(|e| e.id == id)
                .or_else(|| entries.iter().find(|e| e.id == id))
            else {
                continue;
            };
            let cached_path = self
                .library
                .watchlist_meta
                .get(&id)
                .and_then(|(_, p)| p.clone());
            let tmdb = entry.tmdb.filter(|&n| n > 0);
            if entry.poster.is_none() && cached_path.is_none() && tmdb.is_none() {
                continue;
            }
            self.library.watchlist_in_flight.insert(id.clone());
            return Some(WatchlistPosterJob {
                id,
                tmdb,
                tv: entry.tv,
                initial_year: entry.year,
                initial_poster: entry.poster.clone().or(cached_path),
            });
        }
        None
    }

    fn finish_watchlist_poster_worker(&mut self, poster_gen: u64) {
        if self.library.watchlist_poster_gen == poster_gen {
            self.library.watchlist_poster_workers =
                self.library.watchlist_poster_workers.saturating_sub(1);
        }
    }

    fn schedule_watchlist_notify(&mut self, cx: &mut Context<Self>) {
        if self.page != PageId::Library || self.library.kind != LibraryKind::Watchlist {
            return;
        }
        let idle = self.library.watchlist_in_flight.is_empty()
            && self.library.watchlist_poster_queue.is_empty();
        let ready_now = idle
            || self
                .library
                .watchlist_last_notify
                .is_none_or(|last| last.elapsed() >= WATCHLIST_NOTIFY_COALESCE);
        if ready_now {
            self.library.watchlist_notify_scheduled = false;
            self.library.watchlist_last_notify = Some(Instant::now());
            #[cfg(test)]
            {
                self.library.watchlist_notify_count += 1;
            }
            cx.notify();
            return;
        }
        if self.library.watchlist_notify_scheduled {
            return;
        }
        self.library.watchlist_notify_scheduled = true;
        let wait = WATCHLIST_NOTIFY_COALESCE
            .saturating_sub(self.library.watchlist_last_notify.unwrap().elapsed());
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            executor.timer(wait).await;
            let _ = this.update(cx, |view, cx| {
                if !view.library.watchlist_notify_scheduled {
                    return;
                }
                view.library.watchlist_notify_scheduled = false;
                view.library.watchlist_last_notify = Some(Instant::now());
                if view.page == PageId::Library && view.library.kind == LibraryKind::Watchlist {
                    #[cfg(test)]
                    {
                        view.library.watchlist_notify_count += 1;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn commit_watchlist_poster(
        &mut self,
        poster_gen: u64,
        id: String,
        year: Option<i32>,
        poster_path: Option<String>,
        art: Option<artwork::Artwork>,
        cx: &mut Context<Self>,
    ) {
        if self.library.watchlist_poster_gen != poster_gen {
            if let Some(art) = art {
                art.release(cx);
            }
            return;
        }
        self.library.watchlist_in_flight.remove(&id);
        let mut changed = false;
        let mut refilter_changed = false;
        if year.is_some() || poster_path.is_some() {
            let prev = self.library.watchlist_meta.get(&id).cloned();
            let next = (year, poster_path);
            if prev.as_ref() != Some(&next) {
                let year_changed = prev.and_then(|(y, _)| y) != next.0;
                self.library.watchlist_meta.insert(id.clone(), next);
                changed = true;
                if year_changed {
                    self.library.watchlist_meta_revision =
                        self.library.watchlist_meta_revision.wrapping_add(1);
                    if self.discovery.local_filters.from > 0
                        || self.discovery.local_filters.until > 0
                    {
                        let prev_indices = self.library.unmatched_watchlist.indices.clone();
                        if self.sync_unmatched_watchlist_cache()
                            && self.library.unmatched_watchlist.indices != prev_indices
                        {
                            self.sync_watchlist_window_from_library();
                            refilter_changed = true;
                        }
                    }
                }
            }
        }
        if let Some(art) = art {
            let (_, retain, pinned) = self.watchlist_poster_plan();
            if retain.contains(&id) || pinned.contains(&id) {
                let evicted = self
                    .library
                    .watchlist_posters
                    .insert(id, art, &retain, &pinned);
                for old in evicted {
                    old.release(cx);
                }
                changed = true;
            } else {
                art.release(cx);
            }
        } else {
            self.library.watchlist_posters.mark_failed(id);
        }
        if refilter_changed {
            self.fetch_watchlist_posters(cx);
        }
        if changed {
            self.schedule_watchlist_notify(cx);
        }
    }

    pub(crate) fn fetch_watchlist_posters(&mut self, cx: &mut Context<Self>) {
        self.sync_unmatched_watchlist_cache();
        let (priority_fetch, retain, pinned) = self.watchlist_poster_plan();
        let evicted = self.library.watchlist_posters.prune(&retain, &pinned);
        for old in evicted {
            old.release(cx);
        }

        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            self.library.watchlist_poster_queue.clear();
            return;
        };

        self.library.watchlist_poster_queue.clear();
        let entries = self.watchlist.entries();
        for (entry_idx, id) in priority_fetch {
            if self.library.watchlist_posters.contains(&id)
                || self.library.watchlist_posters.is_failed(&id)
                || self.library.watchlist_in_flight.contains(&id)
            {
                continue;
            }
            let Some(entry) = entries.get(entry_idx).filter(|e| e.id == id) else {
                continue;
            };
            let has_cached_path = self
                .library
                .watchlist_meta
                .get(&id)
                .is_some_and(|(_, p)| p.is_some());
            if entry.poster.is_none() && !has_cached_path && entry.tmdb.filter(|&n| n > 0).is_none()
            {
                continue;
            }
            self.library
                .watchlist_poster_queue
                .push_back((entry_idx, id));
        }

        if self.page != PageId::Library
            || self.library.kind != LibraryKind::Watchlist
            || self.library.watchlist_poster_queue.is_empty()
        {
            return;
        }

        let poster_gen = self.library.watchlist_poster_gen;
        let to_spawn = MAX_POSTER_WORKERS
            .saturating_sub(self.library.watchlist_poster_workers)
            .min(self.library.watchlist_poster_queue.len());
        let renderer = cx.svg_renderer();
        let executor = cx.background_executor().clone();
        for _ in 0..to_spawn {
            self.library.watchlist_poster_workers += 1;
            #[cfg(test)]
            {
                self.library.watchlist_peak_workers = self
                    .library
                    .watchlist_peak_workers
                    .max(self.library.watchlist_poster_workers);
            }
            let client = client.clone();
            let renderer = renderer.clone();
            let executor = executor.clone();
            cx.spawn(async move |this, cx| {
                loop {
                    let next = this.update(cx, |view, _| view.pop_watchlist_poster_job(poster_gen));
                    let Ok(Some(job)) = next else {
                        let _ = this.update(cx, |view, _| {
                            view.finish_watchlist_poster_worker(poster_gen);
                        });
                        break;
                    };
                    let client = client.clone();
                    let renderer = renderer.clone();
                    let (year, poster_path, art) = executor
                        .spawn(async move {
                            let mut year = job.initial_year;
                            let mut poster_path = job.initial_poster;
                            if (poster_path.is_none() || year.is_none())
                                && let Some(tmdb) = job.tmdb
                            {
                                let detail = if job.tv {
                                    client.series(tmdb)
                                } else {
                                    client.movie(tmdb)
                                };
                                if let Ok(cat) = detail {
                                    if poster_path.is_none() && !cat.movie.poster.is_empty() {
                                        poster_path = Some(cat.movie.poster);
                                    }
                                    if year.is_none() {
                                        year = cat
                                            .movie
                                            .date
                                            .get(..4)
                                            .and_then(|s| s.parse::<i32>().ok());
                                    }
                                }
                            }
                            let art = poster_path
                                .as_deref()
                                .and_then(|path| client.art(path, 342).ok())
                                .and_then(|bytes| artwork::Artwork::decode(bytes, renderer));
                            (year, poster_path, art)
                        })
                        .await;
                    let committed = this.update(cx, |view, cx| {
                        view.commit_watchlist_poster(
                            poster_gen,
                            job.id,
                            year,
                            poster_path,
                            art,
                            cx,
                        );
                    });
                    if committed.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn sync_watchlist_viewport(
        &mut self,
        generation: u64,
        metrics: GridMetrics,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != PageId::Library || self.library.generation != generation {
            return;
        }
        if self.library.last_rendered_epoch != self.epoch {
            self.library_return(w, cx);
            if self.library.generation != generation || self.busy {
                return;
            }
        }
        let item_count = self.library.unmatched_watchlist.indices.len();
        let metrics = if self.library.feed.grid.is_empty() {
            let (adjusted, scroll_update) =
                reanchor_metrics_on_resize(item_count, &self.library.watchlist_window, metrics);
            if let Some(scroll_y) = scroll_update {
                let offset = gpui::point(px(0.), px(-scroll_y));
                self.library.scroll.set_offset(offset);
                self.library.saved_scroll.set(offset);
                if let Some(mut observed) = self.library.last_watchlist_probe.get() {
                    observed.scroll_y = scroll_y.round() as i32;
                    self.library.last_watchlist_probe.set(Some(observed));
                }
            }
            adjusted
        } else {
            metrics
        };
        if self.library.feed.grid.is_empty() {
            self.library.latest_metrics = metrics;
        }
        self.library.watchlist_metrics = metrics;
        let next_window = compute_window(item_count, metrics);
        if next_window != self.library.watchlist_window {
            let items_changed = next_window.layout.cols
                != self.library.watchlist_window.layout.cols
                || next_window.visible != self.library.watchlist_window.visible
                || next_window.materialized != self.library.watchlist_window.materialized
                || next_window.poster_keep != self.library.watchlist_window.poster_keep;
            self.library.watchlist_window = next_window;
            if items_changed && self.library.kind == LibraryKind::Watchlist {
                self.fetch_watchlist_posters(cx);
            }
            cx.notify();
        }
    }

    fn saved_watchlist_viewport_probe(
        &self,
        item_count: usize,
        current_window: RowWindow,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let scroll = self.library.scroll.clone();
        let owner = cx.weak_entity();
        let saved_scroll = self.library.saved_scroll.clone();
        let last_probe = self.library.last_watchlist_probe.clone();
        let last_return_epoch = self.library.last_return_epoch.clone();
        let generation = self.library.generation;
        let epoch = self.epoch;
        let batch_seq = self.library.batch_seq;
        let owns_scroll_probe = self.library.feed.grid.is_empty();
        let needs_epoch_return =
            owns_scroll_probe && self.library.last_rendered_epoch != self.epoch;

        div().absolute().inset_0().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if owns_scroll_probe {
                        if !needs_epoch_return {
                            saved_scroll.set(scroll.offset());
                        } else if last_return_epoch.get() != Some(epoch) {
                            last_return_epoch.set(Some(epoch));
                            let owner = owner.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = owner.update(cx, |view, cx| {
                                    if view.page == PageId::Library && view.epoch == epoch {
                                        view.library_return(window, cx);
                                    }
                                });
                            });
                            return;
                        }
                    }
                    let viewport = scroll.bounds();
                    let grid_width = f32::from(bounds.size.width);
                    let viewport_height = f32::from(viewport.size.height);
                    if !grid_width.is_finite()
                        || grid_width <= 0.0
                        || !viewport_height.is_finite()
                        || viewport_height <= 0.0
                    {
                        return;
                    }
                    let vis_top = (f32::from(viewport.top()) - f32::from(bounds.top())).max(0.0);
                    let vis_bottom =
                        (f32::from(viewport.bottom()) - f32::from(bounds.top())).max(0.0);
                    let scroll_y = (-f32::from(scroll.offset().y)).max(0.0);
                    let max_scroll_y = f32::from(scroll.max_offset().y).max(0.0);
                    let metrics = GridMetrics {
                        grid_width,
                        viewport_height,
                        vis_top,
                        vis_bottom,
                        scroll_y,
                        max_scroll_y,
                    };
                    let observed = ObservedViewport {
                        generation,
                        epoch,
                        batch_seq,
                        item_count,
                        grid_width: grid_width.round() as i32,
                        viewport_height: viewport_height.round() as i32,
                        vis_top: vis_top.round() as i32,
                        vis_bottom: vis_bottom.round() as i32,
                        scroll_y: scroll_y.round() as i32,
                        max_scroll_y: max_scroll_y.round() as i32,
                    };
                    if last_probe.get() == Some(observed) {
                        return;
                    }
                    let next_window = compute_window(item_count, metrics);
                    if next_window == current_window {
                        return;
                    }
                    last_probe.set(Some(observed));
                    let owner = owner.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            view.sync_watchlist_viewport(generation, metrics, window, cx);
                        });
                    });
                },
            )
            .size_full(),
        )
    }

    fn watchlist_tile(
        &self,
        idx: usize,
        entry: &crate::watchlist::WatchlistEntry,
        layout: CardLayout,
        choices: &preferences::Choices,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let card_width = layout.card_width.max(MIN_CARD_WIDTH);
        let poster_h = layout.poster_height;
        let media_layout =
            CardMediaLayout::new(card_width / poster_h).footer_space(px(CARD_FOOTER_HEIGHT));
        let id = format!("watchlist-saved-{idx}");
        let poster = self.library.watchlist_posters.get(entry.id.as_str());
        let caption = artwork::caption_colors(choices, poster, t);
        let media = match poster {
            Some(p) => p.media(choices),
            None => CardMedia::element(
                div()
                    .size_full()
                    .rounded_t(px(10.))
                    .bg(t.bg_well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(logo::mark(62.)),
            )
            .blend_strength(0.),
        };
        let year_text = entry
            .year
            .or_else(|| {
                self.library
                    .watchlist_meta
                    .get(&entry.id)
                    .and_then(|(y, _)| *y)
            })
            .map(|y| y.to_string())
            .unwrap_or_default();
        let footer = div()
            .w_full()
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .text_color(caption.title)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .child(entry.title.clone()),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(caption.meta)
                    .child(div().min_w_0().truncate().child(year_text.clone()))
                    .child(div().flex_none().child("Watchlist")),
            );
        let tmdb = entry.tmdb.filter(|&n| n > 0);
        let tv = entry.tv;
        let title = entry.title.clone();
        let card = HikInteractiveCard::new(id.clone(), px(card_width))
            .media_with_layout(media, media_layout)
            .top_right_badge(rail::media_tag(if tv { "TV" } else { "MOVIE" }))
            .footer(footer)
            .on_click(cx.listener(move |v, _, w, cx| {
                if let Some(tmdb) = tmdb {
                    v.open_pick(tmdb, tv, None, w, cx);
                } else {
                    v.go(PageId::Discovery, cx);
                    v.discovery
                        .search
                        .update(cx, |s, cx| s.set_text(title.clone(), cx));
                    v.search_discovery(&title, true, w, cx);
                }
            }));
        let label = if year_text.is_empty() {
            format!("{} · Saved to watchlist", entry.title)
        } else {
            format!("{} {} · Saved to watchlist", entry.title, year_text)
        };
        div()
            .id(("watchlist-tile", idx))
            .debug_selector(move || format!("watchlist-saved-{idx}"))
            .flex_none()
            .child(artwork::finish_card(
                choices, card, poster, &id, label, None,
            ))
    }

    fn saved_watchlist_grid(
        &self,
        unmatched_indices: &[usize],
        has_library_items: bool,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let library = &self.library;
        let total_items = unmatched_indices.len();
        let expected_rows = total_items.div_ceil(library.watchlist_window.layout.cols.max(1));
        let window = if total_items > 0
            && (library.watchlist_window.materialized.is_empty()
                || library.watchlist_window.total_rows != expected_rows)
        {
            compute_window(total_items, library.watchlist_metrics)
        } else {
            library.watchlist_window.clone()
        };
        let layout = window.layout;
        let cols = layout.cols.max(1);
        let total_rows = window.total_rows;
        let top_spacer = window.top_spacer();
        let bottom_spacer = window.bottom_spacer();
        let choices = self.preferences.snapshot();
        let entries = self.watchlist.entries();

        let mut grid =
            div()
                .relative()
                .w_full()
                .flex()
                .flex_col()
                .child(self.saved_watchlist_viewport_probe(
                    total_items,
                    library.watchlist_window.clone(),
                    cx,
                ));

        if top_spacer > 0.0 {
            grid = grid.child(div().w_full().h(px(top_spacer)).flex_none());
        }

        for row in window.materialized.clone() {
            let start = row * cols;
            let end = (start + cols).min(total_items);
            let mut row_el = div()
                .w_full()
                .h(px(layout.card_height))
                .flex_none()
                .flex()
                .gap(px(CARD_GAP))
                .when(row + 1 < total_rows, |el| el.mb(px(CARD_GAP)));

            for idx in start..end {
                if let Some(&entry_idx) = unmatched_indices.get(idx)
                    && let Some(entry) = entries.get(entry_idx)
                {
                    row_el = row_el.child(self.watchlist_tile(idx, entry, layout, &choices, t, cx));
                }
            }
            grid = grid.child(row_el);
        }

        if bottom_spacer > 0.0 {
            grid = grid.child(div().w_full().h(px(bottom_spacer)).flex_none());
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(hik_eyebrow(
                if has_library_items {
                    "NOT YET IN LIBRARY"
                } else {
                    "SAVED TO WATCHLIST"
                },
                t,
            ))
            .child(grid)
    }

    fn library_body(&self, t: &HikTheme, cx: &Context<Self>) -> gpui::Div {
        let library = &self.library;
        let kind = library.selected_kind(cx);
        let unmatched_watchlist: &[usize] = if kind == LibraryKind::Watchlist {
            &library.unmatched_watchlist.indices
        } else {
            &[]
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .when(
                !library.query.is_empty()
                    && (!library.feed.grid.is_empty() || !unmatched_watchlist.is_empty()),
                |el| el.child(hik_eyebrow("SEARCH RESULTS", t)),
            )
            .children(self.warning(cx));
        if self.busy && self.page != PageId::Sources {
            return body.child(browse::loading_bar("loading", kind.loading_label(), t));
        }
        if !library.feed.grid.is_empty() {
            body = body.child(self.movie_grid(t, cx));
        }
        if !library.initial_pending && !unmatched_watchlist.is_empty() {
            body = body.child(self.saved_watchlist_grid(
                unmatched_watchlist,
                !library.feed.grid.is_empty(),
                t,
                cx,
            ));
        }
        if library.feed.grid.is_empty()
            && (library.initial_pending || unmatched_watchlist.is_empty())
        {
            if library.last_rendered_epoch != self.epoch {
                body = body.child(self.return_probe(cx));
            }
            if library.initial_pending {
                body = body.child(browse::loading_bar("loading", kind.loading_label(), t));
            } else if self.error.is_none() && !library.is_loading_more(self.epoch) {
                let empty_desc = if kind == LibraryKind::Watchlist {
                    if self.watchlist.entries().is_empty() {
                        "Add movies or shows from Details or Trailers, or favorite them in Jellyfin."
                    } else {
                        "No saved watchlist titles match your current search or filters."
                    }
                } else {
                    "Check the media or server filter, or try another search."
                };
                body = body
                    .child(HikEmptyState::new("empty", kind.empty_title()).description(empty_desc));
            }
        }
        body.when(library.is_loading_more(self.epoch), |el| {
            let more = kind.loading_more_label();
            if library.feed.grid.is_empty() {
                el.child(browse::loading_bar("loading-more", more, t))
            } else {
                el.child(browse::loading_bar_compact("loading-more", more, t))
            }
        })
    }

    fn source_panel(
        &self,
        w: &Window,
        cancel: &FocusHandle,
        scroll: &ScrollHandle,
        handles: &mut Vec<FocusHandle>,
        cx: &Context<Self>,
    ) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let mut order = vec![cancel.clone()];
        let mut count = 0;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(self.warning_banner(cx));
        if let Some(title) = self.library.active()
            && let Some((first_account, m)) = title.copies.first()
        {
            let heading = if m.is_episode() {
                let series = self.library.series_title_for(*first_account, m);
                let code = episode_code(m.season_number, m.episode_number);
                match (series, code) {
                    (Some(series), Some(code)) => format!("{series} · {code}"),
                    (Some(series), None) => series.to_owned(),
                    (None, Some(code)) => code,
                    (None, None) => "TV Episode".to_owned(),
                }
            } else {
                m.title.clone()
            };
            body = body
                .child(
                    div()
                        .text_size(px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                )
                .child(metadata(m, t));
            if let Some(prompt) = &self.library.quality_prompt {
                match prompt {
                    QualityPrompt::BandwidthLimit {
                        copy,
                        version,
                        alternative,
                        budget_bps,
                        estimated_mbps,
                    } => {
                        let (copy, version, alternative, budget_bps, estimated_mbps) =
                            (*copy, *version, *alternative, *budget_bps, *estimated_mbps);
                        let chosen_bitrate = self
                            .library
                            .source(copy, version)
                            .map(|(_, _, s)| s.bitrate)
                            .unwrap_or_else(|| "selected".into());
                        let alt_label = alternative
                            .and_then(|si| self.library.source(copy, si))
                            .map(|(_, _, s)| format!("Play {} copy", s.bitrate));
                        let has_alt = alt_label.is_some();
                        let cap_label = jellyfin::format_mbps_from_bps(budget_bps);
                        let btn_count = if has_alt { 4 } else { 3 };
                        while handles.len() < btn_count {
                            handles.push(cx.focus_handle().tab_stop(true));
                        }
                        if !self.busy {
                            order.extend(handles[..btn_count].iter().cloned());
                        }
                        let desc = format!(
                            "{chosen_bitrate} file · {estimated_mbps:.1} Mbps connection. Auto targets {cap_label} or less to avoid buffering."
                        );
                        let mut row = Page::row().flex_wrap().child(
                            HikButton::new("quality-back", "Back")
                                .track_focus(&handles[0])
                                .disabled(self.busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.library.quality_prompt = None;
                                    v.library.restart_once = false;
                                    v.error = None;
                                    cx.notify();
                                })),
                        );
                        let mut next_handle = 1usize;
                        if let (Some(alt_si), Some(label)) = (alternative, alt_label) {
                            let h = handles[next_handle].clone();
                            next_handle += 1;
                            row = row.child(
                                HikButton::new("quality-lower-copy", label)
                                    .variant(ButtonVariant::PrimaryCta)
                                    .track_focus(&h)
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.library.quality_prompt = None;
                                        v.library.quality_override =
                                            Some(jellyfin::QualityMode::Auto);
                                        v.library.allow_conversion_once = false;
                                        v.proceed_to_play(copy, alt_si, w, cx);
                                    })),
                            );
                        }
                        let transcode_handle = handles[next_handle].clone();
                        let orig_handle = handles[next_handle + 1].clone();
                        let mut transcode_btn = HikButton::new(
                            "quality-transcode",
                            format!("Transcode to ≈ {cap_label}"),
                        )
                        .track_focus(&transcode_handle)
                        .disabled(self.busy)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.library.quality_prompt = None;
                            v.library.quality_override = Some(jellyfin::QualityMode::Auto);
                            v.library.allow_conversion_once = true;
                            v.proceed_to_play(copy, version, w, cx);
                        }));
                        if !has_alt {
                            transcode_btn = transcode_btn.variant(ButtonVariant::PrimaryCta);
                        }
                        row = row.child(transcode_btn).child(
                            HikButton::new("quality-original-anyway", "Play Original anyway")
                                .track_focus(&orig_handle)
                                .disabled(self.busy)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.library.quality_prompt = None;
                                    v.library.quality_override =
                                        Some(jellyfin::QualityMode::Original);
                                    v.library.allow_conversion_once = false;
                                    v.proceed_to_play(copy, version, w, cx);
                                })),
                        );
                        body = body
                            .child(
                                HikBanner::new(
                                    "quality-bandwidth-warning",
                                    "Connection may not sustain this copy",
                                )
                                .tone(BannerTone::Warn)
                                .description(desc),
                            )
                            .child(row);
                    }
                    QualityPrompt::OriginalBuffering {
                        copy,
                        version,
                        budget_bps,
                        estimated_mbps,
                    } => {
                        let (copy, version, budget_bps, estimated_mbps) =
                            (*copy, *version, *budget_bps, *estimated_mbps);
                        while handles.len() < 3 {
                            handles.push(cx.focus_handle().tab_stop(true));
                        }
                        if !self.busy {
                            order.extend(handles[..3].iter().cloned());
                        }
                        let chosen_bitrate = self
                            .library
                            .source(copy, version)
                            .map(|(_, _, s)| s.bitrate)
                            .unwrap_or_else(|| "selected".into());
                        let cap_label = jellyfin::format_mbps_from_bps(budget_bps);
                        let desc = format!(
                            "{chosen_bitrate} file · {estimated_mbps:.1} Mbps connection. Auto can limit playback to about {cap_label}."
                        );
                        body = body
                            .child(
                                HikBanner::new(
                                    "quality-buffering-warning",
                                    "Original Quality is likely to buffer",
                                )
                                .tone(BannerTone::Warn)
                                .description(desc),
                            )
                            .child(
                                Page::row()
                                    .flex_wrap()
                                    .child(
                                        HikButton::new("quality-back", "Back")
                                            .track_focus(&handles[0])
                                            .disabled(self.busy)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.library.quality_prompt = None;
                                                v.library.restart_once = false;
                                                v.error = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        HikButton::new("quality-switch-auto", "Use Auto quality")
                                            .track_focus(&handles[1])
                                            .disabled(self.busy)
                                            .on_click(cx.listener(move |v, _, w, cx| {
                                                v.library.quality_prompt = None;
                                                v.library.quality_override =
                                                    Some(jellyfin::QualityMode::Auto);
                                                v.library.allow_conversion_once = false;
                                                v.choose_source(copy, version, w, cx);
                                            })),
                                    )
                                    .child(
                                        HikButton::new(
                                            "quality-original-confirm",
                                            "Play Original anyway",
                                        )
                                        .variant(ButtonVariant::PrimaryCta)
                                        .track_focus(&handles[2])
                                        .disabled(self.busy)
                                        .on_click(
                                            cx.listener(move |v, _, w, cx| {
                                                v.library.quality_prompt = None;
                                                v.library.quality_override =
                                                    Some(jellyfin::QualityMode::Original);
                                                v.library.allow_conversion_once = false;
                                                v.proceed_to_play(copy, version, w, cx);
                                            }),
                                        ),
                                    ),
                            );
                    }
                    QualityPrompt::ConversionRequired {
                        copy,
                        version,
                        cinema,
                        stream,
                        explanation,
                        can_use_auto,
                    } => {
                        let (copy, version, cinema, can_use_auto) =
                            (*copy, *version, *cinema, *can_use_auto);
                        let is_remux = stream.method == "DirectStream";
                        let btn_count = if can_use_auto { 3 } else { 2 };
                        while handles.len() < btn_count {
                            handles.push(cx.focus_handle().tab_stop(true));
                        }
                        if !self.busy {
                            order.extend(handles[..btn_count].iter().cloned());
                        }
                        let mut row = Page::row().flex_wrap().child(
                            HikButton::new("conversion-back", "Back")
                                .track_focus(&handles[0])
                                .disabled(self.busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.library.quality_prompt = None;
                                    v.library.restart_once = false;
                                    v.error = None;
                                    cx.notify();
                                })),
                        );
                        let mut next_handle = 1usize;
                        if can_use_auto {
                            let h = handles[next_handle].clone();
                            next_handle += 1;
                            row = row.child(
                                HikButton::new("conversion-use-auto", "Use Auto quality")
                                    .track_focus(&h)
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.library.quality_prompt = None;
                                        v.library.quality_override =
                                            Some(jellyfin::QualityMode::Auto);
                                        v.library.allow_conversion_once = true;
                                        v.start_screening(copy, version, cinema, w, cx);
                                    })),
                            );
                        }
                        let confirm_handle = handles[next_handle].clone();
                        row = row.child(
                            HikButton::new(
                                "conversion-confirm",
                                if is_remux {
                                    "Play remuxed stream"
                                } else {
                                    "Play converted stream"
                                },
                            )
                            .variant(ButtonVariant::PrimaryCta)
                            .track_focus(&confirm_handle)
                            .disabled(self.busy)
                            .on_click(cx.listener(|v, _, w, cx| {
                                if let Some(QualityPrompt::ConversionRequired {
                                    copy,
                                    version,
                                    cinema,
                                    stream,
                                    ..
                                }) = v.library.quality_prompt.take()
                                    && let Some((server, mut movie, source)) =
                                        v.library.source(copy, version)
                                {
                                    if v.library.starting_from_beginning() {
                                        movie.resume = 0.;
                                    }
                                    v.begin_playback(
                                        *stream,
                                        (server, movie, source),
                                        cinema,
                                        w,
                                        cx,
                                    );
                                }
                            })),
                        );
                        body = body
                            .child(
                                HikBanner::new(
                                    "quality-conversion-warning",
                                    if is_remux {
                                        "Server requires remux"
                                    } else {
                                        "Server requires conversion"
                                    },
                                )
                                .tone(BannerTone::Warn)
                                .description(explanation.clone()),
                            )
                            .child(row);
                    }
                }
            } else if let Some((ci, si)) = self.library.choice {
                let o = &self.preferences.snapshot().cinema;
                while handles.len() < 3 {
                    handles.push(cx.focus_handle().tab_stop(true));
                }
                if !self.busy {
                    order.extend(handles[..3].iter().cloned());
                }
                let label = if o.count == 0 || self.catalog.current().is_none() {
                    "Start cinema"
                } else {
                    "Start trailers"
                };
                let description = if o.count == 0 {
                    "Play the introduction before the movie."
                } else if self.catalog.current().is_none() {
                    "Seerr is disconnected. Cinema will open with the introduction only."
                } else {
                    "Play original theatrical trailers when available, then the introduction."
                };
                body = body
                    .child(div().text_color(t.text_secondary).child(description))
                    .child(
                        Page::row()
                            .flex_wrap()
                            .child(
                                HikButton::new("other-source", "Back")
                                    .track_focus(&handles[0])
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.library.choice = None;
                                        v.library.quality_override = None;
                                        v.library.allow_conversion_once = false;
                                        v.library.restart_once = false;
                                        v.error = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                HikButton::new("movie-only", "Just the movie")
                                    .track_focus(&handles[1])
                                    .disabled(self.busy)
                                    .on_click(
                                        cx.listener(move |v, _, w, cx| v.start(ci, si, w, cx)),
                                    ),
                            )
                            .child(
                                HikButton::new("start-cinema", label)
                                    .variant(ButtonVariant::PrimaryCta)
                                    .track_focus(&handles[2])
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.start_screening(ci, si, true, w, cx)
                                    })),
                            ),
                    );
            } else {
                let now = Instant::now();
                let mode = self.active_quality_mode();
                let measuring =
                    self.library.throughput.any_measuring() || !self.library.hydrating.is_empty();
                if handles.len() == count {
                    handles.push(cx.focus_handle().tab_stop(true));
                }
                let refresh_focus = handles[count].clone();
                if !self.busy && !measuring {
                    order.push(refresh_focus.clone());
                }
                count += 1;
                body = body.child(
                    Page::row()
                        .justify_between()
                        .items_center()
                        .child(HikStatusPill::new(
                            "quality-mode",
                            format!("Quality · {}", mode.label()),
                        ))
                        .child(
                            HikButton::new("refresh-speeds", "Refresh speeds")
                                .small(true)
                                .track_focus(&refresh_focus)
                                .disabled(self.busy || measuring)
                                .on_click(cx.listener(|v, _, _, cx| v.measure(true, cx))),
                        ),
                );
                let recommended = self.library.throughput.recommended_source(
                    title
                        .copies
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (account, movie))| {
                            let server = self.library.accounts.get(*account)?;
                            Some((i, server.id.as_str(), movie.sources.as_slice()))
                        }),
                    now,
                );
                for (ci, (account, movie)) in title.copies.iter().enumerate() {
                    let Some(server) = self.library.accounts.get(*account) else {
                        continue;
                    };
                    let probe = self.library.throughput.state(&server.id, now);
                    let estimate = match probe {
                        jellyfin::ProbeState::Measured(est) => Some(est),
                        _ => None,
                    };
                    let preferred = recommended.is_some_and(|(copy, _)| copy == ci);
                    let (speed, tone) = match probe {
                        jellyfin::ProbeState::Measuring => {
                            ("Measuring…".into(), StatusTone::Accent)
                        }
                        jellyfin::ProbeState::Measured(est) => (
                            format!("≈ {:.1} Mbps", est.mbps()),
                            if preferred {
                                StatusTone::Ok
                            } else {
                                StatusTone::Neutral
                            },
                        ),
                        jellyfin::ProbeState::Unknown => {
                            ("Speed unknown".into(), StatusTone::Neutral)
                        }
                        jellyfin::ProbeState::Offline => ("Offline".into(), StatusTone::Danger),
                    };
                    let mut badge = HikStatusPill::new(format!("speed-{ci}"), speed).tone(tone);
                    if let jellyfin::ProbeState::Measured(est) = probe {
                        badge = badge.aria_label(est.format_dated(now));
                    }
                    let mut card = HikCard::new(format!("source-{ci}"))
                        .title(server.name.clone())
                        .trailing(badge);
                    let hydrating = self
                        .library
                        .hydrating
                        .iter()
                        .any(|(a, id)| *a == *account && id == &movie.id);
                    if hydrating {
                        card = card.child(browse::loading_bar_compact(
                            format!("loading-versions-{ci}"),
                            "Loading versions…",
                            t,
                        ));
                    } else if movie.sources.is_empty() {
                        card = card.description("No playable versions found on this server.");
                    }
                    for (si, source) in movie.sources.iter().enumerate() {
                        let resume = if self.library.restart_from_beginning {
                            0.
                        } else {
                            self.watch
                                .retry
                                .override_resume(server, movie)
                                .unwrap_or(movie.resume)
                        };
                        let restart_focus = if resume > 0. {
                            if handles.len() == count {
                                handles.push(cx.focus_handle().tab_stop(true));
                            }
                            let focus = handles[count].clone();
                            if !self.busy {
                                order.push(focus.clone());
                            }
                            count += 1;
                            Some(focus)
                        } else {
                            None
                        };
                        if handles.len() == count {
                            handles.push(cx.focus_handle().tab_stop(true));
                        }
                        let focus = handles[count].clone();
                        if !self.busy {
                            order.push(focus.clone());
                        }
                        count += 1;
                        let label = if self.library.restart_from_beginning {
                            "Start from beginning".into()
                        } else if resume > 0. {
                            format!("Resume {}", watch::time(resume))
                        } else {
                            "Play".into()
                        };
                        let best = recommended == Some((ci, si));
                        let note = match jellyfin::assess_source(mode, &movie.sources, si, estimate)
                        {
                            jellyfin::SourceAdvice::DirectPlayReady if best => {
                                Some((StatusTone::Ok, "Recommended"))
                            }
                            jellyfin::SourceAdvice::AutoPreferLowerCopy { .. } => {
                                Some((StatusTone::Warn, "Lower bitrate available"))
                            }
                            jellyfin::SourceAdvice::AutoNeedsTranscode { .. } => {
                                Some((StatusTone::Warn, "Conversion needed"))
                            }
                            jellyfin::SourceAdvice::OriginalLikelyToBuffer { .. } => {
                                Some((StatusTone::Warn, "May buffer"))
                            }
                            _ => None,
                        };
                        let quality = source.picker_quality();
                        let summary = if movie.sources.len() > 1 {
                            format!("{} · {quality}", si + 1)
                        } else {
                            quality
                        };
                        let bitrate = if source.bitrate_bps.is_some() {
                            source.bitrate.as_str()
                        } else {
                            "Bitrate unknown"
                        };
                        let action =
                            format!("{label} · {} · {} · {bitrate}", server.name, source.quality);
                        let primary = HikButton::new(format!("start-{ci}-{si}"), label)
                            .aria_label(action)
                            .tooltip(HikTooltip::new(source.quality.clone()))
                            .track_focus(&focus)
                            .disabled(self.busy)
                            .when(best, |b| b.variant(ButtonVariant::Ok))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.library.restart_once = false;
                                v.choose_source(ci, si, w, cx);
                            }));
                        let actions = if let Some(restart_focus) = restart_focus {
                            let restart_action = format!(
                                "Start from beginning · {} · {} · {bitrate}",
                                server.name, source.quality
                            );
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    HikButton::new(
                                        format!("restart-{ci}-{si}"),
                                        "Start from beginning",
                                    )
                                    .aria_label(restart_action)
                                    .tooltip(HikTooltip::new(source.quality.clone()))
                                    .track_focus(&restart_focus)
                                    .disabled(self.busy)
                                    .on_click(cx.listener(
                                        move |v, _, w, cx| {
                                            v.choose_source_from_start(ci, si, w, cx)
                                        },
                                    )),
                                )
                                .child(primary)
                                .into_any_element()
                        } else {
                            primary.into_any_element()
                        };
                        card = card.child(
                            Page::row()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(150.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(summary),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .flex_wrap()
                                                .text_size(px(12.))
                                                .text_color(t.text_secondary)
                                                .gap(px(6.))
                                                .child(bitrate.to_owned())
                                                .when_some(note, |row, (tone, text)| {
                                                    row.child(HikStatusDot::new(tone)).child(text)
                                                }),
                                        ),
                                )
                                .child(actions),
                        );
                    }
                    body = body.child(card);
                }
                if self.library.checking > 0 {
                    body = body.child(browse::loading_bar_compact(
                        "other-copies",
                        "Checking other servers…",
                        t,
                    ));
                }
            }
            if self.busy {
                body = body.child(browse::loading_bar_compact(
                    "starting",
                    if m.is_episode() {
                        "Opening episode…"
                    } else {
                        "Opening movie…"
                    },
                    t,
                ));
            }
        }
        let height = (w.viewport_size().height.as_f32() - 120.).clamp(128., 520.);
        let title_label = if self.library.quality_prompt.is_some() {
            "Playback quality"
        } else if self.library.choice.is_some() {
            "Cinema Mode"
        } else {
            "Choose a source"
        };
        let card = div()
            .id("source-picker")
            .debug_selector(|| "source-picker".into())
            .role(gpui::Role::Dialog)
            .aria_label(title_label)
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(540.))
            .bg(bg)
            .text_color(t.text_primary)
            .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
            .overflow_hidden()
            .border_1()
            .border_color(t.border_strong)
            .shadow(t.float_shadows())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .px(px(18.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title_label),
                    )
                    .child(
                        HikButton::new("cancel-source", "Cancel")
                            .track_focus(cancel)
                            .on_click(cx.listener(|v, _, w, cx| v.close_sources(w, cx))),
                    ),
            )
            .child(
                HikScrollArea::new("source-list", scroll)
                    .max_height(px(height))
                    .corner_radius(px(10.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .padding_trbl(px(14.), px(18.), px(18.), px(18.))
                    .content(body),
            );
        Panel::new(card, FocusTrap::new(order))
    }
}

fn metadata(movie: &Movie, t: &HikTheme) -> gpui::Div {
    div().text_size(px(13.)).text_color(t.text_secondary).child(
        [&movie.year, &movie.runtime, &movie.rating]
            .into_iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  "),
    )
}
