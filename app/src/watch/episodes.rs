//! Episode transitions stay on the same Jellyfin account. An ambiguous source
//! always returns to the picker instead of switching editions silently.
use super::*;
#[derive(Default)]
pub(super) struct Episodes {
    pub(super) from_series: bool,
    next: Option<Movie>,
    segments: Vec<jellyfin::Segment>,
    pub(super) deadline: Option<Instant>,
}

impl Episodes {
    pub(super) fn counting_down(&self) -> bool {
        self.deadline.is_some()
    }
}

fn is_intro_chapter(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "intro"
            | "opening"
            | "opening credits"
            | "opening theme"
            | "title sequence"
            | "theme"
            | "theme song"
            | "op"
            | "recap"
            | "previously on"
    ) || lower.starts_with("intro ")
        || lower.starts_with("opening ")
        || lower.ends_with(" intro")
        || lower.ends_with(" opening")
}

fn is_credits_chapter(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "credits"
            | "end credits"
            | "closing credits"
            | "closing"
            | "outro"
            | "ending"
            | "ed"
            | "next episode"
    ) || lower.starts_with("credits ")
        || lower.starts_with("end credits")
        || lower.starts_with("outro ")
        || lower.ends_with(" credits")
        || lower.ends_with(" outro")
}

/// Derive Intro / Credits skip segments from episode chapter names when the
/// server has no Jellyfin MediaSegments plugin data.
pub(super) fn segments_from_chapters(
    chapters: &[(f64, String)],
    duration: f64,
) -> Vec<jellyfin::Segment> {
    if chapters.is_empty() || !duration.is_finite() || duration <= 0. {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, (start, name)) in chapters.iter().enumerate() {
        if !start.is_finite() || *start < 0. || *start >= duration {
            continue;
        }
        let end = chapters
            .get(idx + 1)
            .map(|(next, _)| *next)
            .unwrap_or(duration)
            .min(duration);
        let len = end - *start;
        if len < 5. {
            continue;
        }
        if is_intro_chapter(name) && *start <= duration * 0.45 && len <= 300. {
            out.push(jellyfin::Segment {
                credits: false,
                start: *start,
                end,
            });
        } else if is_credits_chapter(name) && *start >= duration * 0.55 {
            out.push(jellyfin::Segment {
                credits: true,
                start: *start,
                end,
            });
        }
    }
    out
}

fn following(server: &Server, current: &Movie) -> Option<Movie> {
    let series = current.series_id.as_deref()?;
    let number = current.season_number?;
    let mut seasons = server.seasons(series).ok()?;
    seasons.sort_by_key(|s| s.number);
    let season = seasons.iter().find(|s| s.number == number)?;
    let episodes = server.episodes(series, &season.id).ok()?;
    let i = episodes.iter().position(|e| e.id == current.id)?;
    if let Some(next) = episodes.get(i + 1) {
        return Some(next.clone());
    }
    if number == 0 {
        return None;
    }
    let season = seasons.iter().find(|s| s.number > number)?;
    server.episodes(series, &season.id).ok()?.into_iter().next()
}
fn seconds_left(deadline: Instant, now: Instant) -> u64 {
    deadline.saturating_duration_since(now).as_secs_f64().ceil() as u64
}
impl Session {
    pub(crate) fn cancel_countdown(&mut self) {
        if self.watch.episodes.deadline.take().is_some() {
            self.watch.episodes.next = None;
        }
    }
    pub(crate) fn came_from_series(&self) -> bool {
        self.watch.episodes.from_series
    }
    pub(super) fn start_episode(
        &mut self,
        server: &Server,
        movie: &Movie,
        from_series: bool,
        cx: &mut Context<Self>,
    ) {
        let id = self.watch.screening_id;
        self.watch.episodes.from_series = from_series
            && self.tv.active_series_id() == movie.series_id.as_deref()
            && self.tv.active_account() == Some(server.id.as_str());
        self.watch.episodes.next = self.tv.next(&server.id, &movie.id);
        self.watch.episodes.segments = segments_from_chapters(&movie.chapters, movie.duration);
        let source = server.clone();
        let item = movie.id.clone();
        let worker = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let segments = worker
                .spawn(async move { source.segments(&item).unwrap_or_default() })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if v.watch.screening_id == id && !segments.is_empty() {
                    v.watch.episodes.segments = segments;
                    cx.notify();
                }
            });
        })
        .detach();
        if self.watch.episodes.next.is_none()
            && self.preferences.snapshot().next_episode_seconds > 0
        {
            let worker = cx.background_executor().clone();
            let source = server.clone();
            let current = movie.clone();
            cx.spawn(async move |weak, cx| {
                let next = worker
                    .spawn(async move { following(&source, &current) })
                    .await;
                let _ = weak.update(cx, |v, _| {
                    if v.watch.screening_id == id {
                        v.watch.episodes.next = next;
                    }
                });
            })
            .detach();
        }
    }
    pub(super) fn segment_button(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        let watch = &self.watch;
        if !watch.can_seek() {
            return None;
        }
        let t = watch.state.position;
        let s = watch
            .episodes
            .segments
            .iter()
            .find(|s| s.start >= 0. && s.start <= t && t < s.end && s.end.is_finite())?;
        let end = s.end.min(watch.state.duration);
        Some(
            div()
                .absolute()
                .right(px(16.))
                .bottom(px(if self.shell.is_compact() { 55. } else { 92. }))
                .child(
                    HikButton::new(
                        "skip-segment",
                        if s.credits {
                            "Skip credits"
                        } else {
                            "Skip intro"
                        },
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.seek_player_or_trailer(end, cx);
                        cx.notify();
                    })),
                ),
        )
    }
    pub(super) fn start_countdown(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.watch_together_active() {
            return false;
        }
        if self.watch.episodes.counting_down() {
            return true;
        }
        let secs = self.preferences.snapshot().next_episode_seconds;
        if secs == 0
            || self.watch.episodes.next.is_none()
            || self.sleep_timer_active()
            || self.shell.overlays().has_modal(cx)
            || !w.is_visible()
        {
            return false;
        }
        self.media.cancel_quality_switch();
        let end = Instant::now() + Duration::from_secs(secs.into());
        self.watch.episodes.deadline = Some(end);
        let generation = self.watch.screening_id;
        let timer = cx.background_executor().clone();
        cx.spawn_in(w, async move |weak, cx| {
            loop {
                timer.timer(Duration::from_secs(1)).await;
                let run = cx.update(|w, cx| {
                    weak.update(cx, |v, cx| {
                        if generation != v.watch.screening_id
                            || !v.showing_player()
                            || v.watch.episodes.deadline != Some(end)
                        {
                            if generation == v.watch.screening_id
                                && v.watch.episodes.deadline == Some(end)
                            {
                                v.finish_ended_playback(w, cx);
                            }
                            return false;
                        }
                        if !w.is_visible() || v.shell.overlays().has_modal(cx) {
                            v.finish_ended_playback(w, cx);
                            return false;
                        }
                        if Instant::now() >= end {
                            v.play_following(w, cx);
                            return false;
                        }
                        cx.notify();
                        true
                    })
                });
                if !matches!(run, Ok(Ok(true))) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        true
    }
    fn play_following(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.watch.episodes.next.take() else {
            return;
        };
        let was_fullscreen = crate::platform::fullscreen(w);
        let account =
            self.watch.identity.as_ref().and_then(|(server, _)| {
                self.library.servers().iter().position(|s| s.id == *server)
            });
        let single = next.sources.len() == 1;
        if self.came_from_series() {
            self.restore_player_origin(cx);
            self.stop_playback(w, cx);
            self.go(PageId::Series, cx);
        } else {
            self.restore_player_origin(cx);
            self.stop_playback(w, cx);
            self.go(PageId::Library, cx);
        }
        let Some(server) = account else {
            if was_fullscreen && crate::platform::fullscreen(w) {
                crate::platform::toggle_fullscreen(w);
            }
            return;
        };
        let index = self.insert_episode(server, next, cx);
        self.show_sources(index, w, cx);
        if single
            && self.sources_open()
            && let Some((source, _, _)) = self.library.source(0, 0)
            && source.id == self.library.servers()[server].id
        {
            self.choose_source(0, 0, w, cx);
        } else if was_fullscreen && crate::platform::fullscreen(w) {
            crate::platform::toggle_fullscreen(w);
        }
    }
    pub(super) fn countdown_panel(
        &self,
        w: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let remaining = seconds_left(self.watch.episodes.deadline?, Instant::now());
        let next = self.watch.episodes.next.as_ref()?;
        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers
            && !next.played
            && next.resume <= 0.0;
        let label = match (next.season_number, next.episode_number, hide_spoilers) {
            (Some(s), Some(e), true) => format!("S{s} E{e}"),
            (Some(s), Some(e), false) => format!("S{s} E{e} · {}", next.title),
            (_, _, true) => "Next episode".into(),
            (_, _, false) => next.title.clone(),
        };
        let t = HikUiState::window_snapshot(w, cx).theme;
        Some(
            div()
                .id("next-episode-panel")
                .track_focus(&self.watch.area)
                .size_full()
                .flex()
                .flex_col()
                .gap(px(12.))
                .justify_center()
                .items_center()
                .bg(t.bg_canvas)
                .text_color(t.text_primary)
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(t.text_secondary)
                        .child(format!("Next episode in {remaining} s")),
                )
                .child(
                    div()
                        .max_w(gpui::relative(0.85))
                        .truncate()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(
                            HikButton::new("cancel-next", "Cancel").on_click(
                                cx.listener(|v, _, w, cx| v.finish_ended_playback(w, cx)),
                            ),
                        )
                        .child(
                            HikButton::new("play-next", "Play now")
                                .on_click(cx.listener(|v, _, w, cx| v.play_following(w, cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}
#[test]
fn countdown_rounds_up_and_cannot_underflow() {
    let now = Instant::now();
    let end = now + Duration::from_secs(10);
    assert_eq!(seconds_left(end, now + Duration::from_millis(50)), 10);
    assert_eq!(seconds_left(end, end + Duration::from_secs(1)), 0);
}

#[test]
#[ignore = "requires the loopback Jellyfin TV fixture and bundled libmpv"]
fn native_episode_resume_segments_and_next() {
    let server = Server::login("http://127.0.0.1:18954/tv", "test", "test").unwrap();
    let all = server.library_titles(0, "", "all").unwrap();
    assert!(all.iter().any(|m| !m.is_series()));
    assert!(all.iter().any(|m| m.is_series()));
    let tv = server.library_titles(0, "", "tv").unwrap();
    assert_eq!(tv.len(), 1);
    assert!(tv[0].is_series());
    let resume = server.resume_movies().unwrap();
    let current = resume.iter().find(|m| m.is_episode()).unwrap();
    assert_eq!(current.resume, 14.);
    let second = following(&server, current).unwrap();
    assert_eq!(second.episode_number, Some(2));
    assert!(following(&server, &second).is_none());
    let segments = server.segments(&second.id).unwrap();
    assert!(segments.iter().any(|s| !s.credits && s.end == 6.));
    assert!(segments.iter().any(|s| s.credits && s.start == 50.));
    let stream = server.stream(current, &current.sources[0]).unwrap();
    let player = Player::open(stream.url, stream.authorization, current.resume);
    let start = Instant::now();
    loop {
        let s = player.poll();
        if s.frame.is_some() && s.position >= current.resume {
            break;
        }
        assert!(
            s.error.is_none() && !s.ended && start.elapsed() < Duration::from_secs(10),
            "Episode resume failed {:?}",
            s.error
        );
        thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod chapter_fallback_tests {
    use super::*;

    #[test]
    fn chapter_names_infer_intro_and_credits_segments() {
        let chapters = vec![
            (0., "Cold Open".into()),
            (95., "Opening Credits".into()),
            (170., "Act I".into()),
            (2450., "End Credits".into()),
        ];
        let segs = segments_from_chapters(&chapters, 2580.);
        assert_eq!(segs.len(), 2);
        assert!(!segs[0].credits && segs[0].start == 95. && segs[0].end == 170.);
        assert!(segs[1].credits && segs[1].start == 2450. && segs[1].end == 2580.);
    }

    #[gpui::test]
    fn compact_countdown_is_idempotent_and_render_does_not_restart_monitor(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let next_episode = Movie::parse(
            &serde_json::json!({
                "Id": "ep-2",
                "Type": "Episode",
                "Name": "Episode 2",
                "SeriesId": "series-1",
                "ParentIndexNumber": 1,
                "IndexNumber": 2,
            }),
            "test",
        )
        .unwrap();

        let first_deadline = cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(v.showing_player());
                v.watch.state.ended = true;
                v.watch.monitor_running = false;
                v.watch.episodes.next = Some(next_episode);
                v.media.switching_quality = true;
                let prev_switch_gen = v.media.switch_generation;

                assert!(v.start_countdown(w, cx));
                let deadline = v.watch.episodes.deadline.expect("countdown started");
                // Countdown entry must cancel any in-flight quality switch.
                assert!(!v.media.switching_quality);
                assert_ne!(v.media.switch_generation, prev_switch_gen);
                // Ended / counting-down playback must NOT request a Compact monitor restart,
                // even while the playback engine is still present.
                assert!(!v.watch.needs_monitor());
                assert!(Playback::should_monitor_state(
                    true, false, false, false, false, false
                ));
                assert!(!Playback::should_monitor_state(
                    true, false, true, false, false, false
                ));
                assert!(!Playback::should_monitor_state(
                    true, false, false, false, true, false
                ));
                assert!(!Playback::should_monitor_state(
                    true, false, false, true, false, false
                ));
                assert!(!Playback::should_monitor_state(
                    true, false, false, false, false, true
                ));

                // Second call to start_countdown must be idempotent and keep the original deadline.
                assert!(v.start_countdown(w, cx));
                assert_eq!(v.watch.episodes.deadline, Some(deadline));
                deadline
            })
        });

        // Rendering in Compact mode must not restart the monitor or reset the deadline.
        cx.update(|w, app| w.draw(app).clear(app));
        cx.update(|_, app| {
            let v = view.read(app);
            assert_eq!(v.watch.episodes.deadline, Some(first_deadline));
            assert!(!v.watch.monitor_running);
            assert!(!v.watch.needs_monitor());
        });
    }
}
