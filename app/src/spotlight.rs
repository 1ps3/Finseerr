//! HIK owns the shortcut, text editing, filtering and focus restoration.
//! The stock palette has no query callback. Compose HIK's public palette
//! state and search field so a miss can be sent to the current search page.
//! Each opening takes a snapshot of loaded titles. Resolve against the current
//! feed on activation in case a pending search finished behind the palette.
use super::*;
use gpui::{AccessibleAction, AnyElement, MouseButton, Role, SharedString};
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayHost, OverlayKind, Panel},
    positioning::Placement,
};
use std::collections::HashSet;

const LIBRARY: &str = "search-library";
const DISCOVERY: &str = "search-discovery";
const HANDOFF: &str = "search-server";

pub(super) struct Spotlight {
    owner: gpui::WeakEntity<Session>,
    host: OverlayHost,
    input: Entity<HikSearch>,
    state: CommandPaletteState,
    scope: Option<&'static str>,
}

fn fallback(state: &CommandPaletteState, scope: Option<&'static str>) -> Option<CommandItem> {
    let query = state.query.trim();
    if query.is_empty() || state.result_count() != 0 {
        return None;
    }
    Some(CommandItem::new(HANDOFF, "", format!("Search for “{query}”")).description(scope?))
}

impl Spotlight {
    fn activate(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.host.is_open(cx.entity().entity_id(), cx) {
            return;
        }
        let query = if id == HANDOFF {
            if fallback(&self.state, self.scope).is_none() {
                return;
            }
            Some(self.state.query.trim().to_owned())
        } else if self
            .state
            .filtered()
            .iter()
            .any(|item| item.id.as_ref() == id && !item.disabled)
        {
            None
        } else {
            return;
        };
        self.host.dismiss(w, cx);
        let _ = self
            .owner
            .update(cx, |v, cx| v.run_spotlight(id, query.as_deref(), w, cx));
    }

    fn row(
        &self,
        item: &CommandItem,
        index: usize,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key = SharedString::from(format!("spotlight-{}", item.id));
        let id = item.id.clone();
        let accessible = id.clone();
        let owner = cx.weak_entity();
        let active = self.state.active_index == index;
        div()
            .id(key.clone())
            .accessibility_id(key)
            .role(Role::ListBoxOption)
            .aria_label(item.label.clone())
            .aria_selected(false)
            .when(active, |row| row.aria_active_descendant().bg(t.bg_hover))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(t.text_primary)
            .on_mouse_move(cx.listener(move |v, event: &gpui::MouseMoveEvent, _, cx| {
                if v.state.maybe_hover_index(index, event.position) {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |v, _, w, cx| v.activate(&id, w, cx)))
            .on_a11y_action(AccessibleAction::Click, move |_, w, cx| {
                let _ = owner.update(cx, |v, cx| v.activate(&accessible, w, cx));
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .child(item.label.clone()),
            )
            .when_some(item.description.clone(), |row, description| {
                row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.text_secondary)
                        .truncate()
                        .child(description),
                )
            })
            .when_some(item.shortcut.clone(), |row, shortcut| {
                row.child(hik_kbd(shortcut, t))
            })
            .into_any_element()
    }

    fn panel(&mut self, _: Option<Placement>, w: &mut Window, cx: &mut Context<Self>) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let body = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let mut rows = Vec::new();
        for row in self.state.rows() {
            match row {
                PaletteRow::GroupHeader { title, .. } => rows.push(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .py(px(5.))
                        .text_size(px(11.))
                        .text_color(t.text_secondary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.clone())
                        .into_any_element(),
                ),
                PaletteRow::Item {
                    item_idx,
                    selectable_idx: Some(index),
                } => {
                    rows.push(self.row(&self.state.filtered()[*item_idx], *index, t, cx));
                }
                _ => {}
            }
        }
        if let Some(item) = fallback(&self.state, self.scope) {
            rows.push(self.row(&item, 0, t, cx));
        } else if rows.is_empty() {
            rows.push(
                div()
                    .p(px(12.))
                    .text_size(px(13.))
                    .text_color(t.text_secondary)
                    .child("No matching commands")
                    .into_any_element(),
            );
        }
        let height = (f32::from(w.viewport_size().height) - 220.).clamp(110., 340.);
        let card = div()
            .id("finseerr-spotlight")
            .accessibility_id("finseerr-spotlight")
            .role(Role::Dialog)
            .aria_label("Quick search")
            .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, _, cx| {
                match e.keystroke.key.as_str() {
                    "down" => v.state.move_next(),
                    "up" => v.state.move_prev(),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .w_full()
            .max_w(px(540.))
            .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
            .bg(body)
            .border_1()
            .border_color(t.border_strong)
            .shadow(t.float_shadows())
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .p(px(12.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(self.input.clone()),
            )
            .child(
                div()
                    .id("spotlight-results")
                    .role(Role::ListBox)
                    .aria_label("Search results")
                    .child(
                        HikScrollArea::new("spotlight-list", &self.state.scroll_handle)
                            .max_height(px(height))
                            .corner_radius(px(6.))
                            .fade_bg(body)
                            .consume_boundary_scroll(true)
                            .padding_trbl(px(6.), px(12.), px(6.), px(6.))
                            .gap(px(2.))
                            .items(rows),
                    ),
            );
        Panel::new(card, FocusTrap::new([self.input.focus_handle(cx)]))
    }
}

fn title_item(id: String, group: &'static str, title: &str, tv: bool, year: &str) -> CommandItem {
    let kind = if tv { "TV series" } else { "Movie" };
    let year = year.split('-').next().unwrap_or_default();
    let description = if year.is_empty() {
        kind.into()
    } else {
        format!("{kind} · {year}")
    };
    CommandItem::new(id, group, title.to_owned()).description(description)
}

impl Session {
    pub(super) fn make_spotlight(
        shell: &HikAppShell<Self>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Spotlight> {
        let owner = cx.weak_entity();
        cx.new(|cx| {
            let input = cx.new(|cx| {
                HikSearch::new(
                    "spotlight-input",
                    "Quick search",
                    "",
                    "Search titles and commands",
                    cx,
                )
            });
            cx.subscribe(
                &input,
                |v: &mut Spotlight, _, event: &TextInputChanged, cx| {
                    v.state.set_query(&event.0);
                    cx.notify();
                },
            )
            .detach();
            cx.subscribe_in(&input, w, |v, _, _: &SearchSubmitted, w, cx| {
                let id = v.state.active_item().map(|item| item.id.clone());
                v.activate(id.as_deref().unwrap_or(HANDOFF), w, cx);
            })
            .detach();
            Spotlight {
                owner,
                host: shell.overlays().clone(),
                input,
                state: CommandPaletteState::new(),
                scope: None,
            }
        })
    }

    fn can_search(&self) -> bool {
        !self.busy
            && !self.quitting
            && matches!(
                self.page,
                PageId::Library
                    | PageId::Discovery
                    | PageId::Requests
                    | PageId::Details
                    | PageId::Series
                    | PageId::Tickets
            )
    }

    pub(super) fn open_spotlight(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let mut items = self.shell.commands(cx);
        items.push(
            CommandItem::new("keyboard-reference", "Help", "Keyboard shortcuts")
                .keywords("Keys player controls"),
        );
        if self.can_search() {
            items.push(
                CommandItem::new(LIBRARY, "Navigation", "Search Library").keywords("Jellyfin"),
            );
            items.push(
                CommandItem::new(DISCOVERY, "Navigation", "Search Discovery").keywords("Seerr"),
            );
            let mut seen = HashSet::new();
            for (generation, index, movie) in self.library.spotlight_titles() {
                if let Some(id) = movie.tmdb() {
                    seen.insert((movie.series, id));
                }
                items.push(title_item(
                    format!("local-{generation}-{index}"),
                    "Library",
                    &movie.title,
                    movie.series,
                    &movie.year,
                ));
            }
            for (_, title) in self.discovery.spotlight_titles() {
                if seen.insert((title.tv, title.tmdb)) {
                    let kind = if title.tv { "tv" } else { "film" };
                    items.push(title_item(
                        format!("{kind}-{}", title.tmdb),
                        "Discovery",
                        &title.title,
                        title.tv,
                        &title.date,
                    ));
                }
            }
        }
        let scope = self.can_search().then(|| {
            if self.browsing_discovery(cx) && self.catalog.current().is_some() {
                "Discovery"
            } else {
                "Library"
            }
        });
        self.spotlight.update(cx, |palette, cx| {
            palette.scope = scope;
            palette.state.reset(items);
            palette.input.update(cx, |input, cx| input.set_text("", cx));
            palette.host.present(
                Layer::new(
                    OverlayKind::CommandPalette,
                    palette.input.focus_handle(cx),
                    w.focused(cx),
                ),
                w,
                cx,
                Spotlight::panel,
            );
        });
    }

    fn spotlight_scope(&mut self, name: &'static str, cx: &mut Context<Self>) {
        if self.page == PageId::Discovery {
            self.discovery.offset = self.discovery.scroll.offset();
        }
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected(name, cx));
    }

    fn run_spotlight(
        &mut self,
        id: &str,
        query: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == "keyboard-reference" {
            self.open_shortcuts(w, cx);
            return;
        }
        if let Some(action) = ShellAction::from_id(id) {
            self.dispatch_shell_action(action, w, cx);
            return;
        }
        if !self.can_search() {
            return;
        }
        let target = if id == HANDOFF {
            if self.browsing_discovery(cx) && self.catalog.current().is_some() {
                DISCOVERY
            } else {
                LIBRARY
            }
        } else {
            id
        };
        match target {
            LIBRARY => {
                self.spotlight_scope("library", cx);
                if self.page != PageId::Library {
                    self.details.clear(cx);
                    self.go(PageId::Library, cx);
                    self.library_return(w, cx);
                }
                w.focus(&self.library.search.focus_handle(cx), cx);
                if let Some(text) = query {
                    self.library.search.update(cx, |s, cx| s.set_text(text, cx));
                    self.search_library(text, true, w, cx);
                }
            }
            DISCOVERY => {
                if self.catalog.current().is_none() {
                    return self.connection_settings(w, cx);
                }
                self.reel.clear(cx);
                self.leave_showdown(w, cx);
                self.spotlight_scope("discovery", cx);
                if self.page != PageId::Discovery {
                    self.details.clear(cx);
                    self.return_discovery(w, cx);
                }
                w.focus(&self.discovery.search.focus_handle(cx), cx);
                if let Some(text) = query {
                    self.discovery
                        .search
                        .update(cx, |s, cx| s.set_text(text, cx));
                    self.search_discovery(text, true, w, cx);
                }
            }
            _ => {
                let Some((kind, key)) = id.split_once('-') else {
                    return;
                };
                if kind == "local" {
                    let Some((generation, index)) = key.split_once('-').and_then(|(g, i)| {
                        Some((g.parse::<u64>().ok()?, i.parse::<usize>().ok()?))
                    }) else {
                        return;
                    };
                    if self
                        .library
                        .spotlight_titles()
                        .any(|(g, i, _)| (generation, index) == (g, i))
                    {
                        self.spotlight_scope("library", cx);
                        return self.inspect_movie(index, 0, w, cx);
                    }
                } else if let Ok(tmdb) = key.parse::<u64>() {
                    let pos = self.discovery.spotlight_titles().find_map(|(pos, title)| {
                        (title.tv == (kind == "tv") && title.tmdb == tmdb).then_some(pos)
                    });
                    if let Some(pos) = pos {
                        self.spotlight_scope("discovery", cx);
                        return self.open_discovery_entry(pos, false, w, cx);
                    }
                }
                self.fail(
                    "Results changed. Open search again to see the latest titles.",
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_requires_a_nonempty_miss_and_a_searchable_tab() {
        let mut state = CommandPaletteState::new();
        state.reset(vec![CommandItem::new("film-1", "Discovery", "Signals")]);
        assert!(fallback(&state, Some("Library")).is_none());
        state.set_query("Signals");
        assert!(fallback(&state, Some("Library")).is_none());
        state.set_query("  The Missing Title  ");
        assert!(fallback(&state, None).is_none());
        let item = fallback(&state, Some("Discovery")).unwrap();
        assert_eq!(item.label.as_ref(), "Search for “The Missing Title”");
        assert_eq!(item.description.as_deref(), Some("Discovery"));
    }

    #[gpui::test]
    fn spotlight_miss_transfers_the_query_to_the_library(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                w.focus(&v.library.search.focus_handle(cx), cx);
            })
        });
        draw(cx);
        cx.simulate_keystrokes("ctrl-k");
        draw(cx);
        cx.simulate_input("Unknown film 2089");
        draw(cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        cx.update(|w, app| {
            let v = view.read(app);
            assert!(!v.shell.overlays().has_modal(app));
            assert_eq!(v.library.search.read(app).text(), "Unknown film 2089");
            assert!(v.library.search.focus_handle(app).is_focused(w));
        });
    }

    #[test]
    fn spotlight_matches_titles_and_release_year() {
        let mut state = CommandPaletteState::new();
        state.reset(vec![
            title_item(
                "film-4".into(),
                "Discovery",
                "After Midnight",
                false,
                "2024-03-01",
            ),
            title_item(
                "local-1-0".into(),
                "Library",
                "The Last Tram",
                false,
                "2026",
            ),
        ]);
        state.set_query("midnight");
        assert_eq!(state.active_item().unwrap().id.as_ref(), "film-4");
        state.set_query("2026");
        assert_eq!(state.active_item().unwrap().id.as_ref(), "local-1-0");
    }

    #[gpui::test]
    fn spotlight_shortcut_dismisses_and_executes_settings(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        draw(cx);
        for (keys, open) in [("ctrl-k", true), ("escape", false), ("ctrl-k", true)] {
            cx.simulate_keystrokes(keys);
            draw(cx);
            cx.update(|_, app| assert_eq!(view.read(app).shell.overlays().has_modal(app), open));
        }
        cx.simulate_input("open settings");
        draw(cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        #[cfg(debug_assertions)]
        assert!(cx.debug_bounds("settings-cat-connections").is_some());
    }
}
