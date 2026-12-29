//! Native Discovery. Remote catalogue and Jellyfin library scope are independent.
use super::*;
use crate::{details::Art, seerr::discovery::Item};
use data::{Entry, Key, ROWS, Shelf};
use filters::Controls;
pub(crate) use filters::Filters;
use std::collections::{HashMap, HashSet, VecDeque};
mod bracket;
mod data;
mod deck;
mod dropdown;
mod filters;
mod genre;
mod results;
mod search;
mod showdown;
#[cfg(test)]
mod tests;
mod time_machine;
mod ui;

type Position = (usize, usize);
type Offset = gpui::Point<gpui::Pixels>;
pub struct Discovery {
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) scroll: gpui::ScrollHandle,
    menu: dropdown::FilterMenu,
    deck: deck::Deck,
    showdown: Option<showdown::Showdown>,
    machine: time_machine::TimeMachine,
    pub(super) search: Entity<HikSearch>,
    query: String,
    search_job: Option<gpui::Task<()>>,
    search_note: Option<&'static str>,
    pub nav: Entity<HikSegmentedControl>,
    jelly: Entity<HikSelect>,
    seerr: Entity<HikSelect>,
    controls: Controls,
    local_controls: Controls,
    pub(super) local_filters: Filters,
    pub(super) local_editing: bool,
    applied: Filters,
    editing: bool,
    rows: Vec<Shelf>,
    loading: HashSet<usize>,
    show_grid: bool,
    scope: Vec<String>,
    indexes: HashMap<String, Arc<jellyfin::DiscoveryIndex>>,
    page: u32,
    results: results::Windowed,
    focused: Option<Position>,
    focus: HashMap<Position, (FocusHandle, gpui::Subscription)>,
    pub offset: Offset,
    pub spun: Option<Key>,
    hovering: bool,
    paused: bool,
    images: HashMap<Art, artwork::Artwork>,
    requested: HashSet<Art>,
    pending: VecDeque<Art>,
    workers: usize,
    art_generation: u64,
}
impl Discovery {
    pub fn new(
        shell: &HikAppShell<Session>,
        window: &mut Window,
        cx: &mut Context<Session>,
    ) -> Self {
        let nav = cx.new(|cx| {
            HikSegmentedControl::new(
                "destinations",
                "Browse",
                [
                    ("library", "Library"),
                    ("discovery", "Discovery"),
                    ("requests", "Requests"),
                    ("tickets", "Ticket Book"),
                    ("player", "Player"),
                ]
                .into_iter()
                .map(|(id, label)| SegmentedItem {
                    id: id.into(),
                    label: label.into(),
                    elem_id: format!("nav-{id}").into(),
                    width: None,
                })
                .collect(),
                "library",
                cx,
            )
            .toolbar(true)
        });
        cx.subscribe_in(&nav, window, |v, _, e: &SegmentedChanged, w, cx| {
            if v.page == PageId::Player && e.id.as_ref() != "player" {
                v.pause_for_browsing(w, cx);
            }
            match (v.page, e.id.as_ref()) {
                (
                    PageId::Library
                    | PageId::Discovery
                    | PageId::Requests
                    | PageId::Details
                    | PageId::Series
                    | PageId::Tickets,
                    "player",
                ) => {
                    if v.page == PageId::Discovery {
                        v.discovery.offset = v.discovery.scroll.offset();
                    }
                    v.details.clear(cx);
                    v.enter_player_tab(w, cx);
                }
                (
                    PageId::Library
                    | PageId::Requests
                    | PageId::Details
                    | PageId::Series
                    | PageId::Tickets
                    | PageId::Player,
                    "discovery",
                ) => {
                    v.details.clear(cx);
                    v.return_discovery(w, cx);
                }
                (
                    PageId::Discovery
                    | PageId::Requests
                    | PageId::Details
                    | PageId::Series
                    | PageId::Tickets
                    | PageId::Player,
                    "library",
                ) => {
                    if v.page == PageId::Discovery {
                        v.discovery.offset = v.discovery.scroll.offset();
                    }
                    v.details.clear(cx);
                    v.go(PageId::Library, cx);
                    v.library_return(w, cx);
                }
                (
                    PageId::Discovery
                    | PageId::Library
                    | PageId::Requests
                    | PageId::Details
                    | PageId::Series
                    | PageId::Player,
                    "tickets",
                ) => {
                    if v.page == PageId::Discovery {
                        v.discovery.offset = v.discovery.scroll.offset();
                    }
                    v.details.clear(cx);
                    v.go(PageId::Tickets, cx);
                    w.focus(&v.shell.focus_handle(cx), cx);
                }
                (
                    PageId::Discovery
                    | PageId::Library
                    | PageId::Tickets
                    | PageId::Details
                    | PageId::Series
                    | PageId::Player,
                    "requests",
                ) => {
                    v.open_requests(w, cx);
                }
                _ => {}
            }
        })
        .detach();
        let mut picker = |id: &'static str, label: &'static str| {
            cx.new(|cx| {
                HikSelect::new(id, label, SelectState::new(vec![], 0), shell.overlays(), cx)
            })
        };
        let jelly = picker("discovery-jellyfin", "Jellyfin libraries");
        let seerr = picker("discovery-seerr", "Discovery catalogue");
        cx.subscribe_in(&jelly, window, |v, _, _: &SelectChanged, w, cx| {
            if v.page == PageId::Discovery {
                v.fetch_discovery(1, false, w, cx);
            }
        })
        .detach();
        cx.subscribe_in(&seerr, window, |v, _, e: &SelectChanged, w, cx| {
            if v.page == PageId::Discovery
                && let Some(idx) = v
                    .catalog
                    .connections
                    .iter()
                    .position(|c| catalog::Catalog::connection_value(c) == e.0.value.as_ref())
                && idx != v.catalog.active
            {
                v.catalog.active = idx;
                v.details.forget_catalog_history(cx);
                v.requests.invalidate(cx);
                v.refresh_alerts(cx);
                v.sync_seerr_accounts(w, cx);
                v.fetch_discovery(1, false, w, cx);
            }
        })
        .detach();
        let search = Self::search_input(window, cx);
        let controls = Controls::new(shell, cx);
        let local_controls = Controls::new(shell, cx);
        for (idx, (_, selector)) in controls.selectors.iter().enumerate() {
            cx.subscribe_in(
                selector,
                window,
                move |v, _, event: &SelectChanged, w, cx| {
                    if idx == 0 && event.0.value != "tv" {
                        v.discovery.controls.network = None;
                    }
                    v.schedule_filter_auto_apply(w, cx);
                    cx.notify();
                },
            )
            .detach();
        }
        for (_, selector) in &local_controls.selectors {
            cx.subscribe_in(selector, window, |v, _, _: &SelectChanged, w, cx| {
                v.schedule_filter_auto_apply(w, cx);
                cx.notify();
            })
            .detach();
        }
        for (_, field) in controls.bounds.iter().chain(&local_controls.bounds) {
            cx.subscribe_in(field, window, |v, _, _: &TextInputChanged, w, cx| {
                v.schedule_filter_auto_apply(w, cx);
            })
            .detach();
        }
        for rating in [controls.rating.input(), local_controls.rating.input()] {
            cx.subscribe_in(rating, window, |v, _, _: &TextInputChanged, w, cx| {
                v.schedule_filter_auto_apply(w, cx);
            })
            .detach();
        }
        Self {
            scroll: gpui::ScrollHandle::new(),
            height: 630.,
            menu: dropdown::FilterMenu::new(cx),
            deck: deck::Deck::default(),
            showdown: None,
            machine: time_machine::TimeMachine::new(window, cx),
            search,
            query: String::new(),
            search_job: None,
            search_note: None,
            width: 580.,
            nav,
            jelly,
            seerr,
            controls,
            applied: Filters::default(),
            editing: false,
            local_controls,
            local_filters: Filters::default(),
            local_editing: false,
            rows: vec![],
            loading: HashSet::new(),
            show_grid: false,
            scope: vec![],
            indexes: HashMap::new(),
            page: 1,
            results: Default::default(),
            focused: None,
            focus: HashMap::new(),
            offset: Default::default(),
            spun: None,
            hovering: false,
            paused: false,
            images: HashMap::new(),
            requested: HashSet::new(),
            pending: VecDeque::new(),
            workers: 0,
            art_generation: 0,
        }
    }
    pub(super) fn dismiss_filters(&mut self) {
        self.results.fetching = false;
        self.local_editing = false;
        self.editing = false;
        self.search_job = None;
        if self.search_note == Some("Searching…") {
            self.search_note = None;
        }
    }
    pub(super) fn invalidate_connections(&mut self, cx: &mut App) {
        self.indexes.clear();
        self.invalidate(cx);
    }
    pub(crate) fn machine_active(&self) -> bool {
        self.machine.active()
    }
    pub(crate) fn showdown_active(&self) -> bool {
        self.showdown.is_some()
    }
    pub(super) fn single_feed(&self) -> bool {
        self.applied.active() || !self.query.is_empty()
    }
    pub(super) fn grid(&self) -> bool {
        self.show_grid || self.applied.kind == "person"
    }
    pub(super) fn active_grid_row(&self) -> usize {
        if self.rows.is_empty() || self.single_feed() {
            0
        } else {
            self.deck.current.min(self.rows.len() - 1)
        }
    }
    pub fn invalidate(&mut self, cx: &mut App) {
        self.showdown = None;
        self.results = Default::default();
        self.deck = deck::Deck::default();
        self.scroll.set_offset(Default::default());
        self.search_note = None;
        self.rows.clear();
        self.loading.clear();
        for (_, image) in self.images.drain() {
            image.release(cx);
        }
        self.focus.clear();
        self.focused = None;
        self.spun = None;
        self.hovering = false;
        self.offset = Default::default();
        self.reset_jobs();
    }
    fn reset_jobs(&mut self) {
        self.pending.clear();
        self.requested.clear();
        self.workers = 0;
        self.art_generation = self.art_generation.wrapping_add(1);
    }
    fn entry(&self, (row, i): Position) -> Option<&Entry> {
        self.rows.get(row)?.entries.get(i)
    }
    pub(crate) fn rating_id(&self) -> Option<u64> {
        let c = &self.entry(self.focused?)?.item.credit;
        (!c.tv).then_some(c.tmdb)
    }
    pub(super) fn spotlight_titles(
        &self,
    ) -> impl Iterator<Item = (Position, &crate::seerr::Credit)> {
        self.rows.iter().enumerate().flat_map(|(row, shelf)| {
            shelf
                .entries
                .iter()
                .enumerate()
                .map(move |(i, entry)| ((row, i), &entry.item.credit))
        })
    }
    fn artwork(&self, art: Option<Art>) -> Option<&artwork::Artwork> {
        self.images.get(&art?)
    }
    fn sidebar_artwork(&self, entry: &Entry) -> Option<&artwork::Artwork> {
        if let Some(banner) = entry.banner() {
            return self.images.get(&banner);
        }
        self.artwork(entry.poster())
    }
    fn image(&self, art: Option<Art>) -> Option<Arc<gpui::RenderImage>> {
        self.artwork(art).map(|a| a.image.clone())
    }
}
impl Session {
    pub fn browsing_discovery(&self, cx: &App) -> bool {
        self.discovery.nav.read(cx).selected() == "discovery"
    }

    pub(crate) fn sync_discovery_selectors(&self, w: &mut Window, cx: &mut Context<Self>) {
        let servers = self.library.servers();
        let mut items = vec![SelectItem::new("all", "All Jellyfin servers")];
        items.extend(
            servers
                .iter()
                .map(|s| SelectItem::new(format!("server:{}", s.id), s.name.clone())),
        );
        self.discovery.jelly.update(cx, |s, cx| {
            s.replace_items(items, w, cx)
                .expect("unique Jellyfin servers");
            if s.selected().is_none() {
                s.set_by_value("all", cx);
            }
        });
        let active = self
            .catalog
            .connections
            .get(self.catalog.active)
            .map(catalog::Catalog::connection_value);
        let catalogs = self
            .catalog
            .connections
            .iter()
            .map(|c| SelectItem::new(catalog::Catalog::connection_value(c), c.label.clone()))
            .collect();
        self.discovery.seerr.update(cx, |s, cx| {
            s.replace_items(catalogs, w, cx)
                .expect("unique Seerr accounts");
            if let Some(active) = active.as_deref() {
                s.set_by_value(active, cx);
            }
        });
    }

    pub fn return_discovery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.go(PageId::Discovery, cx);
        let scope = self
            .library
            .servers()
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>();
        self.sync_discovery_selectors(w, cx);
        if scope != self.discovery.scope {
            self.discovery.invalidate_connections(cx);
            self.discovery.scope = scope;
        }
        self.discovery.spun = None;
        if self.discovery.rows.is_empty() {
            self.fetch_discovery(1, false, w, cx);
        } else {
            self.discovery.scroll.set_offset(self.discovery.offset);
            self.discovery.hovering = false;
            self.discovery.reset_jobs();
            if !self.discovery.loading.is_empty() {
                let missing: Vec<usize> = self.discovery.loading.iter().copied().collect();
                self.fetch_discovery_rows(missing, self.discovery.page, false, w, cx);
            }
            self.discovery_art(cx);
            self.rotate_feature(w, cx);
        }
        if let Some((focus, _)) = self
            .discovery
            .focused
            .and_then(|p| self.discovery.focus.get(&p))
        {
            w.focus(focus, cx);
        } else {
            w.focus(&self.shell.focus_handle(cx), cx);
        }
    }

    pub(super) fn apply_filters_in_place(
        &mut self,
        report_errors: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discovery.menu.cancel_auto_apply();
        if self.page == PageId::Library {
            let filters = match self.discovery.local_controls.read(cx) {
                Ok(f) => f,
                Err(e) => {
                    if report_errors {
                        self.fail(e, cx);
                    }
                    return;
                }
            };
            if self.discovery.local_filters == filters {
                return;
            }
            self.error = None;
            self.discovery.local_filters = filters;
            self.load_filtered(w, cx);
            return;
        }
        if self.page != PageId::Discovery {
            return;
        }
        let mut filters = match self.discovery.controls.read(cx) {
            Ok(f) => f,
            Err(e) => {
                if report_errors {
                    self.fail(e, cx);
                }
                return;
            }
        };
        self.discovery.machine.constrain(&mut filters);
        if self.discovery.applied == filters {
            return;
        }
        self.error = None;
        self.discovery.applied = filters;
        self.fetch_discovery(1, false, w, cx);
    }

    pub(crate) fn on_search_applied(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.filters_open() && self.discovery.menu.has_pending_auto_apply() {
            self.schedule_filter_auto_apply(w, cx);
        } else {
            self.discovery.menu.cancel_auto_apply();
        }
    }

    pub(crate) fn schedule_filter_auto_apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.filters_open() {
            return;
        }
        let seq = self.discovery.menu.bump_auto_apply();
        let delay = cx.background_executor().timer(Duration::from_secs(2));
        cx.spawn_in(w, async move |this, cx| {
            delay.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.discovery.menu.auto_apply_seq() == seq {
                        if v.shell.overlays().top(cx).is_some() {
                            v.schedule_filter_auto_apply(w, cx);
                        } else {
                            v.apply_filters_in_place(false, w, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn apply_filters(&mut self, spin: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == PageId::Library {
            let filters = match self.discovery.local_controls.read(cx) {
                Ok(f) => f,
                Err(e) => return self.fail(e, cx),
            };
            self.discovery.local_editing = false;
            self.discovery.local_filters = filters;
            self.load_filtered(w, cx);
            return;
        }
        let mut filters = match self.discovery.controls.read(cx) {
            Ok(f) => f,
            Err(e) => return self.fail(e, cx),
        };
        self.discovery.machine.constrain(&mut filters);
        if spin && filters.kind == "tv" {
            return self.fail(
                "Surprise Me picks movies. Choose Movies or Movies & TV.",
                cx,
            );
        }
        self.discovery.editing = false;
        if spin
            && self.discovery.applied == filters
            && self.discovery.loading.is_empty()
            && !self.discovery.rows.is_empty()
        {
            self.spin(w, cx);
            return;
        }
        self.discovery.applied = filters;
        self.fetch_discovery(1, spin, w, cx);
    }

    pub(crate) fn reload_discovery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.discovery.indexes.clear();
        self.fetch_discovery(1, false, w, cx);
    }

    fn fetch_discovery(&mut self, page: u32, spin: bool, w: &mut Window, cx: &mut Context<Self>) {
        let preserve_filters = self.page == PageId::Discovery && self.discovery.editing;
        self.go(PageId::Discovery, cx);
        if preserve_filters {
            self.discovery.editing = true;
        }
        self.discovery.invalidate(cx);
        if preserve_filters {
            self.discovery_art(cx);
        }
        if self.catalog.current().is_none() {
            return;
        }
        self.discovery.page = page;
        let epoch = self.epoch;
        let accounts = self.discovery_accounts(cx);
        self.discovery.query = self.discovery.search.read(cx).text().trim().to_owned();
        let n = if self.discovery.single_feed() {
            1
        } else {
            ROWS.len()
        };
        self.discovery.rows = ROWS.iter().take(n).map(|name| Shelf::empty(name)).collect();
        self.discovery.loading = (0..n).collect();
        self.rotate_feature(w, cx);
        self.warm_discovery_indexes(accounts, epoch, w, cx);
        self.fetch_discovery_rows((0..n).collect(), page, spin, w, cx);
    }

    fn warm_discovery_indexes(
        &self,
        accounts: data::Accounts,
        epoch: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if accounts.is_empty() {
            return;
        }
        let executor = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let warmed = executor
                .spawn(async move {
                    std::thread::scope(|scope| {
                        for (_, server, index) in &accounts {
                            scope.spawn(move || {
                                let _ = server.warm_discovery_index(index);
                            });
                        }
                    });
                    accounts
                })
                .await;
            let _ = cx.update(|_, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.epoch != epoch {
                        return;
                    }
                    let mut changed = false;
                    for row in &mut v.discovery.rows {
                        changed |= data::apply_cached_ownership(row, &warmed);
                    }
                    if changed {
                        v.discovery_art(cx);
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn fetch_discovery_rows(
        &mut self,
        mut indices: Vec<usize>,
        page: u32,
        spin: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() {
            return;
        }
        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            return;
        };
        let epoch = self.epoch;
        let accounts = self.discovery_accounts(cx);
        let filters = self.discovery.applied.clone();
        let query = self.discovery.query.clone();
        let lanes = indices.len().min(4);
        for lane in 0..lanes {
            let lane_indices: Vec<usize> =
                indices.iter().copied().skip(lane).step_by(lanes).collect();
            let query = query.clone();
            let accounts = accounts.clone();
            let client = client.clone();
            let filters = filters.clone();
            let executor = cx.background_executor().clone();
            cx.spawn_in(w, async move |this, cx| {
                for index in lane_indices {
                    let query = query.clone();
                    let accounts = accounts.clone();
                    let client = client.clone();
                    let filters = filters.clone();
                    let result = executor
                        .spawn(async move {
                            if query.is_empty() && !filters.active() {
                                data::fetch(index, page, &filters, &client, &accounts)
                                    .map(|r| (r, page))
                            } else {
                                data::batch(&query, page, &filters, &client, &accounts)
                            }
                        })
                        .await;
                    let keep = cx
                        .update(|w, cx| {
                            this.update(cx, |v, cx| {
                                if v.epoch != epoch {
                                    return false;
                                }
                                v.discovery.loading.remove(&index);
                                if index < v.discovery.rows.len() {
                                    match result {
                                        Ok((row, last)) => {
                                            v.discovery.rows[index] = row;
                                            v.discovery.page = last;
                                        }
                                        Err(e) => v.discovery.rows[index].note = Some(e),
                                    }
                                    v.mount_discovery_row(index, w, cx);
                                }
                                if spin && v.discovery.loading.is_empty() {
                                    v.spin(w, cx);
                                }
                                cx.notify();
                                v.epoch == epoch
                            })
                            .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn mount_discovery_row(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        let range = if d.grid() {
            d.result_range()
        } else {
            0..d.rows[index].entries.len()
        };
        if d.grid() {
            d.focus.retain(|pos, (handle, _)| {
                range.contains(&pos.1) || d.focused == Some(*pos) || handle.is_focused(w)
            });
        }
        for i in range {
            let pos = (index, i);
            if d.focus.contains_key(&pos) {
                continue;
            }
            let focus = cx.focus_handle().tab_stop(true);
            let sub = cx.on_focus(&focus, w, move |v, _, cx| v.preview_discovery(pos, cx));
            d.focus.insert(pos, (focus, sub));
        }
        if d.focused.is_none() && d.deck.current == index && !d.rows[index].entries.is_empty() {
            d.focused = Some((index, 0));
        }
        self.discovery_art(cx);
    }

    fn preview_discovery(&mut self, pos: Position, cx: &mut Context<Self>) {
        if self.discovery.showdown.is_some() {
            self.preview_contender(pos, cx);
            return;
        }
        if self.page == PageId::Discovery
            && self.discovery.entry(pos).is_some()
            && self.discovery.deck.current == pos.0
        {
            self.discovery.focused = Some(pos);
            self.discovery.deck.selection[pos.0] = pos.1;
            self.discovery_art(cx);
            cx.notify();
        }
    }
    pub(crate) fn discovery_art(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        let mut artwork = Vec::new();
        if d.editing && !d.machine.active() {
            let tint = gpui::Rgba::from(HikUiState::snapshot(cx).theme.ctrl_text);
            artwork.extend(
                filters::NETWORKS
                    .iter()
                    .map(|&(_, _, path)| Art::Network(path, tint.into())),
            );
        }
        if let Some(game) = &d.showdown {
            artwork.extend(
                game.visible()
                    .into_iter()
                    .filter_map(|pos| d.entry(pos)?.poster()),
            );
        }
        let grid = d.grid();
        let (columns, _) = d.card_layout();
        let index = d.deck.current;
        if !grid {
            artwork.extend(
                d.hero_position(index)
                    .and_then(|pos| d.entry(pos))
                    .and_then(Entry::banner),
            );
        }
        let now = std::time::Instant::now();
        for (i, row) in d.rows.iter().enumerate() {
            if !grid && i != index {
                continue;
            }
            let (start, limit) = if grid {
                let range = d.result_range();
                (range.start, range.len())
            } else {
                let base = row.start.min(row.entries.len().saturating_sub(columns));
                let (lo, hi) = if let Some((r_lo, r_hi)) = d.deck.roll_span(i, now) {
                    (r_lo.min(base), r_hi.max(base))
                } else {
                    (base, base)
                };
                let lo = lo.saturating_sub(1);
                let end = (hi + columns + 2).min(row.entries.len());
                (lo, end.saturating_sub(lo))
            };
            artwork.extend(
                row.entries
                    .iter()
                    .skip(start)
                    .take(limit)
                    .filter_map(Entry::poster),
            );
        }
        if !grid {
            // Prepare nearby shelves' banners and first visible posters so vertical
            // transitions rise smoothly with decoded artwork already warm.
            for neighbor in [index.checked_add(1), index.checked_sub(1)]
                .into_iter()
                .flatten()
                .filter(|i| *i < d.rows.len())
            {
                artwork.extend(
                    d.hero_position(neighbor)
                        .and_then(|pos| d.entry(pos))
                        .and_then(Entry::banner),
                );
                if let Some(row) = d.rows.get(neighbor) {
                    let base = row.start.min(row.entries.len().saturating_sub(columns));
                    let lo = base.saturating_sub(1);
                    let end = (base + columns + 1).min(row.entries.len());
                    artwork.extend(row.entries[lo..end].iter().filter_map(Entry::poster));
                }
            }
        }
        artwork.extend(
            d.focused
                .and_then(|pos| d.entry(pos))
                .and_then(Entry::poster),
        );
        if d.images.len() > artwork.len() + columns * 2 + 8 {
            let keep: HashSet<_> = artwork.iter().collect();
            d.images.retain(|key, image| {
                if keep.contains(key) {
                    return true;
                }
                image.release(cx);
                d.requested.remove(key);
                false
            });
        }
        for old in d.pending.drain(..) {
            d.requested.remove(&old);
        }
        for art in artwork {
            if !d.images.contains_key(&art) && d.requested.insert(art.clone()) {
                d.pending.push_back(art);
            }
        }
        let epoch = self.epoch;
        let art_gen = self.discovery.art_generation;
        let servers = Arc::new(self.library.servers());
        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            return;
        };
        while self.discovery.workers < 6 && !self.discovery.pending.is_empty() {
            self.discovery.workers += 1;
            let servers = servers.clone();
            let client = client.clone();
            let executor = cx.background_executor().clone();
            let renderer = cx.svg_renderer();
            cx.spawn(async move |this, cx| {
                loop {
                    let Some(art) = this
                        .update(cx, |v, _| {
                            if v.epoch != epoch || v.discovery.art_generation != art_gen {
                                return None;
                            }
                            let art = v.discovery.pending.pop_front();
                            if art.is_none() {
                                v.discovery.workers = v.discovery.workers.saturating_sub(1);
                            }
                            art
                        })
                        .ok()
                        .flatten()
                    else {
                        return;
                    };
                    let servers = servers.clone();
                    let client = client.clone();
                    let key = art.clone();
                    let renderer = renderer.clone();
                    if let Some(image) = executor
                        .spawn(async move { key.fetch(&servers, Some(&client), renderer) })
                        .await
                    {
                        let _ = this.update(cx, |v, cx| {
                            if v.epoch == epoch && v.discovery.art_generation == art_gen {
                                v.discovery.images.insert(art, image);
                                cx.notify();
                            }
                        });
                    }
                }
            })
            .detach();
        }
    }
    pub(super) fn toggle_discovery_grid(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.discovery.show_grid = !self.discovery.show_grid;
        self.discovery.results = Default::default();
        self.discovery.scroll.set_offset(Default::default());
        let row = self.discovery.active_grid_row();
        if row < self.discovery.rows.len() {
            self.mount_discovery_row(row, w, cx);
        }
        self.discovery_art(cx);
        self.rotate_feature(w, cx);
        cx.notify();
    }

    fn rotate_feature(&self, w: &mut Window, cx: &mut Context<Self>) {
        if self.discovery.grid() || HikUiState::snapshot(cx).reduced_motion {
            return;
        }
        let epoch = self.epoch;
        let executor = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            loop {
                executor.timer(Duration::from_secs(15)).await;
                if !cx
                    .update(|w, cx| {
                        this.update(cx, |v, cx| {
                            if v.epoch != epoch || v.page != PageId::Discovery {
                                return false;
                            }
                            let d = &v.discovery;
                            if !d.hovering
                                && d.showdown.is_none()
                                && !v.reel.active()
                                && !d.paused
                                && !v.preferences.snapshot().disable_rotation
                                && !d.editing
                                && w.is_window_active()
                                && w.is_visible()
                                && !HikUiState::snapshot(cx).reduced_motion
                                && v.shell.overlays().top(cx).is_none()
                                && d.deck.hovered.is_none()
                                && !d.search.focus_handle(cx).is_focused(w)
                            {
                                v.advance(1, cx);
                            }
                            true
                        })
                        .unwrap_or(false)
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
    fn advance(&mut self, delta: isize, cx: &mut Context<Self>) {
        let index = self.discovery.deck.current;
        let Some(row) = self.discovery.rows.get(index) else {
            return;
        };
        let n = row.entries.len();
        if n > 1 {
            let next = (self.discovery.deck.selection[index] as isize + delta)
                .rem_euclid(n as isize) as usize;
            let (columns, _) = self.discovery.card_layout();
            let current_start = row.start.min(n.saturating_sub(columns));
            if next < current_start || next >= current_start + columns {
                let target = (next / columns * columns).min(n.saturating_sub(columns));
                let reduced = HikUiState::snapshot(cx).reduced_motion
                    || self.preferences.snapshot().instant_shelves;
                self.discovery.deck.start_roll(
                    index,
                    current_start,
                    target,
                    std::time::Instant::now(),
                    reduced,
                );
                self.discovery.rows[index].start = target;
            }
            self.preview_discovery((index, next), cx);
        }
    }
    pub(super) fn open_discovery_entry(
        &mut self,
        pos: Position,
        spin: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.discovery.entry(pos) else {
            return;
        };
        let (id, tv) = entry.key();
        let is_person = entry.item.person;
        let local = entry.owned.clone();
        if self.page == PageId::Discovery {
            self.discovery.offset = self.discovery.scroll.offset();
        }
        self.discovery.spun = spin.then_some((id, tv));
        self.discovery.focused = Some(pos);
        if is_person {
            self.open_star(id, w, cx);
        } else {
            self.open_pick(id, tv, local, w, cx);
        }
    }
    pub fn can_spin_again(&self) -> bool {
        !data::candidates(
            &self.discovery.rows,
            &self.discovery.applied,
            self.discovery.spun,
        )
        .is_empty()
    }
    pub fn spin(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let options = data::candidates(
            &self.discovery.rows,
            &self.discovery.applied,
            self.discovery.spun,
        );
        if options.is_empty() {
            return self.fail(
                "No matching movies here. Try more results or adjust your filters.",
                cx,
            );
        }
        let i = (uuid::Uuid::new_v4().as_u128() % options.len() as u128) as usize;
        self.open_discovery_entry(options[i], true, w, cx);
    }
    fn discovery_play(&mut self, pos: Position, w: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.discovery.entry(pos) else {
            return;
        };
        let Some((i, m)) = entry.owned.clone().filter(|(_, m)| !m.series) else {
            return self.open_discovery_entry(pos, false, w, cx);
        };
        let image = self.discovery.artwork(entry.poster()).cloned();
        if self.page == PageId::Discovery {
            self.discovery.offset = self.discovery.scroll.offset();
        }
        let server = self.library.servers()[i].clone();
        self.run(
            w,
            cx,
            move || server.movie_details(&m),
            move |v, info, w, cx| v.play_detail(i, info.movie, image, w, cx),
        );
    }
}

#[cfg(all(test, debug_assertions))]
mod selector_tests {
    use crate::jellyfin::Server;
    use gpui::TestAppContext;
    use serde_json::json;

    fn mock_server(srv_id: &'static str, user_id: &'static str, name: &'static str) -> Server {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let responses = vec![
            json!({"User":{"Id":user_id,"Name":name}, "ServerId":srv_id, "AccessToken":"tok"})
                .to_string(),
            json!({"Id":srv_id,"ServerName":name}).to_string(),
        ];
        let worker = std::thread::spawn(move || {
            for body in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
            }
        });
        let srv = Server::login(&addr, name, "pw").unwrap();
        worker.join().unwrap();
        srv
    }

    #[gpui::test]
    fn discovery_jellyfin_selector_preserves_account_identity_across_removals(
        cx: &mut TestAppContext,
    ) {
        let srv_a = mock_server("srv-a", "u-a", "Alpha");
        let srv_b = mock_server("srv-b", "u-b", "Beta");
        let srv_c = mock_server("srv-c", "u-c", "Gamma");
        let id_a = srv_a.id.clone();
        let id_b = srv_b.id.clone();

        let (view, vcx) = crate::tests::setup(cx);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                v.library.push_account_for_test(srv_a);
                v.library.push_account_for_test(srv_b);
                v.library.push_account_for_test(srv_c);
                v.sync_discovery_selectors(w, cx);
                v.discovery
                    .jelly
                    .update(cx, |s, cx| s.set_by_value(&format!("server:{id_b}"), cx));

                // Removing Alpha shifts Beta from index 1 -> 0; selector MUST still stay on Beta.
                assert!(v.library.remove_account(&id_a, w, cx).is_some());
                v.sync_discovery_selectors(w, cx);
                assert_eq!(
                    v.discovery
                        .jelly
                        .read(cx)
                        .selected()
                        .map(|item| item.value.to_string())
                        .as_deref(),
                    Some(format!("server:{id_b}").as_str())
                );
                let scoped = v.discovery_accounts(cx);
                assert_eq!(scoped.len(), 1);
                assert_eq!(scoped[0].0, 0);
                assert_eq!(scoped[0].1.id, id_b);

                // Removing Beta itself falls back cleanly to "all".
                assert!(v.library.remove_account(&id_b, w, cx).is_some());
                v.sync_discovery_selectors(w, cx);
                assert_eq!(
                    v.discovery
                        .jelly
                        .read(cx)
                        .selected()
                        .map(|item| item.value.to_string())
                        .as_deref(),
                    Some("all")
                );
            });
        });
    }
}
