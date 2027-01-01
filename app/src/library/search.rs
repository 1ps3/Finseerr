//! Stage live Jellyfin searches separately from the grid that is still on screen.
//! Dropping the foreground task cancels the debounce and prevents any later
//! batch from starting. A blocking HTTP call already in progress may finish.
use super::*;

#[derive(Default)]
pub(super) struct Lookup {
    pending: Option<(u64, gpui::Task<()>)>,
    missed: bool,
    // Hold only the original feed, without a second copy of the poster cache.
    original: Option<Results>,
}

#[derive(Default)]
struct Results {
    feed: FeedState,
    titles: Vec<Title>,
    selected: usize,
    offset: Point<Pixels>,
}

impl Lookup {
    pub(super) fn interrupted(&self, epoch: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(started, _)| *started != epoch)
    }

    pub(super) fn update_resume(&mut self, account: usize, movie: &Movie) {
        if let Some(original) = &mut self.original
            && let Some(&index) = original.feed.title_by_key.get(&title_key(movie))
            && let Some((_, copy)) = original.titles[index]
                .copies
                .iter_mut()
                .find(|(id, candidate)| *id == account && candidate.id == movie.id)
        {
            copy.resume = movie.resume;
            copy.played = movie.played;
        }
    }
}

pub(super) fn fetch_batch(
    servers: &[Server],
    requests: Vec<(usize, usize)>,
    query: &str,
    kind: &str,
    filter: &jellyfin::LibraryFilter,
) -> Vec<PageOutcome> {
    if requests.len() <= 1 {
        return requests
            .into_iter()
            .filter_map(|(i, offset)| {
                let server = servers.get(i)?;
                let result = server
                    .library_titles_page(offset, query, kind, filter)
                    .map_err(|err| format!("{} · {err}", server.name));
                Some(PageOutcome { server: i, result })
            })
            .collect();
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = requests
            .into_iter()
            .filter_map(|(i, offset)| {
                let server = servers.get(i)?;
                Some(scope.spawn(move || {
                    let result = server
                        .library_titles_page(offset, query, kind, filter)
                        .map_err(|err| format!("{} · {err}", server.name));
                    PageOutcome { server: i, result }
                }))
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

impl Results {
    fn append(&mut self, batch: Vec<PageOutcome>) -> Vec<String> {
        self.feed
            .apply_batch_pages(
                batch,
                &mut self.titles,
                |copies| Title { copies },
                |title| &mut title.copies,
            )
            .errors
    }

    #[cfg(test)]
    fn poster_index(&self, previous: &Title) -> Option<usize> {
        let (account, movie, target) = previous
            .copies
            .iter()
            .find_map(|(account, movie)| Some((*account, movie, poster_target_id(movie)?)))?;
        let &new = self.feed.title_by_key.get(&title_key(movie))?;
        let (next, source) = self.titles[new]
            .copies
            .iter()
            .find_map(|(account, movie)| Some((*account, poster_target_id(movie)?)))?;
        (account == next && target == source).then_some(new)
    }
}

impl Library {
    pub(crate) fn search_status(&self) -> Option<&'static str> {
        if self.lookup.pending.is_some() {
            Some("Searching…")
        } else if self.lookup.missed {
            Some("No matches")
        } else {
            None
        }
    }

    fn replace_results(&mut self, mut page: Results, query: String) -> Vec<Poster> {
        // Continue Watching is independent of the search. Merge its current
        // positions at commit time instead of issuing another resume request.
        let resumes = self
            .continuing
            .iter()
            .filter_map(|&(i, copy)| self.titles.get(i)?.copies.get(copy).cloned())
            .collect();
        let new_continuing = page.feed.merge_resumes(
            resumes,
            &mut page.titles,
            |copies| Title { copies },
            |title| &mut title.copies,
        );
        let evicted = self.remap_artwork(&page.titles);
        self.remap_continue_focus(&page.titles, &new_continuing);
        self.continuing = new_continuing;
        if self.query.is_empty() && !query.is_empty() {
            self.lookup.original = Some(Results {
                feed: std::mem::take(&mut self.feed),
                titles: std::mem::take(&mut self.titles),
                selected: self.selected,
                offset: self.scroll.offset(),
            });
        }
        self.query = query;
        self.feed = page.feed;
        self.titles = page.titles;
        self.remember_series_names();
        self.selected = page.selected;
        self.cancel_hover();
        self.source_previous_selected = None;
        self.generation += 1;
        self.batch_seq = 0;
        self.loading_more_epoch = None;
        self.more_interrupted = false;
        self.poster_workers = 0;
        self.poster_queue.clear();
        self.poster_in_flight.clear();
        self.rail_backdrop_workers = 0;
        self.rail_backdrop_queue.clear();
        self.rail_backdrop_in_flight.clear();
        self.card_focus.clear();
        self.last_probe.set(None);
        self.last_watchlist_probe.set(None);
        self.saved_scroll.set(page.offset);
        self.scroll.set_offset(page.offset);
        evicted
    }
}

impl Session {
    pub(crate) fn search_library(
        &mut self,
        text: &str,
        immediate: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let library = &mut self.library;
        library.lookup.pending = None;
        library.lookup.missed = false;
        cx.notify();
        let query = text.trim().to_owned();
        if self.page != PageId::Library
            || library.initial_pending
            || library.is_empty()
            || query == library.query
        {
            return;
        }
        if query.is_empty()
            && let Some(original) = library.lookup.original.take()
        {
            let evicted = library.replace_results(original, query);
            library.drop_unused_posters(evicted, Some(w), cx);
            self.sync_after_data_change(w, cx);
            return;
        }

        let mut page = Results::default();
        let servers = library.servers();
        let kind = library.kind;
        page.feed.reset(servers.len(), library.account_filter, 0);
        page.feed.filters = library.feed.filters.clone();
        page.feed.kind = kind;
        page.feed.watchlist = self.watchlist.clone();
        let server_filter = page.feed.filters.jellyfin_filter();
        let epoch = self.epoch;
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(w, async move |this, cx| {
            if !immediate && !query.is_empty() {
                executor.timer(Duration::from_millis(300)).await;
            }
            let mut errors = Vec::new();
            // Local filters can rule out complete batches. Do not expose an
            // intermediate empty grid or give up before later matches arrive.
            while page.feed.grid.is_empty() && page.feed.has_more() {
                if !this
                    .read_with(cx, |v, _| v.epoch == epoch && v.page == PageId::Library)
                    .unwrap_or(false)
                {
                    return;
                }
                let requests = page.feed.next_requests();
                let accounts = servers.clone();
                let term = query.clone();
                let kind_str = kind.as_str();
                let filter = server_filter.clone();
                let outcomes = executor
                    .spawn(
                        async move { fetch_batch(&accounts, requests, &term, kind_str, &filter) },
                    )
                    .await;
                errors.extend(page.append(outcomes));
            }
            let _ = cx.update(|window, cx| {
                this.update(cx, |view, cx| {
                    if view.epoch != epoch || view.page != PageId::Library {
                        return;
                    }
                    view.library.lookup.pending = None;
                    if page.feed.grid.is_empty() && (!query.is_empty() || !errors.is_empty()) {
                        view.library.lookup.missed = errors.is_empty();
                    } else {
                        page.selected = page.feed.grid.first().copied().unwrap_or(0);
                        let evicted = view.library.replace_results(page, query);
                        view.library.drop_unused_posters(evicted, Some(window), cx);
                        view.sync_after_data_change(window, cx);
                    }
                    if !errors.is_empty() {
                        view.fail(errors.join("  ·  "), cx);
                    }
                    cx.notify();
                })
            });
        });
        self.library.lookup.pending = Some((epoch, task));
    }
}

#[cfg(all(test, windows))]
impl Session {
    pub(crate) fn review_library_search(
        &mut self,
        stage: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.library.lookup.pending.is_some() {
            return false;
        }
        match stage {
            65 => {
                self.discovery.local_filters = Default::default();
                self.library.search.update(cx, |s, cx| s.set_text("", cx));
                self.load(0, w, cx);
            }
            66 => {
                assert!(self.library.feed.grid.len() > 1);
                w.focus(&self.library.search.focus_handle(cx), cx);
                self.library.search.update(cx, |s, cx| {
                    s.set_text("No such fixture film", cx);
                    cx.emit(TextInputChanged(s.text().to_owned()));
                });
            }
            67 => {
                assert_eq!(self.library.search_status(), Some("No matches"));
                assert!(self.library.feed.grid.len() > 1);
                assert!(!self.library.continuing.is_empty());
                assert!(self.library.search.focus_handle(cx).is_focused(w));
                self.library.search.update(cx, |s, cx| {
                    s.set_text("Tram", cx);
                    cx.emit(TextInputChanged(s.text().to_owned()));
                    cx.emit(SearchSubmitted(s.text().to_owned()));
                });
            }
            68 => {
                assert_eq!(self.library.search_status(), None);
                assert_eq!(self.library.feed.grid.len(), 1);
                assert_eq!(
                    self.library.active().unwrap().copies[0].1.title,
                    "The Last Tram"
                );
                assert!(!self.library.continuing.is_empty());
                assert!(self.library.search.focus_handle(cx).is_focused(w));
                self.library.search.update(cx, |s, cx| s.set_text("", cx));
                self.search_library("", false, w, cx);
                assert!(self.library.feed.grid.len() > 1);
                assert!(self.library.query.is_empty());
                assert!(self.library.search.focus_handle(cx).is_focused(w));
            }
            _ => unreachable!(),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(n: usize, rating: f64) -> Movie {
        Movie::parse(
            &serde_json::json!({
                "Id": format!("title-{n}"),
                "ProviderIds": {"Tmdb": (n + 1).to_string()},
                "ImageTags": {"Primary":"art"},
                "CommunityRating":rating,
                "RunTimeTicks": 30_000_000_000_u64
            }),
            "home",
        )
        .unwrap()
    }

    fn batch(movies: Vec<Movie>) -> Vec<PageOutcome> {
        let raw_len = movies.len();
        vec![PageOutcome {
            server: 0,
            result: Ok((movies, raw_len)),
        }]
    }

    #[test]
    fn sparse_search_keeps_scanning_until_the_first_filtered_match() {
        let mut results = Results::default();
        results.feed.reset(2, Some(0), 0);
        results.feed.filters.rating = Some(750);
        let limit = jellyfin::PAGE_SIZE;
        for start in [0, limit] {
            let rows = (start..start + limit).map(|n| movie(n, 7.5)).collect();
            assert!(results.append(batch(rows)).is_empty());
            assert!(results.feed.grid.is_empty() && results.feed.has_more());
            assert_eq!(results.feed.next_requests(), vec![(0, start + limit)]);
        }
        results.append(batch(vec![movie(2 * limit, 7.6)]));
        assert_eq!(results.feed.grid, vec![0]);
        assert!(!results.feed.has_more());
    }

    #[test]
    fn posters_are_reused_only_for_the_same_server_and_movie() {
        let mut results = Results::default();
        results.feed.reset(1, None, 0);
        results.append(batch(vec![movie(1, 8.)]));
        let titles = [
            Title {
                copies: vec![(0, movie(0, 8.))],
            },
            Title {
                copies: vec![(0, movie(1, 8.))],
            },
            Title {
                copies: vec![(1, movie(1, 8.))],
            },
        ];
        let mut cache = PosterCache::new(3);
        let keep = HashSet::from([0, 1, 2]);
        for i in 0..3 {
            cache.insert(i, i, &keep, &keep);
        }
        let mut evicted = cache.reindex(|i| results.poster_index(&titles[i]));
        evicted.sort_unstable();
        assert_eq!(evicted, [0, 2]);
        assert_eq!(cache.get(0), Some(&1));
        assert_eq!(cache.len(), 1);
    }

    #[gpui::test]
    fn clearing_search_restores_grid_selection_scroll_and_latest_progress(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|_, app| {
            view.update(app, |session, _| {
                let library = &mut session.library;
                let mut baseline = Results::default();
                baseline.feed.reset(1, None, 0);
                baseline.append(batch(vec![movie(0, 8.), movie(1, 8.), movie(2, 8.)]));
                baseline.selected = 2;
                baseline.offset = gpui::point(px(0.), px(-568.));
                library.replace_results(baseline, String::new());
                library.update_resume(0, 90.);

                let mut search = Results::default();
                search.feed.reset(1, None, 0);
                search.append(batch(vec![movie(1, 8.)]));
                library.replace_results(search, "Match".into());
                assert_eq!(library.continuing, vec![(1, 0)]);
                assert_eq!(library.titles[1].copies[0].1.id, "title-2");
                assert_eq!(library.scroll.offset().y, px(0.));
                library.update_resume(0, 110.);

                let original = library.lookup.original.take().unwrap();
                library.replace_results(original, String::new());
                assert_eq!(library.selected, 2);
                assert_eq!(library.feed.grid, vec![0, 1, 2]);
                assert_eq!(library.titles[1].copies[0].1.resume, 110.);
                assert_eq!(library.titles[2].copies[0].1.resume, 90.);
                assert_eq!(library.scroll.offset().y, px(-568.));
                assert_eq!(library.continuing.len(), 2);
            })
        });
    }
}
