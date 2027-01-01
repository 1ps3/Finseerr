use super::*;
use gpui::{DispatchPhase, MouseMoveEvent, Role, canvas};

pub(super) const HEADING: &str = "Preparing your movie";
pub(super) const REVEAL_DURATION: Duration = Duration::from_secs(3);
pub(super) const NOTICE_DURATION: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Preparation {
    pub(super) requested_trailers: usize,
    pub(super) trailer_index: usize,
    pub(super) reveal_until: Option<Instant>,
    pub(super) hovered: [bool; 2],
    pub(super) feature_ready_seen: bool,
}

impl Preparation {
    pub(super) fn begin_finding(&mut self, requested: usize) {
        self.requested_trailers = requested;
        self.trailer_index = 0;
        self.reveal_until = None;
        self.hovered = [false; 2];
        self.feature_ready_seen = false;
    }

    pub(super) fn advance_trailer(&mut self) {
        self.trailer_index += 1;
        self.hovered = [false; 2];
    }

    pub(super) fn clear_hover(&mut self) {
        self.hovered = [false; 2];
    }

    pub(super) fn is_hovered(&self) -> bool {
        self.hovered.iter().any(|&over| over)
    }

    /// Reveal the detailed status and controls for the inactivity window.
    /// Returns `true` if they were previously hidden.
    pub(super) fn reveal(&mut self, now: Instant) -> bool {
        let was_hidden = !self.is_hovered() && self.reveal_until.is_none_or(|until| now >= until);
        self.reveal_until = Some(now + REVEAL_DURATION);
        was_hidden
    }

    pub(super) fn set_hovered(&mut self, slot: usize, over: bool, now: Instant) -> bool {
        let was_any = self.is_hovered();
        if let Some(entry) = self.hovered.get_mut(slot) {
            *entry = over;
        }
        let now_any = self.is_hovered();
        if was_any && !now_any {
            self.reveal_until = Some(now + REVEAL_DURATION);
        }
        was_any != now_any
    }

    pub(super) fn is_revealed(
        &self,
        now: Instant,
        focus_ring_visible: bool,
        child_focused: bool,
    ) -> bool {
        self.is_hovered()
            || focus_ring_visible
            || child_focused
            || self.reveal_until.is_some_and(|until| now < until)
    }

    /// Clear expired mouse-reveal state. Returns `true` when the view should repaint.
    pub(super) fn expire(&mut self, now: Instant) -> bool {
        if !self.is_hovered()
            && let Some(until) = self.reveal_until
            && now >= until
        {
            self.reveal_until = None;
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn status(
        &self,
        phase: &Phase,
        queued_trailers: usize,
        queue_finished: bool,
        trailer_name: &str,
        movie_title: &str,
        feature_ready: bool,
        state: &Snapshot,
    ) -> String {
        let (buffering, paused) = (state.buffering, state.paused);
        match phase {
            Phase::Finding => {
                let base = match (self.requested_trailers, queued_trailers) {
                    (0, _) => "Finding theatrical trailers".to_string(),
                    (1, 0) => "Finding 1 theatrical trailer".to_string(),
                    (n, 0) => format!("Finding up to {n} theatrical trailers"),
                    (n, loaded) => format!("Pre-loading trailers ({loaded} of {n} ready)"),
                };
                if feature_ready {
                    format!("{base} · Movie ready")
                } else {
                    format!("{base}…")
                }
            }
            Phase::Preview => {
                let total = self.trailer_index + queued_trailers;
                let current = self.trailer_index.max(1).min(total.max(1));
                let title = trailer_name.trim();
                if !queue_finished && self.requested_trailers > total {
                    if !title.is_empty() {
                        format!(
                            "Opening trailer {current} of up to {}: {title}",
                            self.requested_trailers
                        )
                    } else {
                        format!(
                            "Opening trailer {current} of up to {}…",
                            self.requested_trailers
                        )
                    }
                } else if total > 0 {
                    let loaded = if total == 1 {
                        "1 trailer loaded".to_string()
                    } else {
                        format!("{total} trailers loaded")
                    };
                    if !title.is_empty() {
                        if total > 1 {
                            format!("{loaded} · Opening {current} of {total}: {title}")
                        } else {
                            format!("{loaded} · Opening {title}")
                        }
                    } else if total > 1 {
                        format!("{loaded} · Opening trailer {current} of {total}…")
                    } else {
                        format!("{loaded} · Opening trailer…")
                    }
                } else if !title.is_empty() {
                    format!("Opening trailer: {title}")
                } else {
                    "Opening trailer…".into()
                }
            }
            Phase::Opening => {
                let title = movie_title.trim();
                if !title.is_empty() {
                    format!("Loading {title}…")
                } else {
                    "Loading movie…".into()
                }
            }
            Phase::Feature => {
                let title = movie_title.trim();
                if paused {
                    if !title.is_empty() {
                        format!("Paused · Loading {title}")
                    } else {
                        "Paused · Loading movie".into()
                    }
                } else if buffering {
                    if !title.is_empty() {
                        format!("Buffering {title}…")
                    } else {
                        "Buffering movie…".into()
                    }
                } else if !title.is_empty() {
                    format!("Loading {title}…")
                } else {
                    "Loading movie…".into()
                }
            }
        }
    }
}

pub(super) fn notice_visible(created: Instant, image_ready: bool, now: Instant) -> bool {
    !image_ready || now.saturating_duration_since(created) < NOTICE_DURATION
}

impl Screening {
    pub(in crate::watch) fn reveal_preparation(&mut self) -> bool {
        self.prep.reveal(Instant::now())
    }

    pub(super) fn set_preparation_hovered(
        &mut self,
        slot: usize,
        over: bool,
        cx: &mut Context<Session>,
    ) {
        if self.prep.set_hovered(slot, over, Instant::now()) {
            cx.notify();
        }
    }

    pub(super) fn tick_preparation(
        &mut self,
        image_ready: bool,
        now: Instant,
        cx: &mut Context<Session>,
    ) {
        let mut redraw = self.prep.expire(now);
        if image_ready && !self.prep.feature_ready_seen {
            self.prep.feature_ready_seen = true;
            if let Some((_, created)) = &mut self.notice {
                *created = now;
            }
            if self.phase == Phase::Finding {
                redraw = true;
            }
        }
        if image_ready
            && let Some((_, created)) = &self.notice
            && !notice_visible(*created, true, now)
        {
            self.notice = None;
            redraw = true;
        }
        if redraw {
            cx.notify();
        }
    }

    pub(super) fn preparation_revealed(&self, watch: &Playback, w: &Window, cx: &App) -> bool {
        let focus_ring = HikUiState::snapshot(cx).focus_ring_visible;
        let child_focused = watch.area.contains_focused(w, cx) && !watch.area.is_focused(w);
        self.prep
            .is_revealed(Instant::now(), focus_ring, child_focused)
    }

    pub(super) fn preparation_status(&self, watch: &Playback) -> String {
        self.prep.status(
            &self.phase,
            self.queue.loaded().saturating_sub(self.prep.trailer_index),
            self.queue.is_finished(),
            &self.name,
            &watch.title,
            watch.image.is_some(),
            &watch.state,
        )
    }
}

pub(super) fn quiet_preparation_center(status: Option<String>, compact: bool) -> Div {
    let mut stack = div()
        .id("preparing-movie-panel")
        .debug_selector(|| "preparing-movie-panel".into())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(if compact { 8. } else { 10. }))
        .px(px(20.))
        .max_w(px(560.))
        .child(
            div()
                .id("preparing-movie-label")
                .debug_selector(|| "preparing-movie-label".into())
                .role(Role::Status)
                .aria_label(HEADING)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    HikSpinner::new("preparing-movie", HEADING)
                        .size(if compact {
                            SpinnerSize::Regular
                        } else {
                            SpinnerSize::Large
                        })
                        .accent(true),
                ),
        );
    if let Some(detail) = status {
        stack = stack.child(
            div()
                .id("preparation-status")
                .debug_selector(|| "preparation-status".into())
                .role(Role::Status)
                .aria_label(detail.clone())
                .max_w_full()
                .truncate()
                .text_size(px(if compact { 12. } else { 13.5 }))
                .text_color(white().opacity(0.84))
                .child(detail),
        );
    }
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(stack)
}

pub(super) fn hover_guard(slot: usize, el: Div, cx: &Context<Session>) -> Div {
    let weak = cx.weak_entity();
    el.child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let weak = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let inside = bounds.contains(&event.position);
                        let _ = weak.update(cx, |v, cx| {
                            v.watch.screening.set_preparation_hovered(slot, inside, cx);
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0(),
    )
}

impl Session {
    pub(super) fn screening_error_banner(&self, cx: &Context<Self>) -> Option<Div> {
        let (note, created) = self.watch.screening.notice.as_ref()?;
        if !notice_visible(*created, self.watch.image.is_some(), Instant::now()) {
            return None;
        }
        let top = if self.error.is_some() { 116. } else { 56. };
        Some(
            div()
                .debug_selector(|| "screening-notice-wrap".into())
                .absolute()
                .top(px(top))
                .left(px(18.))
                .right(px(18.))
                .child(
                    HikBanner::new("screening-notice", note.clone())
                        .tone(BannerTone::Warn)
                        .action(
                            HikButton::new("dismiss-screening-notice", "Dismiss")
                                .small(true)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.watch.screening.notice = None;
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    pub(in crate::watch) fn preparation_overlay(
        &self,
        corner_radius: f32,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let compact = self.shell.is_compact();
        let watch = &self.watch;
        let s = &watch.screening;
        let revealed = s.preparation_revealed(watch, w, cx) || watch.state.paused;
        let status = revealed.then(|| s.preparation_status(watch));
        let inset = if compact { 10. } else { 18. };
        let mut layer = div()
            .absolute()
            .inset_0()
            .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
            .bg(black())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .text_color(white())
            .child(quiet_preparation_center(status, compact));
        if watch.state.paused {
            layer = layer.child(
                watch
                    .toggle_button("loading-play", cx)
                    .face(transport::primary(compact)),
            );
        }
        if revealed && !compact {
            layer = layer.child(hover_guard(
                1,
                div()
                    .absolute()
                    .top(px(15.))
                    .left(px(inset))
                    .right(px(inset))
                    .child(self.player_header(compact, cx)),
                cx,
            ));
        }
        if let Some(banner) = self.screening_error_banner(cx) {
            layer = layer.child(banner);
        }
        if compact && !crate::platform::fullscreen(w) {
            layer = layer.child(
                self.shell
                    .compact_drag_area()
                    .absolute()
                    .top_0()
                    .left(px(8.))
                    .right(px(186.))
                    .h(px(42.)),
            );
        }
        layer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, TestAppContext, VisualTestContext, point};

    #[test]
    fn status_reports_real_phase_and_trailer_counts() {
        let mut prep = Preparation::default();
        prep.begin_finding(3);
        assert_eq!(
            prep.status(
                &Phase::Finding,
                0,
                false,
                "",
                "Dune",
                false,
                &Snapshot {
                    buffering: true,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Finding up to 3 theatrical trailers…"
        );
        assert_eq!(
            prep.status(
                &Phase::Finding,
                0,
                false,
                "",
                "Dune",
                true,
                &Snapshot {
                    buffering: false,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Finding up to 3 theatrical trailers · Movie ready"
        );
        prep.begin_finding(1);
        assert_eq!(
            prep.status(
                &Phase::Finding,
                0,
                false,
                "",
                "Dune",
                false,
                &Snapshot {
                    buffering: true,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Finding 1 theatrical trailer…"
        );

        prep.begin_finding(5);
        prep.advance_trailer();
        assert_eq!(
            prep.status(
                &Phase::Preview,
                0,
                false,
                "Arrival",
                "Dune",
                true,
                &Snapshot {
                    buffering: false,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Opening trailer 1 of up to 5: Arrival"
        );

        prep.begin_finding(3);
        prep.advance_trailer();
        assert_eq!(
            prep.status(
                &Phase::Preview,
                2,
                true,
                "Arrival",
                "Dune",
                true,
                &Snapshot {
                    buffering: false,
                    paused: false,
                    ..Default::default()
                }
            ),
            "3 trailers loaded · Opening 1 of 3: Arrival"
        );
        prep.advance_trailer();
        assert_eq!(
            prep.status(
                &Phase::Preview,
                1,
                true,
                "Blade Runner",
                "Dune",
                true,
                &Snapshot {
                    buffering: false,
                    paused: false,
                    ..Default::default()
                }
            ),
            "3 trailers loaded · Opening 2 of 3: Blade Runner"
        );

        prep.begin_finding(1);
        prep.advance_trailer();
        assert_eq!(
            prep.status(
                &Phase::Preview,
                0,
                true,
                "Interstellar",
                "Dune",
                false,
                &Snapshot {
                    buffering: true,
                    paused: false,
                    ..Default::default()
                }
            ),
            "1 trailer loaded · Opening Interstellar"
        );

        assert_eq!(
            prep.status(
                &Phase::Opening,
                0,
                true,
                "",
                "Dune",
                false,
                &Snapshot {
                    buffering: true,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Loading Dune…"
        );
        assert_eq!(
            prep.status(
                &Phase::Feature,
                0,
                true,
                "",
                "Dune",
                false,
                &Snapshot {
                    buffering: true,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Buffering Dune…"
        );
        assert_eq!(
            prep.status(
                &Phase::Feature,
                0,
                true,
                "",
                "Dune",
                false,
                &Snapshot {
                    buffering: true,
                    paused: true,
                    ..Default::default()
                }
            ),
            "Paused · Loading Dune"
        );
        assert_eq!(
            prep.status(
                &Phase::Feature,
                0,
                true,
                "",
                "Dune",
                false,
                &Snapshot {
                    buffering: false,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Loading Dune…"
        );
        assert_eq!(
            prep.status(
                &Phase::Feature,
                0,
                true,
                "",
                "",
                false,
                &Snapshot {
                    buffering: false,
                    paused: false,
                    ..Default::default()
                }
            ),
            "Loading movie…"
        );
    }

    #[test]
    fn reveal_hover_and_inactivity_expiry_work() {
        let mut prep = Preparation::default();
        let t0 = Instant::now();
        assert!(!prep.is_revealed(t0, false, false));
        assert!(prep.is_revealed(t0, true, false));
        assert!(prep.is_revealed(t0, false, true));

        assert!(prep.reveal(t0));
        assert!(!prep.reveal(t0 + Duration::from_secs(1)));
        assert!(prep.is_revealed(t0 + Duration::from_secs(2), false, false));
        assert!(!prep.expire(t0 + Duration::from_secs(2)));

        // Hover prevents expiry while the pointer rests on a control.
        assert!(prep.set_hovered(0, true, t0 + Duration::from_secs(3)));
        assert!(!prep.expire(t0 + Duration::from_secs(10)));
        assert!(prep.is_revealed(t0 + Duration::from_secs(10), false, false));

        // Leaving hover starts a fresh inactivity countdown.
        let leave = t0 + Duration::from_secs(10);
        assert!(prep.set_hovered(0, false, leave));
        assert!(prep.is_revealed(leave + Duration::from_secs(2), false, false));
        assert!(prep.expire(leave + REVEAL_DURATION));
        assert!(!prep.is_revealed(leave + REVEAL_DURATION, false, false));
        assert!(!prep.expire(leave + REVEAL_DURATION + Duration::from_secs(1)));
    }

    #[test]
    fn trailer_error_notice_stays_visible_while_loading_and_expires_after_frame() {
        let t0 = Instant::now();
        assert!(notice_visible(t0, false, t0 + Duration::from_secs(30)));
        assert!(notice_visible(t0, true, t0 + Duration::from_secs(4)));
        assert!(!notice_visible(t0, true, t0 + NOTICE_DURATION));
    }

    struct OverlayHarness {
        session: Entity<Session>,
        feature_loading: bool,
    }

    impl Render for OverlayHarness {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let session = self.session.clone();
            let overlay = self.session.update(cx, |v, cx| {
                if self.feature_loading {
                    v.preparation_overlay(0., w, cx)
                } else {
                    v.programme_overlay(0., w, cx)
                }
            });
            div()
                .id("prep-harness")
                .relative()
                .size_full()
                .bg(black())
                .child(overlay)
                .on_mouse_move(move |event: &gpui::MouseMoveEvent, _, cx| {
                    session.update(cx, |v, cx| {
                        if v.watch.pointer.replace(event.position) == Some(event.position) {
                            return;
                        }
                        if v.watch.screening.reveal_preparation() {
                            cx.notify();
                        }
                    });
                })
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        feature_loading: bool,
    ) -> (
        Entity<Session>,
        Entity<OverlayHarness>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            hik_gpui::init(
                cx,
                hik_gpui::HikConfig {
                    reduced_motion: true,
                    ..Default::default()
                },
            )
        });
        let session = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = session.clone();
        let (view, vcx) = cx.add_window_view(move |w, cx| {
            let s = cx.new(|cx| Session::new(w, cx));
            cx.observe(&s, |_, _, cx| cx.notify()).detach();
            *slot.borrow_mut() = Some(s.clone());
            OverlayHarness {
                session: s,
                feature_loading,
            }
        });
        vcx.simulate_accessibility_activation();
        vcx.simulate_resize(gpui::size(px(960.), px(540.)));
        vcx.update(|w, app| w.draw(app).clear(app));
        let session = session.borrow().clone().unwrap();
        (session, view, vcx)
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn finding_starts_quiet_reveals_on_mouse_move_hides_on_inactivity_and_allows_skip(
        cx: &mut TestAppContext,
    ) {
        let (session, _host, vcx) = harness(cx, false);
        let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.watch.title = "The Last Tram".into();
                v.watch.screening.phase = Phase::Finding;
                v.watch.screening.prep.begin_finding(3);
                // Even if watch.show() ran on playback start, preparation begins quiet.
                v.watch.show();
                cx.notify();
            });
        });
        draw(vcx);

        // Quiet at rest: centered "Preparing your movie", no status or skip chrome yet.
        let panel = vcx.debug_bounds("preparing-movie-panel").unwrap();
        assert!((panel.center().x - px(480.)).abs() < px(2.));
        assert!((panel.center().y - px(270.)).abs() < px(2.));
        assert!(vcx.debug_bounds("preparation-status").is_none());
        assert!(vcx.debug_bounds("skip-feature").is_none());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains(HEADING));
            assert!(!tree.contains("Finding up to 3 theatrical trailers"));
        });

        // Mouse movement reveals actual status/count and skip controls.
        vcx.simulate_mouse_move(point(px(200.), px(200.)), None, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_some());
        assert!(vcx.debug_bounds("skip-feature").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Finding up to 3 theatrical trailers…"));
            assert!(tree.contains("Skip to feature"));
        });

        // Inactivity hides status and skip controls while lookup is still pending.
        let (pending, _producer) = trailers::Queue::pending();
        vcx.update(|w, app| {
            session.update(app, |v, cx| {
                v.watch.screening.queue = pending;
                v.watch.screening.prep.reveal_until = Some(Instant::now() - Duration::from_secs(1));
                v.watch.advance_programme(w, cx);
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_none());
        assert!(vcx.debug_bounds("skip-feature").is_none());

        // Keyboard focus (Tab) reveals skip controls and allows skipping to Opening.
        vcx.update(|_, app| HikUiState::set_focus_ring_visible(app, true));
        draw(vcx);
        let skip = vcx.debug_bounds("skip-feature").unwrap().center();
        vcx.simulate_click(skip, Default::default());
        draw(vcx);
        vcx.update(|_, app| {
            let v = session.read(app);
            assert!(v.watch.screening.phase == Phase::Opening);
            assert!(v.watch.screening.cancel.load(Ordering::Acquire));
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn preview_loading_reveals_loaded_trailer_count_and_preserves_errors(cx: &mut TestAppContext) {
        let (session, _host, vcx) = harness(cx, false);
        let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.watch.title = "The Last Tram".into();
                v.watch.screening.phase = Phase::Preview;
                v.watch.screening.name = "Arrival".into();
                v.watch.screening.queue = trailers::Queue::fixture([
                    Ok(trailers::Trailer::fixture("Arrival")),
                    Ok(trailers::Trailer::fixture("Second")),
                ]);
                let _ = v.watch.screening.queue.next();
                v.watch.screening.prep.begin_finding(2);
                v.watch.screening.prep.advance_trailer();
                cx.notify();
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_none());

        vcx.simulate_mouse_move(point(px(120.), px(120.)), None, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("skip-trailer").is_some());
        assert!(vcx.debug_bounds("skip-feature").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("2 trailers loaded · Opening 1 of 2: Arrival"));
            assert!(tree.contains("Skip trailer"));
            assert!(tree.contains("Skip to feature"));
        });

        // A trailer lookup error stays visible and dismissible even while quiet in Opening.
        vcx.update(|w, app| {
            session.update(app, |v, cx| {
                v.watch.screening.prep.reveal_until = None;
                v.watch.screening.phase = Phase::Finding;
                v.watch.screening.queue = trailers::Queue::fixture([Err(
                    "No original theatrical date for the selected region.".into(),
                )]);
                v.watch.advance_programme(w, cx);
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_none());
        assert!(vcx.debug_bounds("screening-notice-wrap").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains(HEADING));
            assert!(tree.contains("No original theatrical date for the selected region."));
            assert!(tree.contains("Dismiss"));
        });

        let dismiss = vcx
            .debug_bounds("dismiss-screening-notice")
            .unwrap()
            .center();
        vcx.simulate_click(dismiss, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("screening-notice-wrap").is_none());
        assert!(session.read_with(vcx, |v, _| v.watch.screening.notice.is_none()));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn feature_loading_starts_quiet_reveals_status_and_hides_after_inactivity(
        cx: &mut TestAppContext,
    ) {
        let (session, _host, vcx) = harness(cx, true);
        let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.watch.title = "The Last Tram".into();
                v.watch.state.buffering = true;
                v.watch.show();
                cx.notify();
            });
        });
        draw(vcx);

        assert!(vcx.debug_bounds("preparing-movie-panel").is_some());
        assert!(vcx.debug_bounds("preparation-status").is_none());
        assert!(vcx.debug_bounds("end").is_none());

        vcx.simulate_mouse_move(point(px(300.), px(240.)), None, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_some());
        assert!(vcx.debug_bounds("end").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Buffering The Last Tram…"));
            assert!(tree.contains("Back to library"));
        });

        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.watch.screening.prep.reveal_until = Some(Instant::now() - Duration::from_secs(1));
                let state = Snapshot {
                    buffering: true,
                    ..Default::default()
                };
                v.watch.intermission_tick(&state, cx);
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_none());
        assert!(vcx.debug_bounds("end").is_none());
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn opening_loading_and_compact_keep_skip_intro_and_hover_accessible(cx: &mut TestAppContext) {
        let (session, _host, vcx) = harness(cx, false);
        let draw = |vcx: &mut VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));

        vcx.simulate_resize(COMPACT_SIZE);
        vcx.update(|_, app| {
            session.update(app, |v, cx| {
                v.watch.title = "The Last Tram".into();
                v.watch.screening.phase = Phase::Opening;
                v.watch.screening.options.fade = true;
                cx.notify();
            });
        });
        draw(vcx);

        let panel = vcx.debug_bounds("preparing-movie-panel").unwrap();
        assert!((panel.center().x - COMPACT_SIZE.width / 2.).abs() < px(2.));
        assert!((panel.center().y - COMPACT_SIZE.height / 2.).abs() < px(2.));
        assert!(vcx.debug_bounds("preparation-status").is_none());
        assert!(vcx.debug_bounds("skip-intro").is_none());

        vcx.simulate_mouse_move(point(px(120.), px(120.)), None, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("preparation-status").is_some());
        let skip_bounds = vcx.debug_bounds("skip-intro").unwrap();
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Loading The Last Tram…"));
            assert!(tree.contains("Skip intro"));
        });

        // Hovering skip controls prevents inactivity from hiding them mid-interaction.
        vcx.simulate_mouse_move(skip_bounds.center(), None, Default::default());
        draw(vcx);
        vcx.update(|w, app| {
            session.update(app, |v, cx| {
                v.watch.screening.prep.reveal_until =
                    Some(Instant::now() - Duration::from_secs(10));
                v.watch.advance_programme(w, cx);
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("skip-intro").is_some());

        vcx.simulate_click(skip_bounds.center(), Default::default());
        draw(vcx);
        vcx.update(|_, app| {
            let v = session.read(app);
            assert!(!v.watch.screening.pre_show());
            assert!(!v.watch.screening.prep.is_hovered());
        });
    }
}
