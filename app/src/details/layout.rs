use super::*;

pub(super) const GAP: f32 = 14.;

pub(super) fn detail_inset(compact: bool, canvas_width: f32) -> f32 {
    if compact {
        12.
    } else if canvas_width < 610. {
        16.
    } else {
        24.
    }
}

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
        let photo = (width * if cast { 0.87 } else { 1.43 }).round();
        Self {
            columns,
            width,
            photo,
            height: photo + if profile { 83. } else { 61. },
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
        let inset = detail_inset(self.shell.is_compact(), current_canvas);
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
        scene.view = Some(View {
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
        });
        scene
    }

    #[test]
    fn search_narrows_filtered_credits_without_clearing_them_on_miss() {
        let mut scene = profile();
        scene.filters[1] = "film".into();
        assert!(scene.apply_search(" CREDIT 10 "));
        assert_eq!(scene.ordered(), [100, 102]);
        assert!(!scene.apply_search("Credit 102"));
        assert!(scene.missed);
        assert_eq!(scene.ordered(), [100, 102]);
        assert!(scene.apply_search(""));
        assert!(!scene.missed);
        assert_eq!(scene.ordered().len(), 52);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn profile_keeps_search_pinned_and_mounts_last_batch(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Details, cx);
                v.details.pages.push(profile());
                v.load_art(cx);
            })
        });
        draw(cx);
        draw(cx);
        let search = cx.debug_bounds("search-credits").unwrap();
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
        scene.view = Some(View {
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
        });
        scene
    }

    #[test]
    fn detail_inset_matches_browse_breakpoints() {
        assert_eq!(detail_inset(true, 1200.), 12.);
        assert_eq!(detail_inset(false, 580.), 16.);
        assert_eq!(detail_inset(false, 609.9), 16.);
        assert_eq!(detail_inset(false, 610.), 24.);
        assert_eq!(detail_inset(false, 1200.), 24.);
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
        let servers = cx.debug_bounds("servers").unwrap();
        let refresh = cx.debug_bounds("refresh").unwrap();
        // Align to the outside of the search control, not its inset text field.
        let search = cx.debug_bounds("browse-search-container").unwrap();

        // Loading details aligns with Library before content arrives.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Details, cx);
                v.details.pages.push(Scene::new(Target::Title(42, false)));
                v.busy = true;
            });
        });
        draw(cx);
        draw(cx);
        let loading_back = cx.debug_bounds("details-back").unwrap();
        assert_eq!(loading_back.origin, servers.origin);
        assert_eq!(loading_back.size, refresh.size);

        // Top-level Movie Details aligns with Library and shows HIK accents.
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
        let movie_back = cx.debug_bounds("details-back").unwrap();
        assert_eq!(movie_back.origin, servers.origin);
        assert_eq!(movie_back.size, refresh.size);
        assert!(cx.debug_bounds("details-home").is_none());
        assert!(cx.debug_bounds("detail-status").is_some());
        assert!(cx.debug_bounds("detail-note").is_some());
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Back to Library"));
        });

        // Nested Actor Profile keeps back and close grouped on the left.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.details.pages.push(profile());
                v.load_art(cx);
                cx.notify();
            });
        });
        draw(cx);
        draw(cx);
        let profile_back = cx.debug_bounds("details-back").unwrap();
        let profile_home = cx.debug_bounds("details-home").unwrap();
        assert_eq!(profile_back.origin, servers.origin);
        assert_eq!(profile_back.size, refresh.size);
        assert_eq!(profile_home.size, refresh.size);
        assert_eq!(profile_home.top(), profile_back.top());
        assert_eq!(profile_home.left(), profile_back.right() + px(8.));
        assert!(cx.debug_bounds("credit-count").is_some());
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("\"Back\""));
            assert!(tree.contains("Return to Library"));
        });

        // Nested Movie Details matches Actor Profile left-grouped navigation.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.details.pages.push(movie());
                v.load_art(cx);
                cx.notify();
            });
        });
        draw(cx);
        draw(cx);
        assert_eq!(
            cx.debug_bounds("details-back").unwrap().origin,
            servers.origin
        );
        assert_eq!(
            cx.debug_bounds("details-home").unwrap().origin,
            profile_home.origin
        );

        // Nested Discovery details labels the close action for Discovery.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("discovery", cx));
                cx.notify();
            });
        });
        draw(cx);
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Return to Discovery"));
        });

        // Top-level Discovery spun Movie Details aligns back left and spin right.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.discovery.spun = Some((42, false));
                v.details.pages.truncate(1);
                v.load_art(cx);
                cx.notify();
            });
        });
        draw(cx);
        draw(cx);
        let disc_back = cx.debug_bounds("details-back").unwrap();
        let spin = cx.debug_bounds("spin-again").unwrap();
        assert_eq!(disc_back.origin, servers.origin);
        assert_eq!(spin.size, refresh.size);
        assert_eq!(spin.top(), refresh.top());
        assert_eq!(spin.right(), search.right());
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Back to Discovery"));
            assert!(tree.contains("Spin again"));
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
