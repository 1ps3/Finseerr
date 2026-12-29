//! Browser-style Back/Forward navigation history and unified title-bar toolbar controls.
use super::*;
use hik_gpui::app::{AppCommand, ToolbarGroup};

const MAX_ENTRIES: usize = 50;

// Non-Glass themes use Antigravity-style clean arrows + Phosphor reload.
const ARROW_LEFT: &[u8] = include_bytes!("../../artwork/phosphor/arrow-left.svg");
const ARROW_RIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" fill="currentColor"><path d="M221.66,133.66l-72,72a8,8,0,0,1-11.32-11.32L196.69,136H40a8,8,0,0,1,0-16H196.69L138.34,61.66a8,8,0,0,1,11.32-11.32l72,72A8,8,0,0,1,221.66,133.66Z"/></svg>"#;
const RELOAD: &[u8] = include_bytes!("../../artwork/phosphor/arrow-clockwise.svg");
const WATCH_TOGETHER: &[u8] = include_bytes!("../../artwork/phosphor/users-three.svg");

// macOS Glass fallback stroke icons (when native AppKit glass overlays yield to a modal sheet).
const GLASS_BACK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 4.5L7 10l5.5 5.5"/></svg>"#;
const GLASS_FORWARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M7.5 4.5L13 10l-5.5 5.5"/></svg>"#;
const GLASS_RELOAD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M15.8 7.5A6.2 6.2 0 1 0 16 11.4"/><path d="M16 3.8v3.8h-3.8"/></svg>"#;

#[derive(Clone)]
pub(crate) enum HistoryEntry {
    Library,
    Discovery,
    Requests,
    Tickets,
    Player,
    Detail {
        tab: &'static str,
        target: details::Target,
    },
    Series {
        tab: &'static str,
        server_id: String,
        movie: Box<Movie>,
    },
}

impl HistoryEntry {
    fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Library, Self::Library)
            | (Self::Discovery, Self::Discovery)
            | (Self::Requests, Self::Requests)
            | (Self::Tickets, Self::Tickets)
            | (Self::Player, Self::Player) => true,
            (
                Self::Detail {
                    tab: a_tab,
                    target: a,
                },
                Self::Detail {
                    tab: b_tab,
                    target: b,
                },
            ) => a_tab == b_tab && a.same_target(b),
            (
                Self::Series {
                    tab: a_tab,
                    server_id: a_srv,
                    movie: a_mov,
                },
                Self::Series {
                    tab: b_tab,
                    server_id: b_srv,
                    movie: b_mov,
                },
            ) => a_tab == b_tab && a_srv == b_srv && a_mov.id == b_mov.id,
            _ => false,
        }
    }

    fn is_available(&self, player_active: bool) -> bool {
        !matches!(self, Self::Player) || player_active
    }
}

#[derive(Default)]
pub(crate) struct History {
    entries: Vec<HistoryEntry>,
    cursor: usize,
    navigating: bool,
}

impl History {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.cursor = 0;
        self.navigating = false;
    }

    pub(crate) fn set_navigating(&mut self, value: bool) {
        self.navigating = value;
    }

    pub(crate) fn on_jellyfin_account_removed(&mut self, removed: usize, account_id: &str) {
        if self.entries.is_empty() {
            return;
        }
        let mut next = Vec::with_capacity(self.entries.len());
        let mut new_cursor = 0usize;
        for (idx, mut entry) in self.entries.drain(..).enumerate() {
            let keep = match &mut entry {
                HistoryEntry::Detail { target, .. } => target.remap_server(removed),
                HistoryEntry::Series { server_id, .. } => server_id != account_id,
                _ => true,
            };
            if keep {
                if idx <= self.cursor {
                    new_cursor = next.len();
                }
                next.push(entry);
            }
        }
        self.entries = next;
        self.cursor = new_cursor.min(self.entries.len().saturating_sub(1));
    }

    pub(crate) fn push(&mut self, entry: HistoryEntry) {
        if self.navigating {
            return;
        }
        if self
            .entries
            .get(self.cursor)
            .is_some_and(|current| current.same_as(&entry))
        {
            return;
        }
        if !self.entries.is_empty() && self.cursor + 1 < self.entries.len() {
            self.entries.truncate(self.cursor + 1);
        }
        self.entries.push(entry);
        if self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len().saturating_sub(1);
    }

    pub(crate) fn can_back(&self, player_active: bool) -> bool {
        self.prev_index(player_active).is_some()
    }

    pub(crate) fn can_forward(&self, player_active: bool) -> bool {
        self.next_index(player_active).is_some()
    }

    fn prev_index(&self, player_active: bool) -> Option<usize> {
        if self.entries.is_empty() || self.cursor == 0 {
            return None;
        }
        (0..self.cursor)
            .rev()
            .find(|&i| self.entries[i].is_available(player_active))
    }

    fn next_index(&self, player_active: bool) -> Option<usize> {
        if self.entries.is_empty() || self.cursor + 1 >= self.entries.len() {
            return None;
        }
        ((self.cursor + 1)..self.entries.len())
            .find(|&i| self.entries[i].is_available(player_active))
    }

    pub(crate) fn step_back(&mut self, player_active: bool) -> Option<HistoryEntry> {
        let idx = self.prev_index(player_active)?;
        self.cursor = idx;
        self.entries.get(idx).cloned()
    }

    pub(crate) fn step_forward(&mut self, player_active: bool) -> Option<HistoryEntry> {
        let idx = self.next_index(player_active)?;
        self.cursor = idx;
        self.entries.get(idx).cloned()
    }
}

fn current_tab_id(selected: &str) -> &'static str {
    match selected {
        "discovery" => "discovery",
        "requests" => "requests",
        "tickets" => "tickets",
        "player" => "player",
        _ => "library",
    }
}

impl Session {
    pub(crate) fn record_page_history(&mut self, page: PageId, cx: &Context<Self>) {
        if page == PageId::Connect {
            self.history.clear();
            return;
        }
        let tab = current_tab_id(self.discovery.nav.read(cx).selected());
        let entry = match page {
            PageId::Library => HistoryEntry::Library,
            PageId::Discovery => HistoryEntry::Discovery,
            PageId::Requests => HistoryEntry::Requests,
            PageId::Tickets => HistoryEntry::Tickets,
            PageId::Player => HistoryEntry::Player,
            PageId::Details => {
                let Some(target) = self.details.current_target() else {
                    return;
                };
                HistoryEntry::Detail { tab, target }
            }
            PageId::Series => {
                let Some((server_id, movie)) = self.tv.current_series_info() else {
                    return;
                };
                HistoryEntry::Series {
                    tab,
                    server_id,
                    movie: Box::new(movie),
                }
            }
            PageId::Connect | PageId::Request | PageId::Sources => return,
        };
        self.history.push(entry);
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.page != PageId::Connect
            && (self.reel.active() || self.history.can_back(self.watch.is_active()))
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.page != PageId::Connect && self.history.can_forward(self.watch.is_active())
    }

    pub(crate) fn history_mouse_down(
        &mut self,
        event: &gpui::MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cursor.set_hidden(None, false);
        let gpui::MouseButton::Navigate(direction) = event.button else {
            return;
        };
        if self.quitting || self.shell.overlays().top(cx).is_some() {
            return;
        }
        match direction {
            gpui::NavigationDirection::Back if self.can_go_back() => self.history_back(w, cx),
            gpui::NavigationDirection::Forward if self.can_go_forward() => {
                self.history_forward(w, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn history_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting || self.page == PageId::Connect {
            return;
        }
        if self.reel.active() {
            self.stop_year_reel(w, cx);
            return;
        }
        let Some(entry) = self.history.step_back(self.watch.is_active()) else {
            return;
        };
        self.navigate_history_entry(entry, w, cx);
    }

    pub(crate) fn history_forward(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting || self.page == PageId::Connect {
            return;
        }
        let Some(entry) = self.history.step_forward(self.watch.is_active()) else {
            return;
        };
        self.navigate_history_entry(entry, w, cx);
    }

    fn sync_nav_tab(&mut self, tab: &str, cx: &mut Context<Self>) {
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected(tab, cx));
    }

    fn navigate_history_entry(
        &mut self,
        entry: HistoryEntry,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page == PageId::Sources {
            self.close_sources(w, cx);
        }
        if self.page == PageId::Request {
            self.finish_request_review(w, cx);
        }
        if self.page == PageId::Player && !matches!(entry, HistoryEntry::Player) {
            if crate::platform::fullscreen(w) {
                crate::platform::toggle_fullscreen(w);
            }
            self.pause_for_browsing(w, cx);
        }
        if self.page == PageId::Discovery {
            self.discovery.offset = self.discovery.scroll.offset();
        }
        if self.page == PageId::Details {
            self.remember_scene(w, cx);
        }
        self.history.navigating = true;
        match entry {
            HistoryEntry::Library => {
                self.sync_nav_tab("library", cx);
                let offset = self.details.clear(cx);
                self.go(PageId::Library, cx);
                if let Some(offset) = offset {
                    self.library.scroll.set_offset(offset);
                }
                self.library.restore_focus(w, cx);
                self.library_return(w, cx);
            }
            HistoryEntry::Discovery => {
                self.sync_nav_tab("discovery", cx);
                self.details.clear(cx);
                self.return_discovery(w, cx);
            }
            HistoryEntry::Requests => {
                self.sync_nav_tab("requests", cx);
                self.details.clear(cx);
                self.open_requests(w, cx);
            }
            HistoryEntry::Tickets => {
                self.sync_nav_tab("tickets", cx);
                self.details.clear(cx);
                self.go(PageId::Tickets, cx);
                w.focus(&self.shell.focus_handle(cx), cx);
            }
            HistoryEntry::Player => {
                self.sync_nav_tab("player", cx);
                self.details.clear(cx);
                self.enter_player_tab(w, cx);
            }
            HistoryEntry::Detail { tab, target } => {
                self.sync_nav_tab(tab, cx);
                if !self.step_detail_cached(&target, w, cx) {
                    self.open_target(target, w, cx);
                }
            }
            HistoryEntry::Series {
                tab,
                server_id,
                movie,
            } => {
                self.sync_nav_tab(tab, cx);
                if !self.open_series_by_account(&server_id, *movie, w, cx) {
                    self.sync_nav_tab("library", cx);
                    self.go(PageId::Library, cx);
                }
            }
        }
        self.history.navigating = false;
        cx.notify();
    }

    pub(crate) fn refresh_button_state(&self) -> (&'static str, bool) {
        match self.displayed_page() {
            PageId::Library => ("Refresh Library", !self.busy),
            PageId::Discovery => ("Refresh Discovery", !self.busy),
            PageId::Requests => ("Refresh Requests", !self.requests.is_loading()),
            PageId::Details => ("Refresh Details", !self.busy),
            PageId::Series => ("Refresh Series", !self.tv.is_loading_series()),
            PageId::Tickets
            | PageId::Player
            | PageId::Connect
            | PageId::Request
            | PageId::Sources => ("Refresh", false),
        }
    }

    pub(crate) fn refresh_active_page(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        match self.displayed_page() {
            PageId::Library if !self.busy => self.load(0, w, cx),
            PageId::Discovery if !self.busy => self.reload_discovery(w, cx),
            PageId::Requests if !self.requests.is_loading() => self.refresh_requests(w, cx),
            PageId::Details if !self.busy => self.reload_detail(w, cx),
            PageId::Series if !self.tv.is_loading_series() => self.reload_series(w, cx),
            _ => {}
        }
    }

    pub(crate) fn attach_titlebar_tools<'a>(
        &self,
        content: ShellContent<'a>,
        cx: &Context<Self>,
    ) -> ShellContent<'a> {
        let weak_back = cx.weak_entity();
        let weak_forward = cx.weak_entity();
        let weak_refresh = cx.weak_entity();
        let (refresh_label, refresh_enabled) = self.refresh_button_state();

        let (back_shortcut, back_aria, fwd_shortcut, fwd_aria, ref_shortcut, ref_aria) =
            if cfg!(target_os = "macos") {
                ("⌘[", "Meta+[", "⌘]", "Meta+]", "⌘R", "Meta+R")
            } else {
                (
                    "Alt+Left",
                    "Alt+ArrowLeft",
                    "Alt+Right",
                    "Alt+ArrowRight",
                    "Ctrl+R",
                    "Control+R",
                )
            };

        let back = AppCommand::new("toolbar-back", "Back", move |w, cx| {
            let _ = weak_back.update(cx, |v, cx| v.history_back(w, cx));
        })
        .disabled(!self.can_go_back())
        .shortcut(back_shortcut);
        let forward = AppCommand::new("toolbar-forward", "Forward", move |w, cx| {
            let _ = weak_forward.update(cx, |v, cx| v.history_forward(w, cx));
        })
        .disabled(!self.can_go_forward())
        .shortcut(fwd_shortcut);
        let refresh = AppCommand::new("toolbar-refresh", refresh_label, move |w, cx| {
            let _ = weak_refresh.update(cx, |v, cx| v.refresh_active_page(w, cx));
        })
        .disabled(!refresh_enabled)
        .shortcut(ref_shortcut);

        let history_group = ToolbarGroup::new(
            "history",
            [
                back.toolbar_item(ARROW_LEFT)
                    .glass_svg(GLASS_BACK)
                    .sf_symbol("chevron.left")
                    .keyshortcuts(back_aria),
                forward
                    .toolbar_item(ARROW_RIGHT)
                    .glass_svg(GLASS_FORWARD)
                    .sf_symbol("chevron.right")
                    .keyshortcuts(fwd_aria),
            ],
        )
        .divided(true);

        let refresh_item = refresh
            .toolbar_item(RELOAD)
            .glass_svg(GLASS_RELOAD)
            .sf_symbol("arrow.clockwise")
            .keyshortcuts(ref_aria);

        let weak_wt = cx.weak_entity();
        let wt_active = self.watch_together_active();
        let wt_label = self.watch_together_toolbar_label();
        let watch_together_item =
            hik_gpui::app::ToolbarItem::new("toolbar-watch-together", wt_label, WATCH_TOGETHER)
                .sf_symbol("person.3.fill")
                .active(wt_active)
                .disabled(self.library.servers().is_empty())
                .on_click(move |w, cx| {
                    let _ = weak_wt.update(cx, |v, cx| v.open_watch_together_dialog(w, cx));
                });

        content
            .mouse_navigation(&back, &forward)
            .reload_command(&refresh)
            .leading_group(history_group)
            .leading_action(refresh_item)
            .trailing_action(watch_together_item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn mouse_history_and_reload_follow_toolbar_state(cx: &mut gpui::TestAppContext) {
        use gpui::{
            MouseButton::Navigate,
            NavigationDirection::{Back, Forward},
            point,
        };
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                v.go(PageId::Tickets, cx);
                w.focus(&v.shell.focus_handle(cx), cx);
            })
        });
        draw(cx);
        let pos = point(px(350.), px(240.));
        for (direction, expected) in [
            (Back, PageId::Library),
            (Forward, PageId::Tickets),
            (Back, PageId::Library),
        ] {
            cx.simulate_mouse_down(pos, Navigate(direction), Default::default());
            cx.simulate_mouse_up(pos, Navigate(direction), Default::default());
            draw(cx);
            assert!(view.read_with(cx, |v, _| v.page == expected));
        }
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                w.focus(&v.library.search.focus_handle(cx), cx);
            })
        });
        draw(cx);
        let reload = if cfg!(target_os = "macos") {
            "cmd-r"
        } else {
            "ctrl-r"
        };
        let before = view.read_with(cx, |v, _| v.epoch);
        cx.simulate_keystrokes(reload);
        assert_eq!(view.read_with(cx, |v, _| v.epoch), before + 1);
        view.update(cx, |v, _| v.busy = true);
        cx.simulate_keystrokes(reload);
        assert_eq!(view.read_with(cx, |v, _| v.epoch), before + 1);
    }

    #[test]
    fn history_tracks_deduplicates_truncates_and_skips_inactive_player() {
        let mut h = History::default();
        assert!(!h.can_back(false));
        assert!(!h.can_forward(false));

        h.push(HistoryEntry::Library);
        h.push(HistoryEntry::Library); // dedup consecutive
        assert!(!h.can_back(false));

        h.push(HistoryEntry::Discovery);
        h.push(HistoryEntry::Detail {
            tab: "discovery",
            target: details::Target::Title(42, false),
        });
        h.push(HistoryEntry::Player);

        assert!(h.can_back(true));
        assert!(!h.can_forward(true));

        // Back from Player to Detail
        assert!(matches!(
            h.step_back(true),
            Some(HistoryEntry::Detail {
                tab: "discovery",
                ..
            })
        ));
        assert!(h.can_forward(true));
        // If playback stops, forward should not expose stale Player entry.
        assert!(!h.can_forward(false));

        // Back to Discovery, then push Requests -> truncates Detail & Player.
        assert!(matches!(h.step_back(false), Some(HistoryEntry::Discovery)));
        h.push(HistoryEntry::Requests);
        assert!(!h.can_forward(true));
        assert!(matches!(h.step_back(false), Some(HistoryEntry::Discovery)));
        assert!(matches!(
            h.step_forward(false),
            Some(HistoryEntry::Requests)
        ));

        // Cap at MAX_ENTRIES.
        for i in 0..(MAX_ENTRIES + 10) {
            h.push(HistoryEntry::Detail {
                tab: "library",
                target: details::Target::Star(i as u64),
            });
        }
        assert_eq!(h.entries.len(), MAX_ENTRIES);

        h.clear();
        assert!(!h.can_back(true));
        assert!(!h.can_forward(true));
    }
}
