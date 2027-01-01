use super::*;
use crate::browse::canvas_inset;

pub(super) const GAP: f32 = 14.;

#[derive(Clone, Copy)]
pub(super) struct Grid {
    pub columns: usize,
    pub width: f32,
    pub photo: f32,
    pub height: f32,
}

impl Grid {
    pub fn new(available: f32, cast: bool, profile: bool) -> Self {
        let target = if cast { 150. } else { 170. };
        let columns = (((available + GAP) / target).floor() as usize).max(1);
        let width = ((available + GAP) / columns as f32 - GAP).floor().max(1.);
        let (photo, height) = if cast {
            let photo = (width * 0.87).round();
            (photo, photo + 61.)
        } else {
            let photo = (width * 1.5).round();
            let footer_space = if profile { 72. } else { 52. };
            (photo, photo + footer_space)
        };
        Self {
            columns,
            width,
            photo,
            height,
        }
    }

    pub fn aligned(self, range: Range<usize>, count: usize) -> Range<usize> {
        let start = range.start.min(count) / self.columns * self.columns;
        let end = (range.end.div_ceil(self.columns) * self.columns).min(count);
        start.min(end)..end
    }
    fn visible(self, top: f32, bottom: f32, count: usize) -> Range<usize> {
        // Batch by three rows. Keep the neighbouring batches mounted for smooth
        // wheel scrolling and keyboard focus without keeping every poster alive.
        let batch = 3 * self.columns;
        let step = 3. * (self.height + GAP);
        let first = ((top.max(0.) / step).floor() as usize).saturating_sub(1);
        let end = (bottom.max(0.) / step).ceil() as usize + 1;
        (first * batch).min(count)..(end * batch).min(count)
    }
    pub fn spacers(self, range: &Range<usize>, count: usize) -> (f32, f32) {
        let stride = self.height + GAP;
        let before = range.start / self.columns;
        let after = count.div_ceil(self.columns) - range.end.div_ceil(self.columns);
        (before as f32 * stride, after as f32 * stride)
    }
}

impl Session {
    // Measure the content itself. The sidebar, scrollbar, theme and window
    // mode all change the space available independently of the window width.
    pub(super) fn detail_probe(
        &self,
        scene: &Scene,
        credits: Option<usize>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let epoch = self.epoch;
        let generation = self.details.artwork_generation;
        let current_width = scene.width;
        let current_canvas = self.discovery.width;
        let inset = canvas_inset(self.shell.is_compact(), current_canvas);
        let scroll = scene.scroll.clone();
        let mounted = scene.mounted.clone();
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, w, cx| {
                let raw_width = bounds.size.width.as_f32();
                let width = raw_width.floor();
                if width < 1. {
                    return;
                }
                let canvas_width = credits
                    .is_none()
                    .then_some(raw_width + 2. * inset)
                    .filter(|&w| w > 100.);
                let next = credits.map(|count| {
                    let viewport = scroll.bounds();
                    Grid::new(width, false, true).visible(
                        f32::from(viewport.top() - bounds.top()),
                        f32::from(viewport.bottom() - bounds.top()),
                        count,
                    )
                });
                let canvas_changed = canvas_width.is_some_and(|w| (w - current_canvas).abs() > 0.5);
                if width == current_width
                    && !canvas_changed
                    && next.as_ref().is_none_or(|r| *r == mounted)
                {
                    return;
                }
                w.defer(cx, move |_, cx| {
                    let _ = owner.update(cx, |v, cx| {
                        if v.page != PageId::Details
                            || v.epoch != epoch
                            || v.details.artwork_generation != generation
                        {
                            return;
                        }
                        if let Some(canvas_width) = canvas_width {
                            v.discovery.width = canvas_width;
                        }
                        let Some(page) = v.details.pages.last_mut() else {
                            return;
                        };
                        let old_limit = page.cast_limit();
                        page.width = width;
                        let changed = if let Some(range) = next {
                            let changed = range != page.mounted;
                            page.mounted = range;
                            changed
                        } else {
                            old_limit != page.cast_limit()
                        };
                        if changed {
                            v.load_art(cx);
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> Scene {
        let mut scene = Scene::new(Target::Star(1));
        scene.set_view(Some(View {
            title: "Elena Park".into(),
            subtitle: String::new(),
            rating: String::new(),
            description: "Profile".into(),
            byline: String::new(),
            photo: None,
            background: None,
            action: Action::Profile,
            cast: vec![],
            tiles: (1..=103)
                .map(|i| Tile {
                    to: Target::Title(i, i % 2 == 0),
                    name: format!("Credit {i:03}"),
                    image: None,
                    date: String::new(),
                    score: None,
                    acting: Some("Lead".into()),
                    crew: (i == 103).then(|| "Producer".into()),
                })
                .collect(),
            note: None,
            reported: None,
        }));
        scene
    }

    #[test]
    fn search_narrows_filtered_credits_without_clearing_them_on_miss() {
        let mut scene = profile();
        scene.filters[1] = "film".into();
        scene.rebuild_ordered();
        assert!(scene.apply_search(" CREDIT 10 "));
        assert_eq!(scene.ordered(), [100, 102]);
        assert!(!scene.apply_search("Credit 102"));
        assert!(scene.missed);
        assert_eq!(scene.ordered(), [100, 102]);
        assert!(scene.apply_search(""));
        assert!(!scene.missed);
        assert_eq!(scene.ordered().len(), 52);
    }

    #[test]
    fn ordered_cache_borrows_slice_and_sorts_case_insensitively_by_title() {
        let mut scene = Scene::new(Target::Star(2));
        scene.set_view(Some(View {
            title: "Actor".into(),
            subtitle: String::new(),
            rating: String::new(),
            description: String::new(),
            byline: String::new(),
            photo: None,
            background: None,
            action: Action::Profile,
            cast: vec![],
            tiles: vec![
                Tile {
                    to: Target::Title(1, false),
                    name: "zeta".into(),
                    image: None,
                    date: "2020-01-01".into(),
                    score: Some(6.0),
                    acting: Some("Lead".into()),
                    crew: None,
                },
                Tile {
                    to: Target::Title(2, false),
                    name: "Alpha".into(),
                    image: None,
                    date: "2024-01-01".into(),
                    score: Some(8.0),
                    acting: Some("Lead".into()),
                    crew: None,
                },
                Tile {
                    to: Target::Title(3, false),
                    name: "beta".into(),
                    image: None,
                    date: "2022-01-01".into(),
                    score: Some(7.0),
                    acting: Some("Lead".into()),
                    crew: None,
                },
            ],
            note: None,
            reported: None,
        }));
        assert_eq!(scene.ordered(), &[1, 2, 0]);
        let ptr_before = scene.ordered().as_ptr();
        // Repeated calls borrow the cached slice without reallocating.
        assert_eq!(scene.ordered().as_ptr(), ptr_before);
        scene.filters[3] = "title".into();
        scene.rebuild_ordered();
        assert_eq!(scene.ordered(), &[1, 2, 0]);
        scene.filters[3] = "old".into();
        scene.rebuild_ordered();
        assert_eq!(scene.ordered(), &[0, 2, 1]);
        assert!(scene.apply_search("BETA"));
        assert_eq!(scene.ordered(), &[2]);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn profile_keeps_search_pinned_and_mounts_last_batch(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.update(|_, app| {
            HikUiState::set_theme(app, hik_gpui::tokens::ThemeId::GlassLight);
            view.update(app, |v, cx| {
                v.go(PageId::Details, cx);
                v.details.pages.push(profile());
                v.load_art(cx);
            })
        });
        draw(cx);
        draw(cx);
        let search = cx.debug_bounds("search-credits").unwrap();
        assert!(cx.debug_bounds("browse-results-viewport").is_some());
        assert!(cx.debug_bounds("hi-canvas-scroll-viewport").is_none());
        assert!(cx.debug_bounds("canvas-scroll-edge").is_none());
        assert!(cx.debug_bounds("prior-credits").is_none());
        assert!(cx.debug_bounds("credit-sort").is_none());
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                let page = v.details.pages.last().unwrap();
                assert!(page.scroll.max_offset().y > px(0.));
                page.scroll
                    .set_offset(gpui::point(px(0.), -page.scroll.max_offset().y));
                cx.notify();
            })
        });
        draw(cx);
        draw(cx);
        assert_eq!(cx.debug_bounds("search-credits"), Some(search));
        assert!(cx.debug_bounds("canvas-scroll-edge").is_some());
        view.read_with(cx, |v, _| {
            let page = v.details.pages.last().unwrap();
            assert!(page.cards.contains_key(&(false, 102)));
            assert!(!page.cards.contains_key(&(false, 0)));
        });
        let trigger = cx.debug_bounds("credit-filters").unwrap();
        cx.simulate_click(trigger.center(), Default::default());
        draw(cx);
        assert!(cx.debug_bounds("credit-sort").is_some());
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("credit-sort").is_none());
        assert!(view.read_with(cx, |v, _| v.page == PageId::Details));
    }

    #[test]
    fn full_rows_fit_the_canvas_and_preview_is_exactly_one_row() {
        let mut scene = Scene::new(Target::Star(1));
        for width in 260..2050 {
            scene.width = width as f32;
            for cast in [true, false] {
                let grid = Grid::new(scene.width, cast, false);
                let used = (grid.width + GAP) * grid.columns as f32 - GAP;
                assert!(used <= scene.width && scene.width - used < grid.columns as f32);
                if cast {
                    assert_eq!(scene.cast_limit(), grid.columns);
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    fn movie() -> Scene {
        let mut scene = Scene::new(Target::Title(42, false));
        scene.set_view(Some(View {
            title: "The Last Tram".into(),
            subtitle: "2024   ·   118 min   ·   Drama".into(),
            rating: String::new(),
            description: "A late tram crosses a quiet city.".into(),
            byline: "Directed by Claire North".into(),
            photo: None,
            background: None,
            action: Action::Status("In your Jellyfin library".into()),
            cast: vec![Tile {
                to: Target::Star(1),
                name: "Elena Park".into(),
                image: None,
                date: String::new(),
                score: None,
                acting: Some("Lead".into()),
                crew: None,
            }],
            tiles: vec![Tile {
                to: Target::Title(43, false),
                name: "Night Ferry".into(),
                image: None,
                date: "2023-05-01".into(),
                score: None,
                acting: None,
                crew: None,
            }],
            note: Some("One or more library checks failed.".into()),
            reported: None,
        }));
        scene
    }

    #[test]
    fn detail_inset_matches_browse_breakpoints() {
        assert_eq!(canvas_inset(true, 1200.), 12.);
        assert_eq!(canvas_inset(false, 580.), 16.);
        assert_eq!(canvas_inset(false, 609.9), 16.);
        assert_eq!(canvas_inset(false, 610.), 24.);
        assert_eq!(canvas_inset(false, 1200.), 24.);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn profile_portrait_does_not_touch_filmography_without_bio(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(200, 300, image::Rgba([64, 96, 128, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        cx.update(|_, app| {
            let art = artwork::Artwork::decode(png, app.svg_renderer()).unwrap();
            view.update(app, |v, cx| {
                let photo = Art::Seerr("/actor.jpg".into(), 500);
                let mut scene = profile();
                scene.images.insert(photo.clone(), art);
                if let Some(view) = &mut scene.view {
                    view.subtitle.clear();
                    view.description.clear();
                    view.photo = Some(photo);
                }
                v.go(PageId::Details, cx);
                v.details.pages.push(scene);
                v.load_art(cx);
            });
        });
        draw(cx);
        draw(cx);
        let portrait = cx.debug_bounds("profile-portrait").unwrap();
        let heading = cx.debug_bounds("filmography-heading").unwrap();
        assert!((portrait.size.height - px(155. * 1.32)).abs() <= px(1.));
        assert!(heading.top() >= portrait.bottom() + px(24.));

        cx.simulate_resize(gpui::size(px(760.), px(720.)));
        draw(cx);
        draw(cx);
        let portrait = cx.debug_bounds("profile-portrait").unwrap();
        let heading = cx.debug_bounds("filmography-heading").unwrap();
        assert!((portrait.size.height - px(112. * 1.32)).abs() <= px(1.));
        assert!(heading.top() >= portrait.bottom() + px(24.));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn details_navigation_aligns_with_library_and_uses_accessible_icon_buttons(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));

        cx.update(|_, app| {
            view.update(app, |v, cx| v.go(PageId::Library, cx));
        });
        draw(cx);
        draw(cx);
        let filter_btn = cx.debug_bounds("library-filters").unwrap();
        // Align to the outside of the search control, not its inset text field.
        let search = cx.debug_bounds("browse-search-container").unwrap();
        assert!(cx.debug_bounds("toolbar-back").is_some());
        assert!(cx.debug_bounds("toolbar-forward").is_some());
        assert!(cx.debug_bounds("toolbar-refresh").is_some());

        // Loading details uses the titlebar Back/Forward/Refresh instead of an in-page Back button.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Details, cx);
                v.details.pages.push(Scene::new(Target::Title(42, false)));
                v.busy = true;
            });
        });
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("details-back").is_none());
        assert!(cx.debug_bounds("toolbar-back").is_some());

        // Top-level Movie Details omits redundant in-page Back and shows HIK accents.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.busy = false;
                v.details.pages.clear();
                v.details.pages.push(movie());
                v.load_art(cx);
                cx.notify();
            });
        });
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("details-back").is_none());
        assert!(cx.debug_bounds("details-home").is_none());
        assert!(cx.debug_bounds("detail-status").is_some());
        assert!(cx.debug_bounds("detail-trailer").is_some());
        assert!(cx.debug_bounds("detail-note").is_some());

        // Nested Actor Profile uses titlebar Back/Forward and aligns credit tools cleanly.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.details.pages.push(profile());
                v.load_art(cx);
                cx.notify();
            });
        });
        draw(cx);
        draw(cx);
        assert!(cx.debug_bounds("details-back").is_none());
        assert!(cx.debug_bounds("details-home").is_none());
        assert!(cx.debug_bounds("detail-trailer").is_none());
        assert!(cx.debug_bounds("credit-count").is_some());

        // Top-level Discovery spun Movie Details still shows Spin again right-aligned.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("discovery", cx));
                v.discovery.spun = Some((42, false));
                v.details.pages.truncate(1);
                v.load_art(cx);
                cx.notify();
            });
        });
        draw(cx);
        draw(cx);
        let spin = cx.debug_bounds("spin-again").unwrap();
        assert_eq!(spin.size, filter_btn.size);
        assert_eq!(spin.top(), filter_btn.top());
        assert_eq!(spin.right(), search.right());
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Spin again"));
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn requested_status_keeps_focus_and_opens_requests(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        // Return from the request dialog, whose trigger tracked the primary focus.
        let resume = |cx: &mut gpui::VisualTestContext, action: Action| {
            cx.update(|w, app| {
                view.update(app, |v, cx| {
                    let mut scene = movie();
                    scene.view.as_mut().unwrap().action = action;
                    scene.focus = Some(v.details.primary.clone());
                    v.details.pages.clear();
                    v.details.pages.push(scene);
                    v.resume_detail(w, cx);
                })
            });
            draw(cx);
            draw(cx);
            assert!(cx.debug_bounds("detail-status").is_some());
            cx.update(|w, app| view.read(app).details.primary.is_focused(w))
        };

        // Without an account there is no Requests page to open.
        assert!(!resume(cx, Action::Status("Requested".into())));
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.catalog
                    .connections
                    .push(crate::catalog::Connection::sample());
                v.catalog.test_mark_sent(0, false, 42);
            })
        });
        assert!(!resume(cx, Action::Status("Available on Seerr".into())));
        assert!(resume(cx, Action::Status("Requested".into())));
        assert!(resume(
            cx,
            Action::Request(crate::catalog::Request {
                title: "The Last Tram".into(),
                id: 42,
                tv: false,
            })
        ));
        assert!(cx.debug_bounds("detail-request").is_none());
        // The label is visible text, not an icon-sized button.
        let status = cx.debug_bounds("detail-status").unwrap();
        assert!(status.size.width >= px(122.));

        cx.simulate_click(status.center(), Default::default());
        cx.run_until_parked();
        draw(cx);
        view.read_with(cx, |v, app| {
            assert!(v.page == PageId::Requests && !v.details.is_open());
            assert_eq!(v.discovery.nav.read(app).selected(), "requests");
        });
    }

    #[test]
    fn virtual_credits_preserve_height_and_reach_final_incomplete_row() {
        let grid = Grid::new(970., false, true);
        let count: usize = 1003;
        let stride = grid.height + GAP;
        let height = count.div_ceil(grid.columns) as f32 * stride - GAP;
        for bottom in [750., 4200., height] {
            let range = grid.visible(bottom - 750., bottom, count);
            let (before, after) = grid.spacers(&range, count);
            let rendered = range.len().div_ceil(grid.columns) as f32 * stride - GAP;
            assert!(range.len() < 100);
            assert_eq!(before + rendered + after, height);
            assert!(before <= bottom - 750. && before + rendered >= bottom);
            if bottom == height {
                assert_eq!(range.end, count);
            }
        }
    }
}
