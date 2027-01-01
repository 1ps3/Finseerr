//! Native TV season and episode browser sharing the FinSeerr shell, navigation,
//! sidebar and source picker. All network and image decoding work stays off the
//! GPUI thread and is guarded by series/season/artwork generations and account scope.
use super::*;
use gpui::{Pixels, Point};
use model::{ArtKey, SeasonEntry};
use std::collections::{HashMap, HashSet, VecDeque};

mod model;
#[cfg(test)]
mod tests;
mod ui;
mod viewport;

/// Maximum consecutive 100%-watched regular seasons to inspect automatically on
/// initial series open while locating the viewer's resume / up-next season.
const MAX_AUTO_ADVANCE_SEASONS: usize = 6;
/// Maximum concurrent episode/hero artwork workers per series view.
const MAX_ART_LANES: usize = 4;
/// Coalesce rapid artwork arrival notifications into batched UI renders (~2 frames at 60Hz).
const ART_NOTIFY_COALESCE: std::time::Duration = std::time::Duration::from_millis(32);

/// Session-owned TV browser state. Implements `Default` so `Session` can embed
/// `tv: tv::Tv` without extra construction wiring.
#[derive(Default)]
pub struct Tv {
    active: Option<SeriesScene>,
    generation: u64,
    season_generation: u64,
    artwork_generation: u64,
    back_focus: Option<FocusHandle>,
    season_select: Option<Entity<HikSelect>>,
    last_rendered_epoch: Rc<Cell<Option<u64>>>,
}

#[derive(Default)]
struct HoverPlay {
    hovered: Option<String>,
    scales: HashMap<String, f32>,
    last_anim: Option<std::time::Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ObservedEpisodeViewport {
    generation: u64,
    season_generation: u64,
    item_count: usize,
    compact: bool,
    grid_width: i32,
    viewport_height: i32,
    vis_top: i32,
    vis_bottom: i32,
    scroll_y: i32,
    max_scroll_y: i32,
}

enum ArtJob {
    Fetch {
        key: ArtKey,
        make_blur: bool,
    },
    BlurCached {
        ep_id: String,
        art: artwork::Artwork,
    },
}

impl ArtJob {
    fn key(&self) -> ArtKey {
        match self {
            Self::Fetch { key, .. } => key.clone(),
            Self::BlurCached { ep_id, .. } => ArtKey::EpisodeThumb(ep_id.clone()),
        }
    }
}

struct SeriesScene {
    /// Stable Jellyfin account identifier (`Server.id`, i.e. `"{server_id}:{user_id}"`).
    server_account: String,
    server_name: String,
    series_id: String,
    series: Movie,
    genres: Vec<String>,
    certification: String,
    directors: Vec<String>,
    has_backdrop: bool,
    backdrop_source: Option<(String, &'static str)>,
    origin: PageId,
    library_offset: Option<Point<Pixels>>,
    scroll_offset: Rc<Cell<Point<Pixels>>>,
    saved_focus: Option<FocusHandle>,
    refresh_on_return: bool,
    played_season: Option<String>,
    width: f32,
    compact: bool,
    latest_metrics: viewport::EpisodeGridMetrics,
    episode_window: viewport::EpisodeRowWindow,
    episode_window_season: Option<String>,
    last_probe: Rc<Cell<Option<ObservedEpisodeViewport>>>,
    episode_focus: HashMap<String, FocusHandle>,
    more_overview: bool,
    loading_series: bool,
    series_error: Option<String>,
    seasons: Vec<SeasonEntry>,
    selected_season: Option<String>,
    episodes: HashMap<String, Vec<Movie>>,
    loading_season: Option<String>,
    refreshing_season: bool,
    season_error: Option<String>,
    prefetched_seasons: HashSet<String>,
    revealed: HashSet<String>,
    images: HashMap<ArtKey, artwork::Artwork>,
    blurred_thumbs: HashMap<String, Arc<gpui::RenderImage>>,
    blurred_labels: Rc<std::cell::RefCell<viewport::BlurredLabelCache<Arc<gpui::RenderImage>>>>,
    hover_play: Rc<std::cell::RefCell<HoverPlay>>,
    failed_art: HashSet<ArtKey>,
    art_queue: VecDeque<ArtJob>,
    art_in_flight: HashSet<ArtKey>,
    art_retain: HashSet<ArtKey>,
    art_pinned: HashSet<String>,
    thumb_lru: HashMap<String, u64>,
    thumb_clock: u64,
    art_workers: usize,
    art_notify_pending: usize,
    art_notify_scheduled: bool,
    art_notify_seq: u64,
    #[cfg(test)]
    art_notify_count: usize,
}

impl SeriesScene {
    fn new(
        server_account: String,
        server_name: String,
        series_id: String,
        series: Movie,
        origin: PageId,
        library_offset: Option<Point<Pixels>>,
        width: f32,
    ) -> Self {
        let genres = series.genres.clone();
        let backdrop_source = series
            .landscape_art()
            .map(|(id, kind)| (id.to_owned(), kind));
        let has_backdrop = backdrop_source.is_some();
        let clamped_width = width.max(320.);
        Self {
            server_account,
            server_name,
            series_id,
            series,
            genres,
            certification: String::new(),
            directors: Vec::new(),
            has_backdrop,
            backdrop_source,
            origin,
            library_offset,
            scroll_offset: Rc::default(),
            saved_focus: None,
            refresh_on_return: false,
            played_season: None,
            width: clamped_width,
            compact: false,
            latest_metrics: viewport::EpisodeGridMetrics::initial(clamped_width, 720.0),
            episode_window: viewport::EpisodeRowWindow::default(),
            episode_window_season: None,
            last_probe: Rc::default(),
            episode_focus: HashMap::new(),
            more_overview: false,
            loading_series: true,
            series_error: None,
            seasons: Vec::new(),
            selected_season: None,
            episodes: HashMap::new(),
            loading_season: None,
            refreshing_season: false,
            season_error: None,
            prefetched_seasons: HashSet::new(),
            revealed: HashSet::new(),
            images: HashMap::new(),
            blurred_thumbs: HashMap::new(),
            blurred_labels: Rc::default(),
            hover_play: Rc::default(),
            failed_art: HashSet::new(),
            art_queue: VecDeque::new(),
            art_in_flight: HashSet::new(),
            art_retain: HashSet::new(),
            art_pinned: HashSet::new(),
            thumb_lru: HashMap::new(),
            thumb_clock: 0,
            art_workers: 0,
            art_notify_pending: 0,
            art_notify_scheduled: false,
            art_notify_seq: 0,
            #[cfg(test)]
            art_notify_count: 0,
        }
    }

    fn release_images(&mut self, cx: &mut App) {
        for (_, image) in self.images.drain() {
            image.release(cx);
        }
        for (_, image) in self.blurred_thumbs.drain() {
            cx.drop_image(image, None);
        }
        for image in self.blurred_labels.borrow_mut().clear() {
            cx.drop_image(image, None);
        }
        self.thumb_lru.clear();
        self.art_queue.clear();
        self.art_in_flight.clear();
        self.art_retain.clear();
        self.art_pinned.clear();
        self.art_workers = 0;
        self.art_notify_pending = 0;
        self.art_notify_scheduled = false;
        self.episode_focus.clear();
    }

    fn resolved_episode_window(
        &self,
        season_id: &str,
        total_items: usize,
        compact: bool,
        viewport_height: f32,
    ) -> viewport::EpisodeRowWindow {
        let same_season = self.episode_window_season.as_deref() == Some(season_id);
        if same_season
            && self.episode_window.total_items == total_items
            && self.episode_window.compact == compact
            && (self.latest_metrics.grid_width - self.width).abs() < 1.0
            && (total_items == 0 || !self.episode_window.materialized.is_empty())
        {
            return self.episode_window.clone();
        }
        let mut metrics = if same_season {
            self.latest_metrics
        } else {
            viewport::EpisodeGridMetrics::initial(self.width, viewport_height)
        };
        metrics.grid_width = self.width;
        if !metrics.viewport_height.is_finite() || metrics.viewport_height <= 0.0 {
            metrics.viewport_height = if viewport_height.is_finite() && viewport_height > 0.0 {
                viewport_height
            } else {
                720.0
            };
            metrics.vis_bottom = metrics.vis_top + metrics.viewport_height;
        }
        viewport::compute_episode_window(total_items, compact, metrics)
    }

    fn reset_episode_viewport(&mut self, viewport_height: f32) {
        self.episode_window_season = None;
        self.last_probe.set(None);
        self.latest_metrics = viewport::EpisodeGridMetrics::initial(self.width, viewport_height);
        self.episode_window = viewport::EpisodeRowWindow::default();
    }

    fn touch_thumb(&mut self, ep_id: &str) {
        self.thumb_clock = self.thumb_clock.saturating_add(1);
        self.thumb_lru.insert(ep_id.to_owned(), self.thumb_clock);
    }

    fn episode_needs_blur(&self, ep_id: &str, hide_spoilers: bool) -> bool {
        if !hide_spoilers {
            return false;
        }
        self.selected_episodes().is_some_and(|eps| {
            eps.iter()
                .find(|ep| ep.id == ep_id)
                .is_some_and(|ep| model::is_spoiler_hidden(ep, &self.revealed))
        })
    }

    fn prune_episode_thumb_cap(&mut self, cx: &mut App) {
        let mut thumb_count = self
            .images
            .keys()
            .filter(|k| matches!(k, ArtKey::EpisodeThumb(_)))
            .count();
        while thumb_count > viewport::MAX_CACHED_EPISODE_THUMBS {
            let mut unpinned: Option<(u64, String)> = None;
            for key in self.images.keys() {
                let ArtKey::EpisodeThumb(id) = key else {
                    continue;
                };
                let touched = self.thumb_lru.get(id).copied().unwrap_or(0);
                if !self.art_pinned.contains(id)
                    && unpinned
                        .as_ref()
                        .is_none_or(|(t, best_id)| (touched, id.as_str()) < (*t, best_id.as_str()))
                {
                    unpinned = Some((touched, id.clone()));
                }
            }
            // At large desktop sizes more than 96 cards can be visible. Keep those
            // textures until they leave the viewport or the user resizes.
            let Some((_, evict_id)) = unpinned else {
                break;
            };
            if let Some(image) = self.images.remove(&ArtKey::EpisodeThumb(evict_id.clone())) {
                image.release(cx);
                thumb_count = thumb_count.saturating_sub(1);
            } else {
                break;
            }
            if let Some(blur) = self.blurred_thumbs.remove(&evict_id) {
                cx.drop_image(blur, None);
            }
            self.thumb_lru.remove(&evict_id);
        }
    }

    fn selected_season_entry(&self) -> Option<&SeasonEntry> {
        let id = self.selected_season.as_deref()?;
        self.seasons.iter().find(|s| s.id == id)
    }

    fn selected_episodes(&self) -> Option<&[Movie]> {
        let id = self.selected_season.as_deref()?;
        self.episodes.get(id).map(Vec::as_slice)
    }

    fn fallback_backdrop_episode(&self, hide_spoilers: bool) -> Option<&str> {
        self.selected_episodes()?
            .iter()
            .find(|ep| {
                ep.has_poster && (!hide_spoilers || !model::is_spoiler_hidden(ep, &self.revealed))
            })
            .map(|ep| ep.id.as_str())
    }
}

fn load_initial_series(
    server: &Server,
    series_id: &str,
    keep_season_id: Option<&str>,
    target_season_number: Option<u32>,
) -> Result<InitialSeriesLoad, String> {
    let raw_seasons = server.seasons(series_id)?;
    let seasons = model::sort_seasons(raw_seasons);
    let mut episodes: HashMap<String, Vec<Movie>> = HashMap::new();
    let mut initial_season: Option<String> = None;
    let mut season_error: Option<String> = None;

    let fetch_season = |season_id: &str| -> Result<Vec<Movie>, String> {
        let raw = server.episodes(series_id, season_id)?;
        let scoped: Vec<Movie> = raw
            .into_iter()
            .filter(|ep| ep.account() == server.id)
            .collect();
        Ok(model::sort_episodes(scoped))
    };

    // Choose explicit target season when refreshing or opening from an episode.
    let explicit = keep_season_id
        .and_then(|id| seasons.iter().find(|s| s.id == id))
        .or_else(|| target_season_number.and_then(|n| seasons.iter().find(|s| s.number == n)));

    if let Some(target) = explicit {
        initial_season = Some(target.id.clone());
        match fetch_season(&target.id) {
            Ok(sorted) => {
                episodes.insert(target.id.clone(), sorted);
            }
            Err(err) => season_error = Some(err),
        }
    } else if !seasons.is_empty() {
        let mut scanned = 0usize;
        let mut all_regular_watched = true;
        let mut saw_regular = false;
        for season in &seasons {
            if season.number == 0 && saw_regular {
                break;
            }
            if season.number > 0 {
                saw_regular = true;
            }
            // Skip already-watched regular seasons directly using season-level
            // UserData instead of issuing serial `episodes()` HTTP calls.
            if model::season_known_watched(season) {
                continue;
            }
            scanned += 1;
            initial_season = Some(season.id.clone());
            match fetch_season(&season.id) {
                Ok(sorted) => {
                    let advance = season.number > 0
                        && (sorted.is_empty() || model::should_auto_advance_season(&sorted));
                    episodes.insert(season.id.clone(), sorted);
                    if !advance {
                        all_regular_watched = false;
                        break;
                    }
                    if scanned >= MAX_AUTO_ADVANCE_SEASONS {
                        all_regular_watched = false;
                        break;
                    }
                }
                Err(err) => {
                    all_regular_watched = false;
                    season_error = Some(err);
                    break;
                }
            }
        }
        // If every regular season is completely watched with no active resume,
        // start calmly on the first regular season (fetching it once if skipped).
        if saw_regular && all_regular_watched {
            let fallback_id = seasons
                .iter()
                .find(|s| s.number > 0 && episodes.get(&s.id).is_none_or(|eps| !eps.is_empty()))
                .or_else(|| seasons.iter().find(|s| s.number > 0))
                .or(seasons.first())
                .map(|s| s.id.clone());
            if let Some(id) = fallback_id {
                if !episodes.contains_key(&id) {
                    match fetch_season(&id) {
                        Ok(sorted) => {
                            episodes.insert(id.clone(), sorted);
                        }
                        Err(err) => season_error = Some(err),
                    }
                }
                initial_season = Some(id);
            }
        }
    }

    Ok(InitialSeriesLoad {
        seasons: seasons.into_iter().map(SeasonEntry::from).collect(),
        initial_season,
        episodes,
        season_error,
    })
}

struct InitialSeriesLoad {
    seasons: Vec<SeasonEntry>,
    initial_season: Option<String>,
    episodes: HashMap<String, Vec<Movie>>,
    season_error: Option<String>,
}

impl Tv {
    pub(crate) fn current_series_info(&self) -> Option<(String, Movie)> {
        self.active
            .as_ref()
            .map(|scene| (scene.server_account.clone(), scene.series.clone()))
    }

    pub(crate) fn is_loading_series(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|scene| scene.loading_series)
    }

    /// True when a series browser session is currently open (including while
    /// temporarily visiting Sources or Player from that series).
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Jellyfin item ID of the currently open series, if any.
    pub fn active_series_id(&self) -> Option<&str> {
        self.active.as_ref().map(|s| s.series_id.as_str())
    }

    /// Stable Jellyfin `server_account` (`Server.id`) of the currently open series, if any.
    pub fn active_account(&self) -> Option<&str> {
        self.active.as_ref().map(|s| s.server_account.as_str())
    }

    /// Return the next episode after `item_id` for autoplay, strictly scoped to
    /// `server_account`. Checks the current season first, then the next cached
    /// regular season (never auto-jumping into Specials or across accounts).
    pub fn next(&self, server_account: &str, item_id: &str) -> Option<jellyfin::Movie> {
        let scene = self.active.as_ref()?;
        model::next_episode(
            server_account,
            &scene.server_account,
            &scene.seasons,
            &scene.episodes,
            item_id,
        )
    }

    /// Update cached episode playback progress/watched state immediately when
    /// Player pauses, stops, or completes an episode on `server_account`.
    pub fn record_playback(
        &mut self,
        server_account: &str,
        item_id: &str,
        position: f64,
        ended: bool,
    ) -> bool {
        let Some(scene) = &mut self.active else {
            return false;
        };
        if scene.server_account != server_account {
            return false;
        }
        let changed = model::apply_playback_update(&mut scene.episodes, item_id, position, ended);
        if changed {
            scene.played_season = scene
                .episodes
                .iter()
                .find(|(_, eps)| eps.iter().any(|e| e.id == item_id))
                .map(|(season, _)| season.clone());
            scene.refresh_on_return = true;
        }
        changed
    }

    /// Drop the active series state, release decoded GPU images and invalidate
    /// all in-flight season, episode and artwork requests.
    pub fn clear(&mut self, cx: &mut App) {
        self.generation = self.generation.wrapping_add(1);
        self.season_generation = self.season_generation.wrapping_add(1);
        self.artwork_generation = self.artwork_generation.wrapping_add(1);
        self.last_rendered_epoch.set(None);
        if let Some(mut scene) = self.active.take() {
            scene.release_images(cx);
        }
    }
}

impl Session {
    /// Open the native TV season and episode browser for `movie` (a Jellyfin
    /// Series item, or an Episode whose `series_id` identifies its parent series).
    pub fn open_series(&mut self, movie: jellyfin::Movie, w: &mut Window, cx: &mut Context<Self>) {
        let account_id = movie.account().to_owned();
        if account_id.is_empty() {
            self.fail(
                "This series is missing its Jellyfin account scope. Refresh and try again.",
                cx,
            );
            return;
        }
        let Some(server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| s.id == account_id)
        else {
            self.fail(
                "This series belongs to a Jellyfin account that is no longer connected.",
                cx,
            );
            return;
        };
        self.open_series_on(server, movie, w, cx);
    }

    /// Open a series when the caller already holds the server's index in
    /// `self.library.servers()`. Still verifies `movie.account() == server.id`.
    pub fn open_series_for(
        &mut self,
        account: usize,
        movie: jellyfin::Movie,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.library.servers().get(account).cloned() else {
            self.fail("This Jellyfin server is no longer connected.", cx);
            return;
        };
        if movie.account() != server.id {
            self.fail(
                "This series does not belong to the selected Jellyfin account.",
                cx,
            );
            return;
        }
        self.open_series_on(server, movie, w, cx);
    }

    pub(crate) fn open_series_by_account(
        &mut self,
        account_id: &str,
        movie: jellyfin::Movie,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| s.id == account_id)
        else {
            return false;
        };
        self.open_series_on(server, movie, w, cx);
        true
    }

    fn open_series_on(
        &mut self,
        server: Server,
        movie: jellyfin::Movie,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (series_id, target_season_number, fetch_details) = if movie.is_episode() {
            let Some(sid) = movie
                .series_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            else {
                self.fail("This episode does not identify its parent series.", cx);
                return;
            };
            (sid, movie.season_number, true)
        } else {
            if movie.id.trim().is_empty() {
                self.fail("This series has an invalid item identifier.", cx);
                return;
            }
            let resume_season = self.library.resume_season(&server.id, &movie.id);
            (
                movie.id.clone(),
                resume_season,
                movie.is_series() || movie.series,
            )
        };

        if self.page == PageId::Sources {
            self.close_sources(w, cx);
        }
        let displayed = self.displayed_page();
        let (origin, library_offset) = if displayed == PageId::Series {
            self.tv
                .active
                .as_ref()
                .map(|s| (s.origin, s.library_offset))
                .unwrap_or((PageId::Library, None))
        } else {
            if displayed == PageId::Details {
                self.remember_scene(w, cx);
            } else if displayed == PageId::Discovery {
                self.discovery.offset = self.discovery.scroll.offset();
            }
            let offset = (displayed == PageId::Library).then(|| self.library.scroll.offset());
            (displayed, offset)
        };

        self.tv.clear(cx);
        let back_focus = self
            .tv
            .back_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let _ = self.ensure_season_select(w, cx);

        let initial_width = if self.shell.is_compact() {
            (w.viewport_size().width.as_f32() - 32.).max(320.)
        } else {
            self.discovery.width.max(320.)
        };
        let mut scene = SeriesScene::new(
            server.id.clone(),
            server.name.clone(),
            series_id,
            movie,
            origin,
            library_offset,
            initial_width,
        );
        scene.compact = self.shell.is_compact();
        scene.latest_metrics =
            viewport::EpisodeGridMetrics::initial(initial_width, w.viewport_size().height.as_f32());
        self.tv.active = Some(scene);
        self.sync_season_select(w, cx);
        self.go(PageId::Series, cx);
        self.tv.last_rendered_epoch.set(Some(self.epoch));
        let focus = if self.shell.is_compact() {
            back_focus
        } else {
            self.shell.focus_handle(cx)
        };
        w.focus(&focus, cx);
        self.fetch_series_initial(server, target_season_number, fetch_details, None, w, cx);
    }

    /// Leave the Series screen, release TV resources and restore the originating view
    /// (Details, Discovery, Ticket Book or Library with its saved scroll & focus).
    pub fn leave_series(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == PageId::Sources {
            self.close_sources(w, cx);
        }
        let (origin, library_offset) = self
            .tv
            .active
            .as_ref()
            .map(|scene| (scene.origin, scene.library_offset))
            .unwrap_or((PageId::Library, None));
        self.tv.clear(cx);
        if origin == PageId::Details && self.details.is_open() {
            self.resume_detail(w, cx);
            return;
        }
        if origin == PageId::Discovery || self.browsing_discovery(cx) {
            self.return_discovery(w, cx);
            return;
        }
        if origin == PageId::Tickets || self.discovery.nav.read(cx).selected() == "tickets" {
            self.go(PageId::Tickets, cx);
            w.focus(&self.shell.focus_handle(cx), cx);
            return;
        }
        if origin == PageId::Requests || self.discovery.nav.read(cx).selected() == "requests" {
            self.open_requests(w, cx);
            return;
        }
        self.go(PageId::Library, cx);
        if let Some(offset) = library_offset {
            self.library.scroll.set_offset(offset);
        }
        self.library.restore_focus(w, cx);
        self.library_return(w, cx);
    }

    pub(crate) fn remember_series_request(&mut self, w: &Window, cx: &Context<Self>) {
        if let Some(scene) = &mut self.tv.active {
            scene.scroll_offset.set(self.shell.canvas_scroll().offset());
            scene.saved_focus = w.focused(cx);
        }
    }

    /// Return to the currently open Series screen (for example after leaving Player),
    /// restoring scroll position and silently refreshing the active season's progress.
    pub fn return_to_series(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.tv.active.as_ref().map(|s| s.server_account.clone()) else {
            self.back_to_library(w, cx);
            return;
        };
        if !self.library.servers().iter().any(|s| s.id == account) {
            self.tv.clear(cx);
            self.back_to_library(w, cx);
            self.fail("This Jellyfin account is no longer connected.", cx);
            return;
        }
        self.go(PageId::Series, cx);
        self.on_series_return(true, w, cx);
    }

    /// Restore Series focus and artwork after cancelling the source picker overlay
    /// without starting playback (avoids an unnecessary episode refresh).
    pub fn resume_series_after_sources(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Series {
            return;
        }
        self.tv.last_rendered_epoch.set(Some(self.epoch));
        let focus = if let Some(scene) = &mut self.tv.active {
            scene.refresh_on_return = false;
            scene.saved_focus.clone()
        } else {
            None
        };
        if let Some(handle) = focus.as_ref().or(self.tv.back_focus.as_ref()) {
            w.focus(handle, cx);
        }
        self.load_series_art(cx);
    }

    /// Handle Escape on `PageId::Series`, respecting overlays and Compact F6 focus.
    pub fn series_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != PageId::Series
            || self.shell.overlays().top(cx).is_some()
            || event.is_held
            || self.quitting
        {
            return;
        }
        if self.shell.is_compact()
            && !self
                .tv
                .back_focus
                .as_ref()
                .is_some_and(|handle| handle.is_focused(w))
            && !self.shell.focus_handle(cx).is_focused(w)
        {
            return;
        }
        if event.keystroke.key == "escape" {
            self.leave_series(w, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn on_series_return(
        &mut self,
        force_refresh: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != PageId::Series {
            return;
        }
        self.tv.last_rendered_epoch.set(Some(self.epoch));
        let (offset, focus, refresh_season) = {
            let Some(scene) = &mut self.tv.active else {
                return;
            };
            let should_refresh = force_refresh || scene.refresh_on_return;
            scene.refresh_on_return = false;
            let season_id = should_refresh
                .then(|| {
                    scene
                        .played_season
                        .take()
                        .or_else(|| scene.selected_season.clone())
                })
                .flatten();
            (
                scene.scroll_offset.get(),
                scene.saved_focus.clone(),
                season_id,
            )
        };
        self.shell.canvas_scroll().set_offset(offset);
        self.ensure_episode_focus(w, cx);
        if let Some(handle) = focus.as_ref().or(self.tv.back_focus.as_ref()) {
            w.focus(handle, cx);
        }
        self.sync_season_select(w, cx);
        self.load_series_art(cx);
        if let Some(season_id) = refresh_season {
            self.fetch_season_episodes(season_id, true, w, cx);
        }
        cx.notify();
    }

    pub(crate) fn reload_series(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((account_id, preferred_season, fetch_details)) =
            self.tv.active.as_ref().map(|scene| {
                (
                    scene.server_account.clone(),
                    scene.selected_season.clone(),
                    scene.series.is_series() || scene.series.series,
                )
            })
        else {
            return;
        };
        let Some(server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| s.id == account_id)
        else {
            self.fail(
                "This Jellyfin account is no longer connected. Reconnect in Settings.",
                cx,
            );
            return;
        };
        self.tv.generation = self.tv.generation.wrapping_add(1);
        self.tv.season_generation = self.tv.season_generation.wrapping_add(1);
        self.tv.artwork_generation = self.tv.artwork_generation.wrapping_add(1);
        let viewport_h = w.viewport_size().height.as_f32();
        if let Some(scene) = &mut self.tv.active {
            scene.loading_series = true;
            scene.series_error = None;
            scene.season_error = None;
            scene.loading_season = None;
            scene.refreshing_season = false;
            scene.prefetched_seasons.clear();
            scene.failed_art.clear();
            scene.art_queue.clear();
            scene.art_in_flight.clear();
            scene.art_workers = 0;
            scene.art_notify_pending = 0;
            scene.art_notify_scheduled = false;
            scene.reset_episode_viewport(viewport_h);
            for img in scene.blurred_labels.borrow_mut().clear() {
                cx.drop_image(img, Some(w));
            }
        }
        self.fetch_series_initial(server, None, fetch_details, preferred_season, w, cx);
        cx.notify();
    }

    fn fetch_series_initial(
        &mut self,
        server: Server,
        target_season_number: Option<u32>,
        fetch_details: bool,
        keep_season_id: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(scene) = &self.tv.active else {
            return;
        };
        let generation = self.tv.generation;
        let server_account = server.id.clone();
        let series_id = scene.series_id.clone();
        let target_series = series_id.clone();
        // The optional details endpoint can be slow or unavailable. Show the
        // library metadata immediately and load seasons independently.
        if fetch_details {
            let mut series_movie = scene.series.clone();
            series_movie.id = series_id.clone();
            series_movie.series = true;
            let client = server.clone();
            let details = cx
                .background_executor()
                .spawn(async move { client.movie_details(&series_movie).ok() });
            cx.spawn(async move |this, cx| {
                let Some(info) = details.await else { return };
                let _ = this.update(cx, |v, cx| {
                    if v.tv.generation != generation {
                        return;
                    }
                    let Some(scene) = v.tv.active.as_mut() else {
                        return;
                    };
                    if info.movie.account() != scene.server_account
                        || info.movie.id != scene.series_id
                    {
                        return;
                    }
                    scene.series.merge_series_details(info.movie);
                    if !info.genres.is_empty() {
                        scene.genres = info.genres;
                    }
                    scene.certification = info.certification;
                    scene.directors = info.directors;
                    scene.has_backdrop = info.has_backdrop;
                    scene.backdrop_source = info.landscape;
                    v.load_series_art(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        self.load_series_art(cx);
        let task = cx.background_executor().spawn(async move {
            load_initial_series(
                &server,
                &series_id,
                keep_season_id.as_deref(),
                target_season_number,
            )
        });

        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.tv.generation != generation {
                        return;
                    }
                    if !v.library.servers().iter().any(|s| s.id == server_account) {
                        return;
                    }
                    let Some(scene) = &mut v.tv.active else {
                        return;
                    };
                    if scene.server_account != server_account || scene.series_id != target_series {
                        return;
                    }
                    scene.loading_series = false;
                    match result {
                        Ok(loaded) => {
                            scene.seasons = loaded.seasons;
                            scene.selected_season = loaded.initial_season;
                            scene.episodes = loaded.episodes;
                            scene.season_error = loaded.season_error;
                            scene.series_error = None;
                            scene.reset_episode_viewport(w.viewport_size().height.as_f32());
                            v.sync_season_select(w, cx);
                            v.ensure_episode_focus(w, cx);
                            v.load_series_art(cx);
                        }
                        Err(err) => {
                            scene.series_error = Some(err);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn select_season(&mut self, season_id: &str, w: &mut Window, cx: &mut Context<Self>) {
        let viewport_h = w.viewport_size().height.as_f32();
        let mut stale_labels = Vec::new();
        let (should_fetch, changed) = {
            let Some(scene) = &mut self.tv.active else {
                return;
            };
            if !scene.seasons.iter().any(|s| s.id == season_id) {
                return;
            }
            let changed = scene.selected_season.as_deref() != Some(season_id);
            scene.selected_season = Some(season_id.to_owned());
            scene.season_error = None;
            let cached = scene.episodes.contains_key(season_id);
            if changed {
                self.tv.artwork_generation = self.tv.artwork_generation.wrapping_add(1);
                scene.art_queue.clear();
                scene.art_in_flight.clear();
                scene.art_workers = 0;
                scene.art_notify_pending = 0;
                scene.art_notify_scheduled = false;
                scene.reset_episode_viewport(viewport_h);
                scene.hover_play.borrow_mut().scales.clear();
                scene.hover_play.borrow_mut().hovered = None;
                stale_labels = scene.blurred_labels.borrow_mut().clear();
            }
            if changed || cached {
                self.tv.season_generation = self.tv.season_generation.wrapping_add(1);
                scene.loading_season = None;
                scene.refreshing_season = false;
            }
            (!cached, changed)
        };
        for img in stale_labels {
            cx.drop_image(img, Some(w));
        }
        if changed {
            self.ensure_episode_focus(w, cx);
        }
        if should_fetch {
            self.fetch_season_episodes(season_id.to_owned(), false, w, cx);
        } else {
            self.load_series_art(cx);
        }
        cx.notify();
    }

    fn fetch_season_episodes(
        &mut self,
        season_id: String,
        silent_refresh: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((server_account, series_id)) = self
            .tv
            .active
            .as_ref()
            .map(|s| (s.server_account.clone(), s.series_id.clone()))
        else {
            return;
        };
        let Some(server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| s.id == server_account)
        else {
            if let Some(scene) = &mut self.tv.active {
                scene.loading_season = None;
                scene.refreshing_season = false;
                scene.season_error = Some("This Jellyfin account is no longer connected.".into());
            }
            cx.notify();
            return;
        };

        self.tv.season_generation = self.tv.season_generation.wrapping_add(1);
        let generation = self.tv.generation;
        let season_gen = self.tv.season_generation;

        if let Some(scene) = &mut self.tv.active {
            if silent_refresh && scene.episodes.contains_key(&season_id) {
                scene.refreshing_season = true;
                scene.loading_season = None;
            } else {
                scene.loading_season = Some(season_id.clone());
                scene.refreshing_season = false;
            }
            scene.season_error = None;
        }

        let target_season = season_id.clone();
        let target_series = series_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { server.episodes(&target_series, &target_season) });

        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.tv.generation != generation || v.tv.season_generation != season_gen {
                        return;
                    }
                    if !v.library.servers().iter().any(|s| s.id == server_account) {
                        return;
                    }
                    let Some(scene) = &mut v.tv.active else {
                        return;
                    };
                    if scene.server_account != server_account || scene.series_id != series_id {
                        return;
                    }
                    if scene.loading_season.as_deref() == Some(season_id.as_str()) {
                        scene.loading_season = None;
                    }
                    scene.refreshing_season = false;
                    match result {
                        Ok(raw) => {
                            let scoped: Vec<Movie> = raw
                                .into_iter()
                                .filter(|ep| ep.account() == server_account)
                                .collect();
                            let mut incoming = model::sort_episodes(scoped);
                            // A silent return may beat the Stopped report or follow an
                            // offline stop. Keep this session's progress until reopening.
                            if let Some(current) = scene.episodes.get(&season_id) {
                                model::merge_local_playback(current, &mut incoming);
                            }
                            scene.episodes.insert(season_id.clone(), incoming);
                            if scene.selected_season.as_deref() == Some(season_id.as_str()) {
                                scene.season_error = None;
                                v.ensure_episode_focus(w, cx);
                                v.load_series_art(cx);
                            }
                        }
                        Err(err) => {
                            if scene.selected_season.as_deref() == Some(season_id.as_str())
                                && !silent_refresh
                            {
                                scene.season_error = Some(err);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    /// Quietly prefetch the immediately following regular season when opening the
    /// final episode of a season so `Tv::next` continues cleanly across seasons.
    fn prefetch_next_season(&mut self, current_season_id: &str, cx: &mut Context<Self>) {
        let Some((server_account, series_id, next_season_id)) =
            self.tv.active.as_mut().and_then(|scene| {
                let next_id = model::next_regular_season_id(&scene.seasons, current_season_id)?;
                if scene.episodes.contains_key(&next_id)
                    || !scene.prefetched_seasons.insert(next_id.clone())
                {
                    return None;
                }
                Some((
                    scene.server_account.clone(),
                    scene.series_id.clone(),
                    next_id,
                ))
            })
        else {
            return;
        };
        let Some(server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| s.id == server_account)
        else {
            return;
        };
        let generation = self.tv.generation;
        let target_series = series_id.clone();
        let target_season = next_season_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { server.episodes(&target_series, &target_season) });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                if v.tv.generation != generation {
                    return;
                }
                if !v.library.servers().iter().any(|s| s.id == server_account) {
                    return;
                }
                let Some(scene) = &mut v.tv.active else {
                    return;
                };
                if scene.server_account != server_account || scene.series_id != series_id {
                    return;
                }
                match result {
                    Ok(raw) => {
                        let scoped: Vec<Movie> = raw
                            .into_iter()
                            .filter(|ep| ep.account() == server_account)
                            .collect();
                        scene
                            .episodes
                            .entry(next_season_id)
                            .or_insert_with(|| model::sort_episodes(scoped));
                        cx.notify();
                    }
                    Err(_) => {
                        scene.prefetched_seasons.remove(&next_season_id);
                    }
                }
            });
        })
        .detach();
    }

    fn open_episode(
        &mut self,
        season_id: &str,
        episode_index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_offset = self.shell.canvas_scroll().offset();
        let Some((server_account, episode, poster, is_last_in_season)) =
            self.tv.active.as_mut().and_then(|scene| {
                let eps = scene.episodes.get(season_id)?;
                let episode = eps.get(episode_index)?.clone();
                let is_last = episode_index + 1 >= eps.len();
                // Use the series poster (portrait, spoiler-free) for Library's poster cache.
                let poster = scene
                    .images
                    .get(&ArtKey::SeriesPoster(scene.series_id.clone()))
                    .cloned();
                scene.scroll_offset.set(current_offset);
                scene.saved_focus = w.focused(cx);
                scene.refresh_on_return = true;
                Some((scene.server_account.clone(), episode, poster, is_last))
            })
        else {
            return;
        };
        if episode.account() != server_account {
            self.fail(
                "This episode does not belong to the active Jellyfin account.",
                cx,
            );
            return;
        }
        let Some(account_idx) = self
            .library
            .servers()
            .iter()
            .position(|s| s.id == server_account)
        else {
            self.fail(
                "This Jellyfin account is no longer connected. Reconnect in Settings.",
                cx,
            );
            return;
        };
        if is_last_in_season {
            self.prefetch_next_season(season_id, cx);
        }
        // Existing `Session::play_detail` upserts `(account_idx, episode)` into `Library`
        // without altering Library's grid order and opens `Session::show_sources(index, w, cx)`.
        self.play_detail(account_idx, episode, poster, w, cx);
    }

    fn toggle_reveal(&mut self, episode_id: &str, cx: &mut Context<Self>) {
        let Some(scene) = &mut self.tv.active else {
            return;
        };
        if !scene.revealed.remove(episode_id) {
            scene.revealed.insert(episode_id.to_owned());
        }
        self.load_series_art(cx);
        cx.notify();
    }

    fn toggle_reveal_all(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = &mut self.tv.active else {
            return;
        };
        let Some(season_id) = scene.selected_season.as_deref() else {
            return;
        };
        let Some(eps) = scene.episodes.get(season_id) else {
            return;
        };
        let unwatched: Vec<String> = eps
            .iter()
            .filter(|ep| !ep.played)
            .map(|ep| ep.id.clone())
            .collect();
        if unwatched.is_empty() {
            return;
        }
        let all_revealed = unwatched.iter().all(|id| scene.revealed.contains(id));
        if all_revealed {
            for id in unwatched {
                scene.revealed.remove(&id);
            }
        } else {
            for id in unwatched {
                scene.revealed.insert(id);
            }
        }
        self.load_series_art(cx);
        cx.notify();
    }

    fn open_episode_synopsis(
        &mut self,
        season_id: String,
        episode_id: String,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.shell.overlays().has_modal(cx) {
            return;
        }
        let close_focus = cx.focus_handle().tab_stop(true);
        let play_focus = cx.focus_handle().tab_stop(true);
        let scroll = gpui::ScrollHandle::new();
        self.shell.overlays().clone().present(
            hik_gpui::foundation::overlay::Layer::new(
                hik_gpui::foundation::overlay::OverlayKind::Dialog,
                play_focus.clone(),
                w.focused(cx),
            ),
            w,
            cx,
            move |v, _, w, cx| {
                v.episode_synopsis_panel(
                    &season_id,
                    &episode_id,
                    index,
                    &play_focus,
                    &close_focus,
                    &scroll,
                    w,
                    cx,
                )
            },
        );
    }

    fn ensure_season_select(&mut self, w: &Window, cx: &mut Context<Self>) -> Entity<HikSelect> {
        if let Some(select) = &self.tv.season_select {
            return select.clone();
        }
        let overlays = self.shell.overlays().clone();
        let select = cx.new(|cx| {
            HikSelect::new(
                "series-season-select",
                "Season",
                SelectState::new(Vec::new(), 0),
                &overlays,
                cx,
            )
        });
        cx.subscribe_in(&select, w, |v, _, e: &SelectChanged, w, cx| {
            if v.page == PageId::Series {
                v.select_season(&e.0.value, w, cx);
            }
        })
        .detach();
        self.tv.season_select = Some(select.clone());
        select
    }

    fn sync_season_select(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(select) = self.tv.season_select.clone() else {
            return;
        };
        let (items, selected) = match &self.tv.active {
            Some(scene) => (
                scene
                    .seasons
                    .iter()
                    .map(|season| SelectItem::new(season.id.clone(), model::season_label(season)))
                    .collect(),
                scene.selected_season.clone(),
            ),
            None => (Vec::new(), None),
        };
        select.update(cx, |s, cx| {
            let _ = s.replace_items(items, w, cx);
            if let Some(id) = selected.as_deref() {
                s.set_by_value(id, cx);
            }
        });
    }

    pub(crate) fn refresh_series_art(&mut self, cx: &mut Context<Self>) {
        if self.tv.active.is_some() {
            self.load_series_art(cx);
        }
    }

    fn sync_episode_viewport(
        &mut self,
        generation: u64,
        season_id: String,
        compact: bool,
        metrics: viewport::EpisodeGridMetrics,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.displayed_page() != PageId::Series || self.tv.generation != generation {
            return;
        }
        let (scroll_update, art_changed, changed) = {
            let Some(scene) = &mut self.tv.active else {
                return;
            };
            if scene.selected_season.as_deref() != Some(season_id.as_str()) {
                return;
            }
            let item_count = scene.episodes.get(&season_id).map_or(0, Vec::len);
            let same_season = scene.episode_window_season.as_deref() == Some(season_id.as_str());
            let (metrics, scroll_update) = if same_season {
                viewport::reanchor_episode_metrics_on_resize(
                    item_count,
                    compact,
                    &scene.episode_window,
                    metrics,
                )
            } else {
                (metrics, None)
            };
            let next_window = viewport::compute_episode_window(item_count, compact, metrics);
            let changed = !same_season
                || next_window != scene.episode_window
                || (scene.width - metrics.grid_width).abs() >= 1.0
                || scene.compact != compact;
            let art_changed = !same_season
                || next_window.layout.cols != scene.episode_window.layout.cols
                || next_window.visible != scene.episode_window.visible
                || next_window.materialized != scene.episode_window.materialized
                || next_window.art_keep != scene.episode_window.art_keep;
            scene.width = metrics.grid_width.max(320.0);
            scene.compact = compact;
            scene.latest_metrics = metrics;
            scene.episode_window = next_window;
            scene.episode_window_season = Some(season_id);
            (scroll_update, art_changed, changed)
        };
        if let Some(scroll_y) = scroll_update {
            let offset = gpui::point(px(0.), px(-scroll_y));
            self.shell.canvas_scroll().set_offset(offset);
            if let Some(scene) = &self.tv.active {
                scene.scroll_offset.set(offset);
                if let Some(mut observed) = scene.last_probe.get() {
                    observed.scroll_y = scroll_y.round() as i32;
                    scene.last_probe.set(Some(observed));
                }
            }
        }
        if changed {
            self.ensure_episode_focus(w, cx);
            if art_changed {
                self.load_series_art(cx);
            }
            cx.notify();
        }
    }

    fn ensure_episode_focus(&mut self, w: &Window, cx: &mut Context<Self>) {
        let compact = self.shell.is_compact();
        let viewport_h = w.viewport_size().height.as_f32();
        let Some(scene) = &mut self.tv.active else {
            return;
        };
        let mut keep = HashSet::new();
        if let Some(season_id) = scene.selected_season.as_deref()
            && let Some(eps) = scene.episodes.get(season_id)
        {
            let window = scene.resolved_episode_window(season_id, eps.len(), compact, viewport_h);
            let range = window.item_range(window.materialized.clone(), eps.len());
            for ep in &eps[range] {
                keep.insert(ep.id.clone());
            }
        }
        let saved = scene.saved_focus.clone();
        scene.episode_focus.retain(|id, handle| {
            keep.contains(id) || handle.is_focused(w) || saved.as_ref().is_some_and(|s| s == handle)
        });
        for id in keep {
            scene
                .episode_focus
                .entry(id)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
    }

    /// Viewport-aware, bounded artwork loader for the series hero and visible +
    /// overscan episode thumbnails. Skips blurring already-watched episodes or
    /// when spoilers are disabled, prunes offscreen textures, and coalesces
    /// `cx.notify()` redraws across arriving batches.
    fn load_series_art(&mut self, cx: &mut Context<Self>) {
        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers;
        let compact = self.shell.is_compact();
        let Some((server_account, to_spawn)) = self.tv.active.as_mut().map(|scene| {
            let mut desired_retain = HashSet::new();
            let mut desired_thumbs = HashSet::new();
            let mut pinned_thumbs = HashSet::new();
            let mut blur_needed_thumbs = HashSet::new();
            let mut jobs = VecDeque::new();

            if scene.series.has_poster {
                let key = ArtKey::SeriesPoster(scene.series_id.clone());
                desired_retain.insert(key.clone());
                if !scene.images.contains_key(&key)
                    && !scene.failed_art.contains(&key)
                    && !scene.art_in_flight.contains(&key)
                {
                    jobs.push_back(ArtJob::Fetch {
                        key,
                        make_blur: false,
                    });
                }
            }
            let backdrop_key = if let Some((id, kind)) = &scene.backdrop_source {
                Some(ArtKey::SeriesBackdrop(id.clone(), kind))
            } else if scene.has_backdrop {
                Some(ArtKey::SeriesBackdrop(scene.series_id.clone(), "Backdrop"))
            } else {
                None
            };
            if let Some(key) = &backdrop_key {
                desired_retain.insert(key.clone());
                if !scene.images.contains_key(key)
                    && !scene.failed_art.contains(key)
                    && !scene.art_in_flight.contains(key)
                {
                    jobs.push_back(ArtJob::Fetch {
                        key: key.clone(),
                        make_blur: false,
                    });
                }
            }

            let need_backdrop_fallback = backdrop_key
                .as_ref()
                .is_none_or(|k| scene.failed_art.contains(k));

            if let Some(season_id) = scene.selected_season.as_deref()
                && let Some(eps) = scene.episodes.get(season_id)
            {
                let window = scene.resolved_episode_window(
                    season_id,
                    eps.len(),
                    compact,
                    scene.latest_metrics.viewport_height,
                );
                let fallback_backdrop_ep = need_backdrop_fallback
                    .then(|| scene.fallback_backdrop_episode(hide_spoilers))
                    .flatten();
                let plan = viewport::plan_episode_art(
                    eps,
                    &window,
                    hide_spoilers,
                    &scene.revealed,
                    fallback_backdrop_ep,
                );
                for id in &plan.retain {
                    desired_retain.insert(ArtKey::EpisodeThumb(id.clone()));
                }
                if hide_spoilers {
                    for ep in eps {
                        if plan.retain.contains(&ep.id)
                            && model::is_spoiler_hidden(ep, &scene.revealed)
                        {
                            blur_needed_thumbs.insert(ep.id.clone());
                        }
                    }
                }
                desired_thumbs = plan.retain;
                pinned_thumbs = plan.pinned;
                for target in plan.priority_fetch {
                    let key = ArtKey::EpisodeThumb(target.ep_id.clone());
                    if scene.art_in_flight.contains(&key) {
                        continue;
                    }
                    if let Some(existing) = scene.images.get(&key) {
                        if target.make_blur && !scene.blurred_thumbs.contains_key(&target.ep_id) {
                            jobs.push_back(ArtJob::BlurCached {
                                ep_id: target.ep_id,
                                art: existing.clone(),
                            });
                        }
                    } else if !scene.failed_art.contains(&key) {
                        jobs.push_back(ArtJob::Fetch {
                            key,
                            make_blur: target.make_blur,
                        });
                    }
                }
            }

            // Drop artwork outside the active keep-window and unused spoiler blurs.
            scene.images.retain(|key, image| {
                let keep = desired_retain.contains(key);
                if !keep {
                    image.release(cx);
                    if let ArtKey::EpisodeThumb(id) = key {
                        scene.thumb_lru.remove(id);
                    }
                }
                keep
            });
            scene.blurred_thumbs.retain(|id, image| {
                let keep = desired_thumbs.contains(id) && blur_needed_thumbs.contains(id);
                if !keep {
                    cx.drop_image(image.clone(), None);
                }
                keep
            });
            if !hide_spoilers {
                for img in scene.blurred_labels.borrow_mut().clear() {
                    cx.drop_image(img, None);
                }
            }
            for id in &pinned_thumbs {
                if scene.images.contains_key(&ArtKey::EpisodeThumb(id.clone())) {
                    scene.touch_thumb(id);
                }
            }
            scene.art_retain = desired_retain;
            scene.art_pinned = pinned_thumbs;
            scene.prune_episode_thumb_cap(cx);
            scene.art_queue = jobs;

            let to_spawn = MAX_ART_LANES
                .saturating_sub(scene.art_workers)
                .min(scene.art_queue.len());
            (scene.server_account.clone(), to_spawn)
        }) else {
            return;
        };

        if to_spawn == 0 {
            return;
        }
        let Some(server) = self
            .library
            .servers()
            .into_iter()
            .find(|s| s.id == server_account)
        else {
            return;
        };

        let generation = self.tv.generation;
        let art_gen = self.tv.artwork_generation;
        if let Some(scene) = &mut self.tv.active {
            scene.art_workers += to_spawn;
        }

        for _ in 0..to_spawn {
            let client = server.clone();
            let account = server_account.clone();
            let executor = cx.background_executor().clone();
            let renderer = cx.svg_renderer();
            cx.spawn(async move |this, cx| {
                loop {
                    let next = this.update(cx, |v, _| {
                        v.pop_series_art_job(generation, art_gen, &account)
                    });
                    let Ok(Some(job)) = next else {
                        let _ = this.update(cx, |v, _| {
                            v.finish_series_art_worker(generation, art_gen, &account);
                        });
                        break;
                    };
                    let key = job.key();
                    let worker_client = client.clone();
                    let worker_renderer = renderer.clone();
                    let decoded = executor
                        .spawn(async move {
                            match job {
                                ArtJob::Fetch { key, make_blur } => {
                                    let (bytes, is_backdrop) = match &key {
                                        ArtKey::SeriesPoster(id) => {
                                            (worker_client.art(id, "Primary", 500).ok()?, false)
                                        }
                                        ArtKey::SeriesBackdrop(id, kind) => {
                                            (worker_client.art(id, kind, 1920).ok()?, true)
                                        }
                                        ArtKey::EpisodeThumb(id) => {
                                            (worker_client.art(id, "Primary", 640).ok()?, false)
                                        }
                                    };
                                    let art = if is_backdrop {
                                        artwork::Artwork::decode_backdrop(bytes, worker_renderer)?
                                    } else {
                                        artwork::Artwork::decode(bytes, worker_renderer)?
                                    };
                                    let blurred = if make_blur { art.blurred() } else { None };
                                    Some((Some(art), blurred))
                                }
                                ArtJob::BlurCached { art, .. } => {
                                    let blurred = art.blurred()?;
                                    Some((None, Some(blurred)))
                                }
                            }
                        })
                        .await;
                    let committed = this.update(cx, |v, cx| {
                        v.commit_series_art(generation, art_gen, &account, key, decoded, cx);
                    });
                    if committed.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn pop_series_art_job(
        &mut self,
        generation: u64,
        art_gen: u64,
        account: &str,
    ) -> Option<ArtJob> {
        if self.tv.generation != generation || self.tv.artwork_generation != art_gen {
            return None;
        }
        let scene = self.tv.active.as_mut()?;
        if scene.server_account != account {
            return None;
        }
        while let Some(job) = scene.art_queue.pop_front() {
            let key = job.key();
            if !scene.art_retain.contains(&key) || scene.art_in_flight.contains(&key) {
                continue;
            }
            if matches!(job, ArtJob::Fetch { .. })
                && (scene.images.contains_key(&key) || scene.failed_art.contains(&key))
            {
                continue;
            }
            if let ArtJob::BlurCached { ep_id, .. } = &job
                && scene.blurred_thumbs.contains_key(ep_id)
            {
                continue;
            }
            scene.art_in_flight.insert(key);
            return Some(job);
        }
        None
    }

    fn finish_series_art_worker(&mut self, generation: u64, art_gen: u64, account: &str) {
        if self.tv.generation != generation || self.tv.artwork_generation != art_gen {
            return;
        }
        if let Some(scene) = &mut self.tv.active
            && scene.server_account == account
        {
            scene.art_workers = scene.art_workers.saturating_sub(1);
        }
    }

    fn commit_series_art(
        &mut self,
        generation: u64,
        art_gen: u64,
        account: &str,
        key: ArtKey,
        decoded: Option<(Option<artwork::Artwork>, Option<Arc<gpui::RenderImage>>)>,
        cx: &mut Context<Self>,
    ) {
        let valid = self.tv.generation == generation
            && self.tv.artwork_generation == art_gen
            && self
                .tv
                .active
                .as_ref()
                .is_some_and(|s| s.server_account == account);
        if !valid {
            if let Some((image, blurred)) = decoded {
                if let Some(image) = image {
                    image.release(cx);
                }
                if let Some(b) = blurred {
                    cx.drop_image(b, None);
                }
            }
            return;
        }

        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers;
        let mut updated = false;
        let mut flush_pending = false;
        let mut retry_backdrop_fallback = false;

        if let Some(scene) = &mut self.tv.active {
            scene.art_in_flight.remove(&key);
            match decoded {
                Some((image, blurred)) => {
                    if !scene.art_retain.contains(&key) {
                        if let Some(image) = image {
                            image.release(cx);
                        }
                        if let Some(b) = blurred {
                            cx.drop_image(b, None);
                        }
                        flush_pending = scene.art_notify_pending > 0
                            && scene.art_queue.is_empty()
                            && scene.art_in_flight.is_empty();
                    } else {
                        match &key {
                            ArtKey::EpisodeThumb(ep_id) => {
                                let needs_blur = scene.episode_needs_blur(ep_id, hide_spoilers);
                                if let Some(blur_img) = blurred {
                                    if needs_blur {
                                        if let Some(old) =
                                            scene.blurred_thumbs.insert(ep_id.clone(), blur_img)
                                        {
                                            cx.drop_image(old, None);
                                        }
                                        updated = true;
                                    } else {
                                        cx.drop_image(blur_img, None);
                                    }
                                }
                                if let Some(art) = image {
                                    let needs_followup_blur =
                                        needs_blur && !scene.blurred_thumbs.contains_key(ep_id);
                                    let followup =
                                        needs_followup_blur.then(|| ArtJob::BlurCached {
                                            ep_id: ep_id.clone(),
                                            art: art.clone(),
                                        });
                                    scene.touch_thumb(ep_id);
                                    if let Some(old) = scene.images.insert(key, art) {
                                        old.release(cx);
                                    }
                                    scene.prune_episode_thumb_cap(cx);
                                    if let Some(job) = followup {
                                        scene.art_queue.push_front(job);
                                    }
                                    updated = true;
                                }
                            }
                            ArtKey::SeriesPoster(_) | ArtKey::SeriesBackdrop(_, _) => {
                                if let Some(art) = image {
                                    if let Some(old) = scene.images.insert(key, art) {
                                        old.release(cx);
                                    }
                                    updated = true;
                                }
                                if let Some(b) = blurred {
                                    cx.drop_image(b, None);
                                }
                            }
                        }
                    }
                }
                None => {
                    let is_backdrop = matches!(key, ArtKey::SeriesBackdrop(_, _));
                    if !scene.images.contains_key(&key) {
                        scene.failed_art.insert(key);
                        if is_backdrop {
                            retry_backdrop_fallback = true;
                        }
                    }
                    flush_pending = scene.art_notify_pending > 0
                        && scene.art_queue.is_empty()
                        && scene.art_in_flight.is_empty();
                }
            }
        }

        if retry_backdrop_fallback {
            self.load_series_art(cx);
        }
        if updated {
            self.schedule_art_notify(generation, art_gen, cx);
        } else if flush_pending {
            self.flush_art_notify(cx);
        }
    }

    fn flush_art_notify(&mut self, cx: &mut Context<Self>) {
        if let Some(scene) = &mut self.tv.active {
            scene.art_notify_pending = 0;
            scene.art_notify_scheduled = false;
            #[cfg(test)]
            {
                scene.art_notify_count += 1;
            }
            cx.notify();
        }
    }

    fn schedule_art_notify(&mut self, generation: u64, art_gen: u64, cx: &mut Context<Self>) {
        let Some(scene) = &mut self.tv.active else {
            return;
        };
        scene.art_notify_pending = scene.art_notify_pending.saturating_add(1);
        if scene.art_queue.is_empty() && scene.art_in_flight.is_empty() {
            self.flush_art_notify(cx);
            return;
        }
        if scene.art_notify_scheduled {
            return;
        }
        scene.art_notify_scheduled = true;
        scene.art_notify_seq = scene.art_notify_seq.wrapping_add(1);
        let seq = scene.art_notify_seq;
        let delay = cx.background_executor().timer(ART_NOTIFY_COALESCE);
        cx.spawn(async move |this, cx| {
            delay.await;
            let _ = this.update(cx, |v, cx| {
                if v.tv.generation != generation || v.tv.artwork_generation != art_gen {
                    return;
                }
                let should_flush = v.tv.active.as_mut().is_some_and(|scene| {
                    if scene.art_notify_seq != seq {
                        return false;
                    }
                    scene.art_notify_scheduled = false;
                    scene.art_notify_pending > 0
                });
                if should_flush {
                    v.flush_art_notify(cx);
                }
            });
        })
        .detach();
    }
}
