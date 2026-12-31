//! Native TV season and episode browser sharing the FinSeerr shell, navigation,
//! sidebar and source picker. All network and image decoding work stays off the
//! GPUI thread and is guarded by series/season/artwork generations and account scope.
use super::*;
use gpui::{Pixels, Point};
use model::{ArtKey, SeasonEntry};
use std::collections::{HashMap, HashSet};

mod model;
#[cfg(test)]
mod tests;
mod ui;

/// Maximum consecutive 100%-watched regular seasons to inspect automatically on
/// initial series open while locating the viewer's resume / up-next season.
const MAX_AUTO_ADVANCE_SEASONS: usize = 6;
/// Maximum concurrent episode/hero artwork workers per series view.
const MAX_ART_LANES: usize = 3;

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
    backdrop_tag: Option<String>,
    origin: PageId,
    library_offset: Option<Point<Pixels>>,
    scroll_offset: Rc<Cell<Point<Pixels>>>,
    saved_focus: Option<FocusHandle>,
    refresh_on_return: bool,
    played_season: Option<String>,
    width: f32,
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
    blurred_labels: Rc<std::cell::RefCell<HashMap<String, Arc<gpui::RenderImage>>>>,
    hover_play: Rc<std::cell::RefCell<HoverPlay>>,
    failed_art: HashSet<ArtKey>,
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
        let (backdrop_source, backdrop_tag) = match series.landscape_art_with_tag() {
            Some((id, kind, tag)) => (Some((id.to_owned(), kind)), tag.map(str::to_owned)),
            None => (None, None),
        };
        let has_backdrop = backdrop_source.is_some();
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
            backdrop_tag,
            origin,
            library_offset,
            scroll_offset: Rc::default(),
            saved_focus: None,
            refresh_on_return: false,
            played_season: None,
            width: width.max(320.),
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
        }
    }

    fn release_images(&mut self, cx: &mut App) {
        for (_, image) in self.images.drain() {
            image.release(cx);
        }
        for (_, image) in self.blurred_thumbs.drain() {
            cx.drop_image(image, None);
        }
        for (_, image) in self.blurred_labels.borrow_mut().drain() {
            cx.drop_image(image, None);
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
            (movie.id.clone(), None, movie.is_series() || movie.series)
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
        let scene = SeriesScene::new(
            server.id.clone(),
            server.name.clone(),
            series_id,
            movie,
            origin,
            library_offset,
            initial_width,
        );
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
        if let Some(scene) = &mut self.tv.active {
            scene.loading_series = true;
            scene.series_error = None;
            scene.season_error = None;
            scene.loading_season = None;
            scene.refreshing_season = false;
            scene.prefetched_seasons.clear();
            scene.failed_art.clear();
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
                    scene.backdrop_tag = info.landscape_tag;
                    v.load_series_art(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        self.load_series_art(cx);
        let task = cx.background_executor().spawn(async move {
            let raw_seasons = server.seasons(&series_id)?;
            let seasons = model::sort_seasons(raw_seasons);
            let mut episodes: HashMap<String, Vec<Movie>> = HashMap::new();
            let mut initial_season: Option<String> = None;
            let mut season_error: Option<String> = None;

            // Choose explicit target season when refreshing or opening from an episode.
            let explicit = keep_season_id
                .as_deref()
                .and_then(|id| seasons.iter().find(|s| s.id == id))
                .or_else(|| {
                    target_season_number.and_then(|n| seasons.iter().find(|s| s.number == n))
                });

            if let Some(target) = explicit {
                initial_season = Some(target.id.clone());
                match server.episodes(&series_id, &target.id) {
                    Ok(raw) => {
                        let scoped: Vec<Movie> = raw
                            .into_iter()
                            .filter(|ep| ep.account() == server.id)
                            .collect();
                        episodes.insert(target.id.clone(), model::sort_episodes(scoped));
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
                    scanned += 1;
                    initial_season = Some(season.id.clone());
                    match server.episodes(&series_id, &season.id) {
                        Ok(raw) => {
                            let scoped: Vec<Movie> = raw
                                .into_iter()
                                .filter(|ep| ep.account() == server.id)
                                .collect();
                            let sorted = model::sort_episodes(scoped);
                            let advance = season.number > 0
                                && (sorted.is_empty()
                                    || model::should_auto_advance_season(&sorted));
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
                // start calmly on the first regular season while keeping all fetched seasons cached.
                if saw_regular && all_regular_watched {
                    initial_season = seasons
                        .iter()
                        .find(|s| episodes.get(&s.id).is_some_and(|eps| !eps.is_empty()))
                        .or(seasons.first())
                        .map(|s| s.id.clone());
                }
            }

            Ok::<InitialSeriesLoad, String>(InitialSeriesLoad {
                seasons,
                initial_season,
                episodes,
                season_error,
            })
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
                            v.sync_season_select(w, cx);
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
        let should_fetch = {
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
            if changed || cached {
                self.tv.season_generation = self.tv.season_generation.wrapping_add(1);
                scene.loading_season = None;
                scene.refreshing_season = false;
            }
            !cached
        };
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
            let _ = cx.update(|_, cx| {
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

    /// Bounded artwork loader for the series hero and all episode thumbnails in
    /// the selected season (decoding both sharp and spoiler-blurred GPU textures).
    fn load_series_art(&mut self, cx: &mut Context<Self>) {
        let Some((server_account, jobs)) = self.tv.active.as_mut().map(|scene| {
            let mut desired = HashSet::new();
            let mut desired_thumbs = HashSet::new();
            let mut jobs = Vec::new();
            let mut enqueue = |key: ArtKey, tag: Option<String>| {
                if let ArtKey::EpisodeThumb(id) = &key {
                    desired_thumbs.insert(id.clone());
                }
                if desired.insert(key.clone())
                    && !scene.images.contains_key(&key)
                    && !scene.failed_art.contains(&key)
                {
                    jobs.push((key, tag));
                }
            };
            if scene.series.has_poster {
                enqueue(
                    ArtKey::SeriesPoster(scene.series_id.clone()),
                    scene.series.poster_tag.clone(),
                );
            }
            if let Some((id, kind)) = &scene.backdrop_source {
                enqueue(
                    ArtKey::SeriesBackdrop(id.clone(), kind),
                    scene.backdrop_tag.clone(),
                );
            } else if scene.has_backdrop {
                enqueue(
                    ArtKey::SeriesBackdrop(scene.series_id.clone(), "Backdrop"),
                    scene.series.backdrop_tag.clone(),
                );
            }
            if let Some(season_id) = scene.selected_season.as_deref()
                && let Some(eps) = scene.episodes.get(season_id)
            {
                for ep in eps {
                    if ep.has_poster {
                        enqueue(ArtKey::EpisodeThumb(ep.id.clone()), ep.poster_tag.clone());
                    }
                }
            }
            drop(enqueue);
            // Drop thumbnails from previously viewed seasons so GPU memory stays bounded.
            scene.images.retain(|key, image| {
                let keep = desired.contains(key);
                if !keep {
                    image.release(cx);
                }
                keep
            });
            scene.blurred_thumbs.retain(|id, image| {
                let keep = desired_thumbs.contains(id);
                if !keep {
                    cx.drop_image(image.clone(), None);
                }
                keep
            });
            (scene.server_account.clone(), jobs)
        }) else {
            return;
        };
        self.tv.artwork_generation = self.tv.artwork_generation.wrapping_add(1);
        if jobs.is_empty() {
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
        let lanes = jobs.len().min(MAX_ART_LANES);
        for lane in 0..lanes {
            let queue: Vec<(ArtKey, Option<String>)> =
                jobs.iter().skip(lane).step_by(lanes).cloned().collect();
            let client = server.clone();
            let account = server_account.clone();
            let executor = cx.background_executor().clone();
            let renderer = cx.svg_renderer();
            cx.spawn(async move |this, cx| {
                for (key, tag) in queue {
                    let active = this
                        .read_with(cx, |v, _| {
                            v.tv.generation == generation
                                && v.tv.artwork_generation == art_gen
                                && v.tv
                                    .active
                                    .as_ref()
                                    .is_some_and(|s| s.server_account == account)
                        })
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    let worker_client = client.clone();
                    let worker_key = key.clone();
                    let worker_tag = tag;
                    let worker_renderer = renderer.clone();
                    let decoded = executor
                        .spawn(async move {
                            let (bytes, is_backdrop, make_blur) = match &worker_key {
                                ArtKey::SeriesPoster(id) => (
                                    worker_client
                                        .art_with_tag(id, "Primary", 500, worker_tag.as_deref())
                                        .ok()?,
                                    false,
                                    false,
                                ),
                                ArtKey::SeriesBackdrop(id, kind) => (
                                    worker_client
                                        .art_with_tag(id, kind, 1920, worker_tag.as_deref())
                                        .ok()?,
                                    true,
                                    false,
                                ),
                                ArtKey::EpisodeThumb(id) => (
                                    worker_client
                                        .art_with_tag(id, "Primary", 640, worker_tag.as_deref())
                                        .ok()?,
                                    false,
                                    true,
                                ),
                            };
                            let art = if is_backdrop {
                                artwork::Artwork::decode_backdrop(bytes, worker_renderer)?
                            } else {
                                artwork::Artwork::decode(bytes, worker_renderer)?
                            };
                            let blurred = if make_blur { art.blurred() } else { None };
                            Some((art, blurred))
                        })
                        .await;
                    let _ = this.update(cx, |v, cx| {
                        let valid = v.tv.generation == generation
                            && v.tv.artwork_generation == art_gen
                            && v.tv
                                .active
                                .as_ref()
                                .is_some_and(|s| s.server_account == account);
                        if !valid {
                            if let Some((image, blurred)) = decoded {
                                image.release(cx);
                                if let Some(b) = blurred {
                                    cx.drop_image(b, None);
                                }
                            }
                            return;
                        }
                        if let Some(scene) = &mut v.tv.active {
                            match decoded {
                                Some((image, blurred)) => {
                                    if let ArtKey::EpisodeThumb(id) = &key
                                        && let Some(blur_img) = blurred
                                        && let Some(old) =
                                            scene.blurred_thumbs.insert(id.clone(), blur_img)
                                    {
                                        cx.drop_image(old, None);
                                    }
                                    if let Some(old) = scene.images.insert(key, image) {
                                        old.release(cx);
                                    }
                                    cx.notify();
                                }
                                None => {
                                    scene.failed_art.insert(key);
                                }
                            }
                        }
                    });
                }
            })
            .detach();
        }
    }
}
