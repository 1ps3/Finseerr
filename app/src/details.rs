//! Details and profile navigation share the Library window, shell and scroll surface.
use super::*;
mod data;
mod layout;
#[cfg(test)]
mod tests;
mod ui;
use data::{Action, Tile, View};
pub(crate) use data::{Art, Target};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use layout::Grid;
use std::ops::Range;
const INITIAL_CREDITS: usize = 24;
type Offset = gpui::Point<gpui::Pixels>;

struct Scene {
    target: Target,
    view: Option<View>,
    tile_names_lower: Vec<String>,
    ordered: Vec<usize>,
    images: HashMap<Art, artwork::Artwork>,
    offset: Offset,
    focus: Option<FocusHandle>,
    cards: HashMap<(bool, usize), FocusHandle>,
    filters: [String; 4],
    width: f32,
    mounted: Range<usize>,
    scroll: gpui::ScrollHandle,
    query: String,
    applied: String,
    missed: bool,
    more_cast: bool,
    more_bio: bool,
}
impl Scene {
    fn rating_id(&self) -> Option<u64> {
        match &self.target {
            Target::Film(_, movie) if !movie.series => movie.tmdb(),
            Target::Title(id, false) => Some(*id),
            _ => None,
        }
    }
    fn release_images(&mut self, cx: &mut App) {
        for (_, image) in self.images.drain() {
            image.release(cx);
        }
    }
    fn new(target: Target) -> Self {
        Self {
            target,
            view: None,
            tile_names_lower: Vec::new(),
            ordered: Vec::new(),
            images: HashMap::new(),
            offset: Default::default(),
            focus: None,
            cards: HashMap::new(),
            filters: ["cast".into(), "all".into(), "any".into(), "new".into()],
            width: 960.,
            mounted: 0..INITIAL_CREDITS,
            scroll: gpui::ScrollHandle::new(),
            query: String::new(),
            applied: String::new(),
            missed: false,
            more_cast: false,
            more_bio: false,
        }
    }
    fn set_view(&mut self, view: Option<View>) {
        self.tile_names_lower = view
            .as_ref()
            .map(|v| v.tiles.iter().map(|t| t.name.to_lowercase()).collect())
            .unwrap_or_default();
        self.view = view;
        self.rebuild_ordered();
    }
    fn cast_limit(&self) -> usize {
        if self.more_cast {
            usize::MAX
        } else {
            Grid::new(self.width, true, false).columns
        }
    }
    fn reset_credits(&mut self) {
        self.scroll.set_offset(Default::default());
        self.mounted = 0..INITIAL_CREDITS;
    }
    fn apply_search(&mut self, text: &str) -> bool {
        self.query = text.to_owned();
        let query = text.trim().to_lowercase();
        self.missed = false;
        if self.applied == query {
            return false;
        }
        let next = self.compute_ordered(&query);
        if !query.is_empty() && next.is_empty() {
            self.missed = true;
            return false;
        }
        self.applied = query;
        self.ordered = next;
        self.reset_credits();
        true
    }
    fn batch(&self, count: usize) -> Range<usize> {
        if self
            .view
            .as_ref()
            .is_some_and(|v| matches!(v.action, Action::Profile))
        {
            Grid::new(self.width, false, true).aligned(self.mounted.clone(), count)
        } else {
            0..count
        }
    }
    fn compute_ordered(&self, applied: &str) -> Vec<usize> {
        let Some(view) = &self.view else {
            return vec![];
        };
        if !matches!(view.action, Action::Profile) {
            return (0..view.tiles.len()).collect();
        }
        let [roles, kind, availability, sort] = &self.filters;
        let mut visible: Vec<_> = view
            .tiles
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let has_role = match roles.as_str() {
                    "crew" => t.crew.is_some(),
                    "other" => t.acting.is_none() && t.crew.is_none(),
                    _ => t.acting.is_some(),
                };
                let name_lower = self.tile_names_lower[i].as_str();
                (has_role
                    && (applied.is_empty() || name_lower.contains(applied))
                    && (kind == "all" || (kind == "tv") == t.tv())
                    && (availability != "owned" || t.owned()))
                .then_some(i)
            })
            .collect();
        visible.sort_by(|a, b| {
            compare(
                &view.tiles[*a],
                &view.tiles[*b],
                &self.tile_names_lower[*a],
                &self.tile_names_lower[*b],
                sort,
            )
        });
        visible
    }
    fn rebuild_ordered(&mut self) {
        self.ordered = self.compute_ordered(&self.applied);
    }
    fn ordered(&self) -> &[usize] {
        &self.ordered
    }
}

fn compare(a: &Tile, b: &Tile, a_lower: &str, b_lower: &str, sort: &str) -> Ordering {
    let title = || a.name.cmp(&b.name);
    let newest = || {
        a.date
            .is_empty()
            .cmp(&b.date.is_empty())
            .then_with(|| b.date.cmp(&a.date))
    };
    match sort {
        "score" => b
            .score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(newest),
        "old" => a
            .date
            .is_empty()
            .cmp(&b.date.is_empty())
            .then_with(|| a.date.cmp(&b.date)),
        "title" => a_lower.cmp(b_lower),
        _ => newest(),
    }
    .then_with(title)
}

pub struct Details {
    pages: Vec<Scene>,
    forward_pages: Vec<Scene>,
    library_offset: Option<Offset>,
    artwork_generation: u64,
    back: FocusHandle,
    primary: FocusHandle,
    filters: [Entity<HikSelect>; 4],
    search: Entity<HikSearch>,
}
impl Details {
    pub(crate) fn rating_id(&self) -> Option<u64> {
        self.pages.last()?.rating_id()
    }
    pub fn new(shell: &HikAppShell<Session>, cx: &mut Context<Session>) -> Self {
        let mut select =
            |id: &'static str, label: &'static str, items: &[(&'static str, &'static str)]| {
                let options = items.iter().map(|(k, v)| SelectItem::new(*k, *v)).collect();
                cx.new(|cx| {
                    HikSelect::new(
                        id,
                        label,
                        SelectState::new(options, 0),
                        shell.overlays(),
                        cx,
                    )
                })
            };
        let filters = [
            select(
                "credit-roles",
                "Credit type",
                &[
                    ("cast", "Acting"),
                    ("crew", "Crew"),
                    ("other", "Unclassified"),
                ],
            ),
            select(
                "credit-type",
                "Media type",
                &[
                    ("all", "Movies & TV"),
                    ("film", "Movies"),
                    ("tv", "TV shows"),
                ],
            ),
            select(
                "credit-owned",
                "Availability",
                &[("any", "All titles"), ("owned", "In library")],
            ),
            select(
                "credit-sort",
                "Sort credits",
                &[
                    ("new", "Newest first"),
                    ("old", "Oldest first"),
                    ("score", "Highest rated"),
                    ("title", "Title A–Z"),
                ],
            ),
        ];
        for filter in &filters {
            cx.subscribe(filter, |v, _, _: &SelectChanged, cx| v.filter_credits(cx))
                .detach();
        }
        let search = cx.new(|cx| {
            HikSearch::new(
                "search-credits",
                "Search filmography",
                "",
                "Search filmography",
                cx,
            )
        });
        cx.subscribe(&search, |v, _, e: &TextInputChanged, cx| {
            v.search_credits(&e.0, cx)
        })
        .detach();
        cx.subscribe(&search, |v, _, e: &SearchSubmitted, cx| {
            v.search_credits(&e.0, cx)
        })
        .detach();
        Self {
            pages: vec![],
            forward_pages: vec![],
            library_offset: None,
            artwork_generation: 0,
            back: cx.focus_handle().tab_stop(true),
            primary: cx.focus_handle().tab_stop(true),
            filters,
            search,
        }
    }
    pub fn is_open(&self) -> bool {
        !self.pages.is_empty()
    }
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn has_loaded_view(&self) -> bool {
        self.pages.last().is_some_and(|s| s.view.is_some())
    }
    pub(crate) fn current_target(&self) -> Option<Target> {
        self.pages.last().map(|scene| scene.target.clone())
    }
    pub fn clear(&mut self, cx: &mut App) -> Option<Offset> {
        for mut page in self.pages.drain(..) {
            page.release_images(cx);
        }
        for mut page in self.forward_pages.drain(..) {
            page.release_images(cx);
        }
        self.library_offset.take()
    }
    pub fn forget_catalog_history(&mut self, cx: &mut App) {
        // Jellyfin film pages are independent. The visible page reloads on return.
        if let Some(current) = self.pages.pop() {
            self.pages.retain_mut(|p| {
                let keep = matches!(p.target, Target::Film(..));
                if !keep {
                    p.release_images(cx);
                }
                keep
            });
            self.pages.push(current);
        }
    }
    /// Remap or purge cached scenes after a Jellyfin server at `removed` disconnects.
    /// Returns `true` if the active scene belonged to the disconnected server.
    pub(crate) fn on_jellyfin_account_removed(&mut self, removed: usize, cx: &mut App) -> bool {
        self.artwork_generation += 1;
        let active_removed = self
            .pages
            .last()
            .is_some_and(|scene| matches!(scene.target, Target::Film(i, _) | Target::Person(i, _) if i == removed));
        for stack in [&mut self.pages, &mut self.forward_pages] {
            stack.retain_mut(|scene| {
                scene.release_images(cx);
                scene.set_view(None);
                scene.target.remap_server(removed)
            });
        }
        active_removed
    }
}

impl Session {
    pub(super) fn open_pick(
        &mut self,
        id: u64,
        tv: bool,
        local: Option<(usize, Arc<Movie>)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.details.clear(cx);
        let target = local.map_or(Target::Title(id, tv), |(i, m)| Target::Film(i, m));
        self.open_target(target, w, cx);
    }
    pub(super) fn open_star(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.details.clear(cx);
        self.open_target(Target::Star(id), w, cx);
    }
    pub fn open_movie(&mut self, i: usize, movie: Movie, w: &mut Window, cx: &mut Context<Self>) {
        self.details.clear(cx);
        self.details.library_offset = Some(self.library.scroll.offset());
        self.open_target(Target::Film(i, Arc::new(movie)), w, cx);
    }
    pub(super) fn remember_scene(&mut self, w: &Window, cx: &Context<Self>) {
        if let Some(scene) = self.details.pages.last_mut() {
            scene.offset = self.shell.canvas_scroll().offset();
            scene.focus = w.focused(cx);
        }
    }
    pub(crate) fn open_target(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        if let Target::Film(i, movie) = &target
            && movie.is_series()
        {
            self.open_series_for(*i, (**movie).clone(), w, cx);
            return;
        }
        self.remember_scene(w, cx);
        for mut page in self.details.forward_pages.drain(..) {
            page.release_images(cx);
        }
        // Keep a short trail so going Back doesn't re-fetch a whole filmography.
        if self.details.pages.len() >= 8 {
            self.details.pages.remove(0).release_images(cx);
        }
        self.details.pages.push(Scene::new(target));
        self.reload_detail(w, cx);
    }

    pub(crate) fn step_detail_cached(
        &mut self,
        target: &Target,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.details.pages.len() >= 2
            && self.details.pages[self.details.pages.len() - 2]
                .target
                .same_target(target)
        {
            if let Some(current) = self.details.pages.pop() {
                if self.details.forward_pages.len() >= 8 {
                    self.details.forward_pages.remove(0).release_images(cx);
                }
                self.details.forward_pages.push(current);
            }
            self.resume_detail(w, cx);
            return true;
        }
        if self
            .details
            .forward_pages
            .last()
            .is_some_and(|scene| scene.target.same_target(target))
        {
            if let Some(next) = self.details.forward_pages.pop() {
                self.details.pages.push(next);
            }
            self.resume_detail(w, cx);
            return true;
        }
        false
    }

    pub fn reload_detail(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(scene) = self.details.pages.last_mut() else {
            return;
        };
        let target = scene.target.clone();
        scene.set_view(None);
        scene.release_images(cx);
        scene.cards.clear();
        scene.reset_credits();
        let servers = self.library.servers();
        let current = self.catalog.current();
        let client = current.map(|s| s.client.clone());
        let source = current.map(|s| (s.id, self.catalog.sent_generation()));
        self.go(PageId::Details, cx);
        let target_focus = if self.shell.is_compact() {
            self.details.back.clone()
        } else {
            self.shell.focus_handle(cx)
        };
        w.focus(&target_focus, cx);
        self.run(
            w,
            cx,
            move || target.load(&servers, client.as_ref()),
            move |v, view, _, cx| {
                if let Some((connection, generation)) = source
                    && let Some(reported) = &view.reported
                {
                    v.catalog.reconcile_sent(connection, generation, reported);
                }
                let scene = v.details.pages.last_mut().unwrap();
                if matches!(view.action, Action::Profile)
                    && !view.tiles.is_empty()
                    && view.tiles.iter().all(|t| t.acting.is_none())
                {
                    scene.filters[0] = if view.tiles.iter().any(|t| t.crew.is_some()) {
                        "crew"
                    } else {
                        "other"
                    }
                    .into();
                }
                scene.applied.clear();
                scene.set_view(Some(view));
                let query = scene.query.clone();
                if !query.trim().is_empty() {
                    scene.apply_search(&query);
                }
                v.restore_filters(cx);
                v.load_art(cx);
            },
        );
    }

    fn restore_filters(&self, cx: &mut Context<Self>) {
        let Some(scene) = self.details.pages.last() else {
            return;
        };
        for (selector, value) in self.details.filters.iter().zip(&scene.filters) {
            selector.update(cx, |s, cx| s.set_by_value(value, cx));
        }
        self.details
            .search
            .update(cx, |s, cx| s.set_text(&scene.query, cx));
    }

    pub fn resume_detail(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(scene) = self.details.pages.last() else {
            return self.back_to_library(w, cx);
        };
        if scene.view.is_none() {
            self.reload_detail(w, cx);
            return;
        }
        // A passive status pill has nothing to focus.
        let focus = scene.focus.clone().filter(|handle| {
            handle != &self.details.primary
                || scene
                    .view
                    .as_ref()
                    .is_some_and(|v| self.has_primary_control(&v.action))
        });
        let offset = scene.offset;
        self.go(PageId::Details, cx);
        self.restore_filters(cx);
        self.shell.canvas_scroll().set_offset(offset);
        let fallback_focus = if self.shell.is_compact() {
            self.details.back.clone()
        } else {
            self.shell.focus_handle(cx)
        };
        w.focus(focus.as_ref().unwrap_or(&fallback_focus), cx);
        self.load_art(cx);
    }
    pub fn detail_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            PageId::Request if self.busy && !self.catalog.needs_seasons() => {}
            PageId::Request => {
                self.finish_request_review(w, cx);
            }
            PageId::Sources => self.close_sources(w, cx),
            PageId::Details if self.details.pages.len() > 1 => {
                if self.history.can_back(self.watch.is_active()) {
                    self.history_back(w, cx);
                    return;
                }
                if let Some(mut page) = self.details.pages.pop() {
                    page.release_images(cx);
                }
                self.history.set_navigating(true);
                self.resume_detail(w, cx);
                self.history.set_navigating(false);
            }
            _ => self.back_to_library(w, cx),
        }
    }

    pub fn detail_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell.overlays().top(cx).is_some() || event.is_held || self.quitting {
            return;
        }
        if self.page == PageId::Details
            && self.discovery.local_editing
            && event.keystroke.key == "escape"
        {
            self.close_filter_menu(w, cx);
            cx.stop_propagation();
            return;
        }
        // F6 gives keyboard ownership to HIK's floating Compact actions.
        if self.shell.is_compact()
            && !self.details.back.is_focused(w)
            && !self.shell.focus_handle(cx).is_focused(w)
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.detail_back(w, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn search_credits(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.page == PageId::Details
            && let Some(scene) = self.details.pages.last_mut()
            && scene
                .view
                .as_ref()
                .is_some_and(|v| matches!(v.action, Action::Profile))
        {
            if scene.apply_search(query) {
                self.load_art(cx);
            }
            cx.notify();
        }
    }

    pub fn filter_credits(&mut self, cx: &mut Context<Self>) {
        if self.page != PageId::Details {
            return;
        }
        if let Some(scene) = self.details.pages.last_mut() {
            scene.filters = std::array::from_fn(|i| {
                self.details.filters[i]
                    .read(cx)
                    .selected()
                    .unwrap()
                    .value
                    .to_string()
            });
            scene.reset_credits();
            scene.applied.clear();
            let query = scene.query.clone();
            if query.trim().is_empty() {
                scene.query = query;
                scene.missed = false;
                scene.rebuild_ordered();
            } else if !scene.apply_search(&query) {
                scene.rebuild_ordered();
            }
            self.load_art(cx);
            cx.notify();
        }
    }

    pub(super) fn load_art(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.details.pages.last_mut() else {
            return;
        };
        let Some(view) = &scene.view else { return };
        let mut jobs = Vec::new();
        let mut used = HashSet::new();
        let mut add = |art: &Option<Art>| {
            if let Some(art) = art
                && used.insert(art.clone())
                && !scene.images.contains_key(art)
            {
                jobs.push(art.clone());
            }
        };
        add(&view.background);
        add(&view.photo);
        // Keep the originating card focusable on Back even after HIK unmounts it.
        // Only retain handles for the current cast and mounted credit rows.
        let mut cards = HashMap::new();
        for (i, cast) in view.cast.iter().take(scene.cast_limit()).enumerate() {
            cards.insert(
                (true, i),
                scene
                    .cards
                    .remove(&(true, i))
                    .unwrap_or_else(|| cx.focus_handle().tab_stop(true)),
            );
            add(&cast.image);
        }
        let batch = scene.batch(scene.ordered.len());
        for &i in &scene.ordered[batch] {
            cards.insert(
                (false, i),
                scene
                    .cards
                    .remove(&(false, i))
                    .unwrap_or_else(|| cx.focus_handle().tab_stop(true)),
            );
            add(&view.tiles[i].image);
        }
        scene.cards = cards;
        scene.images.retain(|key, image| {
            let keep = used.contains(key);
            if !keep {
                image.release(cx);
            }
            keep
        });
        self.details.artwork_generation += 1;
        let generation = self.details.artwork_generation;
        let epoch = self.epoch;
        // Bounded concurrency. Page changes retire old work before the next request.
        for lane in 0..jobs.len().min(3) {
            let queue: Vec<_> = jobs.iter().skip(lane).step_by(3).cloned().collect();
            let servers = Arc::new(self.library.servers());
            let catalog = self.catalog.current().map(|s| s.client.clone());
            let executor = cx.background_executor().clone();
            let renderer = cx.svg_renderer();
            cx.spawn(async move |this, cx| {
                for art in queue {
                    if !this
                        .read_with(cx, |v, _| {
                            v.epoch == epoch && v.details.artwork_generation == generation
                        })
                        .unwrap_or(false)
                    {
                        return;
                    }
                    let servers = servers.clone();
                    let client = catalog.clone();
                    let key = art.clone();
                    let renderer = renderer.clone();
                    let Some(image) = executor
                        .spawn(async move { key.fetch(&servers, client.as_ref(), renderer) })
                        .await
                    else {
                        continue;
                    };
                    let _ = this.update(cx, |v, cx| {
                        if v.epoch == epoch
                            && v.details.artwork_generation == generation
                            && let Some(scene) = v.details.pages.last_mut()
                        {
                            scene.images.insert(art, image);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
    }
}
