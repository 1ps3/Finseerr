//! Apply a single movie year over Discovery, preserving the user's normal range.
use super::*;
use gpui::Div;

pub(super) struct TimeMachine {
    stepper: Entity<HikStepper>,
    year: Option<u32>,
    previous: (String, u32, u32, Option<u32>),
}

impl TimeMachine {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Session>) -> Self {
        let last = crate::tickets::current_year()
            .unwrap_or(9998)
            .clamp(2001, 9998);
        let stepper = cx.new(|cx| {
            HikStepper::new(
                "machine-year",
                "Movie release year",
                StepperState::new(2001, 1888, last, 1),
                cx,
            )
        });
        cx.subscribe_in(&stepper, w, |v, _, e: &StepperChanged, w, cx| {
            if v.page == PageId::Discovery
                && v.discovery.machine.active()
                && !v.reel.active()
                && v.discovery.showdown.is_none()
            {
                v.set_machine_year(e.value as u32, w, cx);
            }
        })
        .detach();
        Self {
            stepper,
            year: None,
            previous: Default::default(),
        }
    }
    pub(super) fn active(&self) -> bool {
        self.year.is_some()
    }
    pub(super) fn constrain(&self, filters: &mut Filters) {
        if let Some(year) = self.year {
            filters.kind = "movie".into();
            filters.network = None;
            filters.from = year;
            filters.until = year;
        }
    }
    fn restore(&mut self, filters: &mut Filters) {
        if self.year.take().is_some() {
            (filters.kind, filters.from, filters.until, filters.network) =
                std::mem::take(&mut self.previous);
        }
    }
}
impl Session {
    pub(super) fn toggle_machine(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.close_filter_menu(w, cx);
        let d = &mut self.discovery;
        if d.machine.active() {
            d.machine.restore(&mut d.applied);
            d.controls.sync_scope(&d.applied, cx);
            w.focus(&self.shell.focus_handle(cx), cx);
            self.fetch_discovery(1, false, w, cx);
        } else {
            let initial = if d.applied.from > 0 && d.applied.from == d.applied.until {
                d.applied.from as i32
            } else {
                d.focused
                    .and_then(|p| d.entry(p))
                    .and_then(|entry| entry.item.credit.date.get(..4)?.parse::<i32>().ok())
                    .unwrap_or_else(|| d.machine.stepper.read(cx).value())
            };
            w.focus(&d.machine.stepper.focus_handle(cx), cx);
            self.set_machine_year(initial as u32, w, cx);
        }
    }
    pub(super) fn set_machine_year(&mut self, year: u32, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        let year = d.machine.stepper.update(cx, |s, cx| {
            s.set_value(year as i32, cx);
            s.value() as u32
        });
        if d.machine.year == Some(year) {
            return;
        }
        if !d.machine.active() {
            d.machine.previous = (
                d.applied.kind.clone(),
                d.applied.from,
                d.applied.until,
                d.applied.network,
            );
        }
        d.machine.year = Some(year);
        d.machine.constrain(&mut d.applied);
        d.controls.sync_scope(&d.applied, cx);
        self.fetch_discovery(1, false, w, cx);
    }
    fn machine_reel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let d = &self.discovery;
        let Some(year) = d.machine.year else { return };
        if self.page != PageId::Discovery
            || !d.loading.is_empty()
            || d.search_note.is_some()
            || self.reel.active()
        {
            return;
        }
        let ids = data::candidates(&d.rows, &d.applied, None)
            .into_iter()
            .filter_map(|pos| d.entry(pos).map(|e| e.item.credit.tmdb))
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return;
        }
        self.close_filter_menu(w, cx);
        self.start_year_reel(year, ids, w, cx);
    }
    pub(super) fn machine_toolbar(&self, t: &HikTheme, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let enabled = d.loading.is_empty()
            && d.search_note.is_none()
            && d.rows.first().is_some_and(|r| !r.entries.is_empty());
        let title = div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .text_color(t.text_primary)
            .child("Time Machine");
        let reel = HikButton::new("watch-year-reel", "Watch trailers")
            .variant(ButtonVariant::PrimaryCta)
            .disabled(!enabled)
            .on_click(cx.listener(|v, _, w, cx| v.machine_reel(w, cx)));
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .debug_selector(|| "time-machine-controls".into())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .when(d.width >= 475., |el| el.child(title))
                    .child(d.machine.stepper.clone()),
            )
            .child(
                div().flex().items_center().gap(px(8.)).child(reel).child(
                    ui::icon(
                        "leave-machine",
                        "Exit Time Machine",
                        include_bytes!("../../../artwork/phosphor/x.svg"),
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.toggle_machine(w, cx))),
                ),
            )
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use serde_json::json;

    #[gpui::test]
    fn unavailable_reel_returns_to_the_same_discovery_grid(cx: &mut gpui::TestAppContext) {
        // The populated fixture's loopback catalogue stops after login.
        let (view, cx) = super::super::tests::populated(cx);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                let d = &mut v.discovery;
                d.machine.year = Some(2026);
                d.machine.stepper.update(cx, |s, cx| s.set_value(2026, cx));
                d.machine.constrain(&mut d.applied);
                d.rows.truncate(1);
                d.rows[0].entries.truncate(1);
                cx.notify();
            });
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|w, app| w.draw(app).clear(app));
        };
        draw(cx);
        let watch = cx.debug_bounds("watch-year-reel").unwrap().center();
        cx.simulate_click(watch, Default::default());
        draw(cx);
        let frame = cx.debug_bounds("time-machine-reel").unwrap();
        assert!(frame.size.width > px(200.) && frame.size.height > px(150.));
        assert!(cx.debug_bounds("reel-retry").is_some());
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("watch-year-reel").is_some());
        view.read_with(cx, |v, _| {
            assert!(v.page == PageId::Discovery && !v.reel.active());
            assert_eq!(v.discovery.machine.year, Some(2026));
            assert_eq!(v.discovery.rows[0].entries[0].key(), (1, false));
        });
    }

    #[gpui::test]
    fn exact_year_is_movie_only_restores_prior_scope_and_never_autoplays(
        cx: &mut gpui::TestAppContext,
    ) {
        let (url, requests) = crate::seerr::tests::mock(vec![
            (200, "", json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (
                200,
                "",
                json!({"page":1,"totalPages":1,"results":[
                    {"mediaType":"movie","id":8,"title":"Right year","releaseDate":"1997-11-11","voteAverage":8.5},
                    {"mediaType":"movie","id":9,"title":"Wrong year","releaseDate":"1998-01-01","voteAverage":8.5},
                    {"mediaType":"movie","id":10,"title":"Below rating","releaseDate":"1997-06-25","voteAverage":7.5}
                ]}),
            ),
            (200, "", json!({"page":1,"totalPages":1,"results":[]})),
            (200, "", json!({"page":1,"totalPages":1,"results":[]})),
        ]);
        let mut conn = crate::catalog::Connection::sample();
        conn.client = crate::seerr::Seerr::login(&url, "test", "test", false).unwrap();
        let (view, cx) = crate::tests::setup(cx);
        let prior = Filters {
            kind: "tv".into(),
            rating: Some(750),
            from: 1990,
            until: 2000,
            ..Default::default()
        };
        cx.simulate_resize(WindowSpec::DESKTOP_MIN_SIZE);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.catalog.connections.push(conn);
                v.go(PageId::Discovery, cx);
                v.discovery.applied = prior.clone();
                v.discovery
                    .machine
                    .stepper
                    .update(cx, |s, cx| s.set_value(1997, cx));
                v.toggle_machine(w, cx);
            })
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|w, app| w.draw(app).clear(app));
        };
        draw(cx);
        draw(cx);
        view.read_with(cx, |v, _| {
            let d = &v.discovery;
            assert_eq!(
                d.rows[0].entries.iter().map(Entry::key).collect::<Vec<_>>(),
                vec![(8, false)]
            );
            assert_eq!(d.applied.kind, "movie");
            assert!(!v.reel.active());
        });
        let controls = cx.debug_bounds("time-machine-controls").unwrap();
        assert!(cx.debug_bounds("watch-year-reel").unwrap().right() <= controls.right());
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.set_machine_year(1998, w, cx);
            })
        });
        draw(cx);
        assert!(view.read_with(cx, |v, _| v.discovery.rows[0].entries.is_empty()));
        let exit = cx.debug_bounds("leave-machine").unwrap().center();
        cx.simulate_click(exit, Default::default());
        draw(cx);
        view.read_with(cx, |v, _| {
            assert!(v.discovery.applied == prior);
            assert!(!v.discovery.machine.active() && !v.reel.active());
        });
        let requests = requests.join().unwrap();
        for (i, year) in [(3, 1997), (4, 1998)] {
            let path = &requests[i].0;
            assert!(path.contains("/discover/movies?"));
            assert!(path.contains(&format!("primaryReleaseDateGte={year}-01-01")));
            assert!(path.contains(&format!("primaryReleaseDateLte={year}-12-31")));
        }
        assert!(requests[5].0.contains("/discover/tv?"));
    }
}
