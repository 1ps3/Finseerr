use super::*;
#[cfg(debug_assertions)]
pub(super) fn populated(
    cx: &mut gpui::TestAppContext,
) -> (Entity<Session>, &mut gpui::VisualTestContext) {
    let (view, cx) = crate::tests::setup(cx);
    let connection = crate::catalog::Connection::sample();
    let second = crate::catalog::Connection::sample();
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.catalog.connections.push(connection);
            v.catalog.connections.push(second);
            v.go(PageId::Discovery, cx);
            v.discovery
                .nav
                .update(cx, |n, cx| n.set_selected("discovery", cx));
            for (index, name) in ROWS.iter().enumerate() {
                let mut row = Shelf::empty(name);
                for id in 1..=18 {
                    let credit = crate::seerr::Credit {
                        tmdb: id,
                        tv: false,
                        title: format!("Sample {id}"),
                        date: "2026".into(),
                        score: Some(8.),
                        acting: false,
                        crew: false,
                        role: String::new(),
                        crew_role: String::new(),
                        poster: String::new(),
                        overview: "An evening at the cinema. ".repeat(18),
                    };
                    let item = Item {
                        credit,
                        genres: vec![],
                        language: "en".into(),
                        popularity: 0.,
                        backdrop: String::new(),
                        votes: 0,
                        status: None,
                        person: false,
                    };
                    row.entries.push(Entry {
                        item,
                        owned: None,
                        checked: true,
                    });
                }
                v.discovery.rows.push(row);
                v.mount_discovery_row(index, w, cx);
            }
            w.focus(&v.shell.focus_handle(cx), cx);
        })
    });
    (view, cx)
}

#[cfg(debug_assertions)]
#[gpui::test]
fn shelf_fills_canvas_while_controls_stay_pinned(cx: &mut gpui::TestAppContext) {
    let (view, cx) = populated(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    for size in [
        WindowSpec::DESKTOP_SIZE,
        WindowSpec::DESKTOP_MIN_SIZE,
        gpui::size(px(910.), px(660.)),
        gpui::size(px(982.), px(662.)),
        gpui::size(px(1750.), px(975.)),
    ] {
        cx.simulate_resize(size);
        for _ in 0..4 {
            draw(cx);
            cx.run_until_parked();
        }
        let frame = cx.debug_bounds("browse-canvas").unwrap();
        let pane = cx.debug_bounds("canvas-pane").unwrap();
        let tools = cx.debug_bounds("browse-tools").unwrap();
        let film = cx.debug_bounds("poster-0-0").unwrap();
        let copy = cx.debug_bounds("title-0").unwrap();
        let header = cx.debug_bounds("search-discovery").unwrap();
        assert!(
            (frame.size.width - pane.size.width).abs() <= px(3.)
                && (frame.size.height - pane.size.height).abs() <= px(3.),
            "frame {frame:?} pane {pane:?}"
        );
        assert!(
            copy.top() >= tools.bottom()
                && film.bottom() <= frame.bottom()
                && copy.bottom() < film.top(),
            "size {size:?}, tools {tools:?}, film {film:?}, copy {copy:?}, frame {frame:?}"
        );
        assert!(header.right() < pane.right() && header.left() > tools.left());
        assert!(cx.debug_bounds("discovery-filters").unwrap().right() <= header.left());
        let duel = cx.debug_bounds("movie-showdown").unwrap();
        let year = cx.debug_bounds("time-machine").unwrap();
        assert!(cx.debug_bounds("toolbar-refresh").is_some());
        assert!(cx.debug_bounds("reload-discovery").is_none());
        assert!(
            duel.right() <= year.left()
                && year.right() <= cx.debug_bounds("surprise").unwrap().left()
        );
    }
    let tools = cx.debug_bounds("browse-tools").unwrap();
    let panel = cx.debug_bounds("shelf-0").unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: panel.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0., -3.)),
        ..Default::default()
    });
    draw(cx);
    assert!(cx.debug_bounds("shelf-1").is_some());
    assert_eq!(cx.debug_bounds("browse-tools"), Some(tools));
    cx.simulate_keystrokes("pageup");
    draw(cx);
    assert!(cx.debug_bounds("shelf-0").is_some());
    let next = cx.debug_bounds("down-0").unwrap().center();
    cx.simulate_click(next, Default::default());
    draw(cx);
    assert!(cx.debug_bounds("shelf-1").is_some());
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.discovery.query = "Sample".into();
            v.discovery.search_note = Some("No matches");
            cx.notify();
        })
    });
    draw(cx);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.discovery
                .scroll
                .set_offset(gpui::point(px(0.), px(-300.)));
            cx.notify();
        })
    });
    draw(cx);
    assert_eq!(cx.debug_bounds("browse-tools"), Some(tools));
    let note = cx.debug_bounds("search-message").unwrap();
    assert!(
        note.top() >= tools.top() && note.bottom() < panel.bottom(),
        "{note:?}"
    );
}
#[cfg(debug_assertions)]
#[gpui::test]
fn showdown_respects_scope_undo_and_only_opens_details_on_command(cx: &mut gpui::TestAppContext) {
    let (view, cx) = populated(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        let size = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(size.center(), Default::default());
        draw(cx);
    };
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    click(cx, "movie-showdown");
    let pair = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |v, _| v.discovery.showdown.as_ref().unwrap().visible())
    };
    let opening = pair(cx);
    assert_eq!(opening.len(), 2);
    click(cx, "showdown-first");
    assert_ne!(pair(cx), opening);
    click(cx, "showdown-undo");
    assert_eq!(pair(cx), opening);
    click(cx, "showdown-owned");
    assert!(pair(cx).is_empty());
    assert!(cx.debug_bounds("showdown-return").is_some());
    click(cx, "showdown-all");
    cx.simulate_resize(WindowSpec::DESKTOP_MIN_SIZE);
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    let panel = cx.debug_bounds("browse-canvas").unwrap();
    let stage = cx.debug_bounds("showdown-stage").unwrap();
    let tools = cx.debug_bounds("browse-tools").unwrap();
    assert!(
        (stage.size.width - panel.size.width).abs() <= px(2.)
            && (stage.size.height - panel.size.height).abs() <= px(2.),
        "stage {stage:?} should fill canvas {panel:?}"
    );
    let second = cx.debug_bounds("showdown-second").unwrap();
    assert!(second.right() < panel.right() && second.top() >= tools.bottom());
    let first = pair(cx)[0];
    cx.simulate_keystrokes("1");
    draw(cx);
    for _ in 0..6 {
        click(cx, "showdown-first");
    }
    assert_eq!(pair(cx), vec![first]);
    assert!(cx.debug_bounds("showdown-details").is_none());
    assert!(cx.debug_bounds("showdown-winner").is_some());
    for id in [
        "showdown-defeated-left-0",
        "showdown-defeated-left-1",
        "showdown-defeated-left-2",
        "showdown-defeated-right-0",
        "showdown-defeated-right-1",
        "showdown-defeated-right-2",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "missing {id}");
    }
    assert!(view.read_with(cx, |v, _| {
        let game = v.discovery.showdown.as_ref().unwrap();
        game.defeated_count() == 7 && game.crown_t().is_some_and(|t| (0.04..=0.96).contains(&t))
    }));
    // Defeated stack cards are decorative and non-interactive.
    click(cx, "showdown-defeated-left-0");
    assert_eq!(pair(cx), vec![first]);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Discovery && !v.reel.active()));
    click(cx, "showdown-undo");
    assert_eq!(pair(cx).len(), 2);
    assert!(view.read_with(cx, |v, _| {
        let game = v.discovery.showdown.as_ref().unwrap();
        game.defeated_count() == 6 && game.crown_t().is_none()
    }));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("movie-showdown").is_some());
    assert!(view.read_with(cx, |v, _| v.discovery.showdown.is_none()));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn showdown_intro_skips_and_winner_poster_clicks_through_overlays(cx: &mut gpui::TestAppContext) {
    let (view, cx) = populated(cx);
    cx.update(|_, app| {
        HikUiState::set_reduced_motion(app, false);
        app.global_mut::<HikUiState>().os_reduced_motion = false;
    });
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        let size = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(size.center(), Default::default());
        draw(cx);
    };
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    click(cx, "movie-showdown");
    // Intro animation plays first when motion is enabled.
    assert!(cx.debug_bounds("showdown-intro").is_some());
    assert!(cx.debug_bounds("showdown-first").is_none());
    // Pressing Space skips straight to Match 1.
    cx.simulate_keystrokes("space");
    draw(cx);
    assert!(cx.debug_bounds("showdown-intro").is_none());
    assert!(cx.debug_bounds("showdown-first").is_some());
    assert!(cx.debug_bounds("showdown-second").is_some());

    // Clicking New matchup replays the intro; clicking the intro skips it cleanly.
    click(cx, "showdown-new");
    assert!(cx.debug_bounds("showdown-intro").is_some());
    click(cx, "showdown-intro");
    assert!(cx.debug_bounds("showdown-intro").is_none());
    assert!(cx.debug_bounds("showdown-first").is_some());

    // Finish the 8-movie bracket to reach the Editorial Gallery winner stage.
    for _ in 0..7 {
        click(cx, "showdown-first");
    }
    assert!(cx.debug_bounds("showdown-details").is_none());
    let winner_bounds = cx.debug_bounds("showdown-winner").unwrap();
    // Clicking the winner poster opens Details directly through crown & confetti overlays.
    cx.simulate_click(winner_bounds.center(), Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Details));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn search_stays_in_deck_and_grid_button_toggles_between_deck_and_grid(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = populated(cx);
    cx.update(|_, app| HikUiState::set_theme(app, hik_gpui::tokens::ThemeId::GlassDark));
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.discovery.query = "Sample".into();
            cx.notify();
        })
    });
    draw(cx);
    // Search stays in the fancy Discovery Deck by default.
    assert!(view.read_with(cx, |v, _| !v.discovery.grid()));
    assert!(cx.debug_bounds("shelf-0").is_some());
    let tools = cx.debug_bounds("browse-tools").unwrap();
    assert!(cx.debug_bounds("hi-canvas-scroll-viewport").is_some());
    // Clicking "Show Grid" beside Movie Showdown switches to Grid mode and back.
    let grid_btn = cx.debug_bounds("discovery-grid").unwrap().center();
    cx.simulate_click(grid_btn, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.discovery.grid()));
    assert!(cx.debug_bounds("browse-results-viewport").is_some());
    assert!(cx.debug_bounds("hi-canvas-scroll-viewport").is_none());
    assert_eq!(cx.debug_bounds("browse-tools"), Some(tools));
    let deck_btn = cx.debug_bounds("discovery-grid").unwrap().center();
    cx.simulate_click(deck_btn, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| !v.discovery.grid()));
    assert!(cx.debug_bounds("hi-canvas-scroll-viewport").is_some());
    assert_eq!(cx.debug_bounds("browse-tools"), Some(tools));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn library_and_discovery_keep_independent_choices(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Library, cx);
        })
    });
    draw(cx);
    let p = cx.debug_bounds("library-filters").unwrap().center();
    cx.simulate_click(p, Default::default());
    draw(cx);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.discovery
                .menu
                .mode_control
                .update(cx, |seg, cx| seg.set_selected("must", cx));
        })
    });
    draw(cx);
    let p = cx.debug_bounds("genre-10").unwrap().center();
    cx.simulate_click(p, Default::default());
    draw(cx);
    cx.update(|_,app|view.update(app,|v,cx|{
        let local=v.discovery.local_controls.read(cx).unwrap();
        assert_eq!(local.genres[10],genre::Choice::Must);
        assert_eq!(v.discovery.controls.genres[10],genre::Choice::Off);
        let film=Movie::parse(&serde_json::json!({"Id":"9","Name":"Sample","Genres":["Horror"],"CommunityRating":8.1,"RunTimeTicks":54000000000_u64}),"test").unwrap();
        assert!(local.matches_movie(&film));
        let mut bounds=local.clone();
        bounds.min=91;
        assert!(!bounds.matches_movie(&film));
        bounds.min=90;
        assert!(bounds.matches_movie(&film));
        bounds.rating=Some(810);
        assert!(!bounds.matches_movie(&film));
    }));
}
#[cfg(windows)]
impl Session {
    pub(crate) fn review_discovery(
        &mut self,
        stage: usize,
        w: &mut Window,
        cx: &mut Context<Session>,
    ) -> bool {
        let navigate = |v: &mut Self, id: &'static str, cx: &mut Context<Self>| {
            v.discovery.nav.update(cx, |nav, cx| {
                nav.set_selected(id, cx);
                cx.emit(SegmentedChanged { id: id.into() });
            });
        };
        if !self.discovery.loading.is_empty() && self.page == PageId::Discovery {
            return false;
        }
        match stage {
            51 => {
                w.resize(WindowSpec::DESKTOP_SIZE);
                navigate(self, "discovery", cx);
            }
            52 => {
                assert!(self.page == PageId::Discovery);
                assert_eq!(self.discovery.rows.len(), 8);
                for row in &self.discovery.rows {
                    assert!(!row.entries.is_empty(), "{} {:?}", row.name, row.note);
                }
                assert!(self.discovery.rows[0].entries[0].owned.is_some());
                assert!(self.discovery.rows[6].name.contains("The Last Tram"));
                let next = (self.discovery.hero_position(0).unwrap().1 + 1)
                    % self.discovery.rows[0].entries.len();
                self.advance(1, cx);
                assert_eq!(self.discovery.hero_position(0), Some((0, next)));
                self.discovery.editing = true;
            }
            53 => {
                self.set_genre(10, genre::Choice::Must, w, cx);
                self.discovery.controls.rating.set("7.5", cx);
                self.apply_filters(false, w, cx);
            }
            54 => {
                assert_eq!(self.discovery.rows.len(), 1);
                assert_eq!(
                    self.discovery.rows[0].entries.len(),
                    2,
                    "{:?}",
                    self.discovery.rows[0].note
                );
                self.spin(w, cx);
            }
            55 => {
                assert!(
                    self.page == PageId::Details && self.error.is_none(),
                    "{:?}",
                    self.error
                );
                let first = self.discovery.spun.unwrap();
                assert!(self.can_spin_again());
                self.spin(w, cx);
                assert_ne!(self.discovery.spun, Some(first));
            }
            56 => {
                assert!(
                    self.page == PageId::Details && self.error.is_none(),
                    "{:?}",
                    self.error
                );
                self.detail_back(w, cx);
            }
            57 => {
                assert!(self.page == PageId::Discovery);
                assert_eq!(self.discovery.applied.rating, Some(750));
                self.discovery_play((0, 0), w, cx);
            }
            58 => {
                assert!(
                    self.sources_open() && self.displayed_page() == PageId::Discovery,
                    "{:?}",
                    self.error
                );
                // Exercise HIK dismissal, as for Escape or a scrim click.
                self.shell.overlays().dismiss(w, cx);
            }
            59 => {
                assert!(self.page == PageId::Discovery);
                navigate(self, "library", cx);
            }
            60 => {
                assert!(self.page == PageId::Library);
            }
            69 => {
                navigate(self, "discovery", cx);
            }
            70 => {
                self.discovery.controls.reset(cx);
                self.apply_filters(false, w, cx);
            }
            71 => {
                assert_eq!(self.discovery.rows.len(), 8);
                self.change_shelf(1, cx);
                assert_eq!(self.discovery.deck.current, 1);
            }
            72 => {
                self.change_shelf(-1, cx);
                // A review tick can arrive before the forward slide finishes.
                // The deck ignores input during motion, so retry on the next tick.
                if self.discovery.deck.current == 1 {
                    return false;
                }
                assert_eq!(self.discovery.deck.current, 0);
                // Vertical pagination runs in the grid. Return to shelves for the next search.
                self.toggle_discovery_grid(w, cx);
                assert!(self.discovery.grid());
                w.focus(&self.discovery.search.focus_handle(cx), cx);
                self.discovery.search.update(cx, |s, cx| {
                    s.set_text("Continuity", cx);
                    cx.emit(TextInputChanged(s.text().to_owned()));
                });
            }
            73 => {
                if self.discovery.search_note == Some("Searching…") {
                    return false;
                }
                if self.discovery.query == "Continuity" {
                    let row = &self.discovery.rows[0];
                    assert_eq!(row.entries[0].item.credit.title, "Continuity 0");
                    if row.more {
                        let bottom = self.discovery.scroll.max_offset().y;
                        self.discovery
                            .scroll
                            .set_offset(gpui::point(px(0.), -bottom));
                        cx.notify();
                        return false;
                    }
                    assert_eq!(row.entries.len(), 61);
                    assert_eq!(row.entries[60].item.credit.title, "Continuity 60");
                    assert!(self.discovery.focus.len() < 61);
                    self.toggle_discovery_grid(w, cx);
                    self.discovery.search.update(cx, |s, cx| {
                        s.set_text("Glass", cx);
                        cx.emit(TextInputChanged(s.text().to_owned()));
                    });
                    return false;
                }
                assert_eq!(self.discovery.query, "Glass");
                assert!(!self.discovery.grid());
                assert_eq!(self.discovery.rows[0].entries.len(), 1);
                assert!(self.discovery.search.focus_handle(cx).is_focused(w));
                self.discovery.search.update(cx, |s, cx| {
                    s.set_text("NoSuchTitle", cx);
                    cx.emit(SearchSubmitted(s.text().to_owned()));
                });
            }
            74 => {
                if self.discovery.search_note == Some("Searching…") {
                    return false;
                }
                assert_eq!(self.discovery.search_note, Some("No matches"));
                assert_eq!(
                    self.discovery.rows[0].entries[0].item.credit.title,
                    "The Glass Harbour"
                );
                self.open_discovery_entry((0, 0), false, w, cx);
            }
            75 => {
                assert!(self.page == PageId::Details);
                assert!(self.rail_presence.is_rendered(w));
                navigate(self, "library", cx);
            }
            76 => {
                assert!(self.page == PageId::Library);
                assert!(!self.details.is_open());
            }
            77 => navigate(self, "discovery", cx),
            78 => {
                self.discovery.search.update(cx, |s, cx| s.set_text("", cx));
                self.set_machine_year(1997, w, cx);
            }
            79 => {
                let movies = &self.discovery.rows[0].entries;
                assert_eq!(movies.len(), 4);
                assert!(
                    movies
                        .iter()
                        .all(|e| !e.item.credit.tv && e.item.credit.date.starts_with("1997"))
                );
                assert_eq!(movies.iter().filter(|e| e.owned.is_some()).count(), 1);
                self.start_showdown(w, cx);
            }
            80 => {
                let first = self.discovery.showdown.as_ref().unwrap().visible()[0];
                self.select_discovery_card(first, w, cx);
                assert!(
                    !self
                        .discovery
                        .showdown
                        .as_ref()
                        .unwrap()
                        .visible()
                        .contains(&first)
                );
            }
            81 => {
                for _ in 0..2 {
                    let pick = self.discovery.showdown.as_ref().unwrap().visible()[0];
                    self.select_discovery_card(pick, w, cx);
                }
                assert_eq!(self.discovery.showdown.as_ref().unwrap().visible().len(), 1);
                assert!(self.page == PageId::Discovery && !self.reel.active());
            }
            82 => {
                self.leave_showdown(w, cx);
                self.toggle_machine(w, cx);
            }
            83 => {
                assert_eq!(self.discovery.rows.len(), ROWS.len());
                assert!(!self.discovery.machine.active());
            }
            _ => unreachable!(),
        }
        true
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn toolbar_opens_optional_seerr_connection(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|_, app| view.update(app, |v, cx| v.go(PageId::Library, cx)));
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    draw(cx);
    let tabs = cx.debug_bounds("destinations").unwrap();
    let point = tabs.center() - gpui::point(tabs.size.width * 0.125, px(0.));
    cx.simulate_click(point, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Discovery));
    let point = cx.debug_bounds("connect-discovery").unwrap().center();
    cx.simulate_click(point, Default::default());
    draw(cx);
    assert!(cx.debug_bounds("seerr-submit").is_some());
    assert!(view.read_with(cx, |v, cx| v.page == PageId::Discovery
        && v.settings.read(cx).is_open()
        && v.settings.read(cx).selected() == Some("connections")));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Discovery));
    cx.simulate_click(
        tabs.center() + gpui::point(tabs.size.width * 0.125, px(0.)),
        Default::default(),
    );
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Tickets));
    cx.simulate_click(
        tabs.center() + gpui::point(tabs.size.width * 0.38, px(0.)),
        Default::default(),
    );
    draw(cx);
    assert!(view.read_with(cx, |v, app| v.page == PageId::Player
        && v.discovery.nav.read(app).selected() == "player"
        && !v.shell.available(ShellAction::Sidebar, app)
        && !v.preferences.snapshot().sidebar_collapsed));
    let point = cx.debug_bounds("player-library").unwrap().center();
    cx.simulate_click(point, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, app| v.page == PageId::Library
        && v.discovery.nav.read(app).selected() == "library"
        && v.shell.available(ShellAction::Sidebar, app)));
}
