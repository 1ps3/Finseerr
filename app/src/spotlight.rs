//! HIK owns the palette, input, navigation and focus restoration. Each opening
//! snapshots loaded titles. Resolve them again on activation in case the feed changed.
use super::*;
use std::collections::HashSet;

const LIBRARY: &str = "search-library";
const DISCOVERY: &str = "search-discovery";

pub(super) struct Spotlight {
    target: Option<&'static str>,
    palette: Entity<HikCommandPalette>,
}

impl Spotlight {
    pub(super) fn new(
        shell: &HikAppShell<Session>,
        target: Option<&'static str>,
        cx: &mut Context<Session>,
    ) -> Self {
        let owner = cx.weak_entity();
        let palette = cx.new(|cx| {
            let commands = owner.clone();
            let mut words = PaletteWords::default();
            words.dialog = "Quick search".into();
            words.field = "Quick search".into();
            words.prompt = "Search titles and commands".into();
            words.list = "Search results".into();
            words.close_button = "Close quick search".into();
            words.empty = Rc::new(|_| "No matching commands".into());
            let palette = HikCommandPalette::new(
                shell.overlays(),
                move |id, w, cx| {
                    let _ = commands.update(cx, |v, cx| v.run_spotlight(id, None, w, cx));
                },
                cx,
            )
            .id("finseerr-spotlight");
            let Some(target) = target else {
                return palette.words(words);
            };
            let scope = if target == DISCOVERY {
                "Discovery"
            } else {
                "Library"
            };
            words.search =
                Rc::new(move |query| format!("Search for “{}” in {scope}", query.trim()).into());
            palette.words(words).on_no_results(move |query, w, cx| {
                let _ = owner.update(cx, |v, cx| v.run_spotlight(target, Some(query), w, cx));
            })
        });
        Self { target, palette }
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
        let searchable = self.can_search();
        if searchable {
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
        let target = searchable.then(|| {
            if self.browsing_discovery(cx) && self.catalog.current().is_some() {
                DISCOVERY
            } else {
                LIBRARY
            }
        });
        // HIK binds the optional search action at construction. Keep the same
        // palette until the destination changes, including command-only pages.
        if self.spotlight.target != target {
            self.spotlight = Spotlight::new(&self.shell, target, cx);
        }
        self.spotlight
            .palette
            .update(cx, |palette, cx| palette.open(items, w, cx));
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
        match id {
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

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn spotlight_offers_search_only_on_a_searchable_page_and_only_for_a_miss(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        draw(cx);
        cx.simulate_keystrokes("ctrl-k");
        draw(cx);
        cx.simulate_input("Unlisted 2089");
        draw(cx);
        assert!(cx.debug_bounds("finseerr-spotlight-search").is_none());
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(view.read_with(cx, |v, cx| v.shell.overlays().has_modal(cx)));
        cx.simulate_keystrokes("escape");
        view.update(cx, |v, cx| v.go(PageId::Library, cx));
        draw(cx);
        for text in ["   ", "open settings", "Unlisted 2089"] {
            cx.simulate_keystrokes("ctrl-k");
            draw(cx);
            cx.simulate_input(text);
            draw(cx);
            assert_eq!(
                cx.debug_bounds("finseerr-spotlight-search").is_some(),
                text == "Unlisted 2089"
            );
            cx.simulate_keystrokes("escape");
            draw(cx);
        }
        assert!(view.read_with(cx, |v, cx| v.library.search.read(cx).text().is_empty()));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn spotlight_discovery_miss_requires_activation_and_keeps_case(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        view.update(cx, |v, cx| {
            v.catalog
                .connections
                .push(crate::catalog::Connection::sample());
            v.go(PageId::Discovery, cx);
            v.spotlight_scope("discovery", cx);
        });
        draw(cx);
        cx.simulate_keystrokes("ctrl-k");
        draw(cx);
        cx.simulate_input("  Nébula XXIV  ");
        draw(cx);
        cx.update(|w, app| {
            assert!(
                w.debug_a11y_tree_json()
                    .unwrap()
                    .contains("Search for “Nébula XXIV” in Discovery")
            );
            assert!(view.read(app).discovery.search.read(app).text().is_empty());
        });
        let choice = cx.debug_bounds("finseerr-spotlight-search").unwrap();
        cx.simulate_click(choice.center(), Default::default());
        draw(cx);
        cx.update(|w, app| {
            let v = view.read(app);
            assert!(!v.shell.overlays().has_modal(app));
            assert_eq!(v.discovery.search.read(app).text(), "Nébula XXIV");
            assert!(v.discovery.search.focus_handle(app).is_focused(w));
            assert!(v.library.search.read(app).text().is_empty());
        });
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
