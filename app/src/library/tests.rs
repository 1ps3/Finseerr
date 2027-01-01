use super::*;
use feed::{add_resumes, group};
use gpui::TestAppContext;
use jellyfin::PAGE_SIZE;
use serde_json::json;
use viewport::{
    CARD_FOOTER_HEIGHT, MAX_CARD_WIDTH, POSTER_ASPECT_RATIO, PREFETCH_ROWS, ROW_OVERSCAN,
    TARGET_CARD_WIDTH, columns_for_width,
};

fn make_movie(id: &str, tmdb: Option<&str>, added: &str, account: &str) -> Movie {
    let provider = match tmdb {
        Some(tmdb) => json!({ "Tmdb": tmdb }),
        None => json!({}),
    };
    Movie::parse(
        &json!({
            "Id": id,
            "Name": format!("Movie {id}"),
            "ProviderIds": provider,
            "DateCreated": added,
            "RunTimeTicks": 600_000_000_000u64,
        }),
        account,
    )
    .unwrap()
}

fn page_of(prefix: &str, start: usize, count: usize, account: &str) -> Vec<Movie> {
    (start..start + count)
        .map(|n| {
            let month_index = n / 28;
            let year = 2026 - (month_index / 12);
            let month = 12 - (month_index % 12);
            let day = 28 - (n % 28);
            let added = format!("{year:04}-{month:02}-{day:02}");
            make_movie(
                &format!("{prefix}-{n}"),
                Some(&(10_000 + n).to_string()),
                &added,
                account,
            )
        })
        .collect()
}

fn make_series(id: &str, name: &str, tmdb: Option<&str>, added: &str, account: &str) -> Movie {
    let provider = match tmdb {
        Some(tmdb) => json!({ "Tmdb": tmdb }),
        None => json!({}),
    };
    Movie::parse(
        &json!({
            "Id": id,
            "Type": "Series",
            "Name": name,
            "ProductionYear": 2024,
            "Overview": "A calm spoiler-free series premise.",
            "ProviderIds": provider,
            "DateCreated": added,
            "ImageTags": { "Primary": format!("{id}-poster") },
        }),
        account,
    )
    .unwrap()
}

#[allow(clippy::too_many_arguments)]
fn make_episode(
    id: &str,
    name: &str,
    series_id: Option<&str>,
    season: Option<u32>,
    episode: Option<u32>,
    tmdb: Option<&str>,
    resume_secs: f64,
    last_played: &str,
    account: &str,
) -> Movie {
    let provider = match tmdb {
        Some(tmdb) => json!({ "Tmdb": tmdb }),
        None => json!({}),
    };
    let mut payload = json!({
        "Id": id,
        "Type": "Episode",
        "Name": name,
        "Overview": "Spoiler: the hidden villain is revealed in the final scene.",
        "ProviderIds": provider,
        "DateCreated": "2026-12-16",
        "RunTimeTicks": 3_000_000_000_000u64,
        "ImageTags": { "Primary": format!("{id}-still") },
        "UserData": {
            "PlaybackPositionTicks": (resume_secs * 10_000_000.0).round() as u64,
            "LastPlayedDate": last_played,
            "Played": false,
        },
    });
    if let Some(sid) = series_id {
        payload["SeriesId"] = json!(sid);
    }
    if let Some(s) = season {
        payload["ParentIndexNumber"] = json!(s);
    }
    if let Some(e) = episode {
        payload["IndexNumber"] = json!(e);
    }
    let mut parsed = Movie::parse(&payload, account).unwrap();
    if parsed.series_id.is_none() {
        parsed.series_id = series_id.map(str::to_owned);
    }
    if parsed.season_number.is_none() {
        parsed.season_number = season;
    }
    if parsed.episode_number.is_none() {
        parsed.episode_number = episode;
    }
    parsed
}

#[test]
fn resume_order_keeps_recent_indices_and_positions_per_account() {
    let movie =
        |id: &str, provider: &str, added: &str| make_movie(id, Some(provider), added, "home");
    let first = movie("new", "1", "2026-12-16");
    let mut resumed = movie("also", "2", "2026-12-15");
    let mut groups = group(vec![(0, resumed.clone()), (0, first)]);
    resumed.resume = 14.;
    resumed.last_played = "2026-12-14".into();
    let mut second = resumed.clone();
    second.last_played = "2026-12-16".into();
    second.resume = 27.;
    let mut older = movie("old", "3", "2025-12-12");
    older.resume = 10.;
    older.last_played = "2026-12-15".into();
    let order = add_resumes(&mut groups, vec![(0, resumed), (0, older), (1, second)]);
    assert_eq!(order, vec![(1, 1), (2, 0)]);
    assert_eq!(groups[0][0].1.id, "new");
    assert_eq!(groups[1][0].1.resume, 14.);
    assert_eq!(groups[1][1].1.resume, 27.);
    assert_eq!(groups[2][0].1.id, "old");
}

#[cfg(debug_assertions)]
#[gpui::test]
fn sidebar_keeps_actions_fixed_and_resumes_visible_across_browsing(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    cx.simulate_resize(gpui::size(px(1380.), px(960.)));
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            let mut films = page_of("film", 0, 2, "one");
            films[1].title = "A very long title ".repeat(10);
            films[1].overview = "A long synopsis. ".repeat(100);
            films[1].resume = 120.;
            v.library.titles = films
                .into_iter()
                .map(|m| Title {
                    copies: vec![(0, m)],
                })
                .collect();
            v.library.continuing = vec![(1, 0)];
            v.ensure_continue_focus(cx);
        })
    });
    let mut initial = None;
    for (page, index) in [
        (PageId::Library, 0),
        (PageId::Library, 1),
        (PageId::Discovery, 1),
        (PageId::Tickets, 0),
    ] {
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.go(page, cx);
                v.library.selected = index;
                cx.notify();
            });
            w.draw(app).clear(app)
        });
        let button = cx.debug_bounds("rail-primary").unwrap();
        let overview = cx.debug_bounds("rail-synopsis").unwrap();
        let list = cx.debug_bounds("rail-continuing").unwrap();
        assert_eq!(overview.size.height, px(60.));
        let bounds = (button.top(), overview.top(), list.top());
        assert_eq!(bounds, *initial.get_or_insert(bounds));
    }
}

#[test]
fn batch_append_keeps_existing_indices_stable_and_merges_cross_server_copies() {
    let mut feed = FeedState::default();
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(2, None, 0);

    let s0_b0 = page_of("s0", 0, PAGE_SIZE, "srv0");
    let s1_b0 = vec![
        make_movie("s1-dup", Some("10000"), "2026-12-28", "srv1"),
        make_movie("s1-only", Some("99900"), "2026-12-27", "srv1"),
    ];
    let first = feed.apply_batch(
        vec![
            BatchOutcome {
                server: 0,
                result: Ok(s0_b0),
            },
            BatchOutcome {
                server: 1,
                result: Ok(s1_b0),
            },
        ],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert!(first.errors.is_empty());
    assert_eq!(first.added_grid, PAGE_SIZE + 1);
    assert_eq!(feed.grid.len(), PAGE_SIZE + 1);
    // Server 0's first movie merged with server 1's copy.
    assert_eq!(titles[feed.grid[0]].len(), 2);
    // Server 1 returned fewer than PAGE_SIZE items so only server 0 keeps fetching.
    assert_eq!(feed.next_requests(), vec![(0, PAGE_SIZE)]);
    assert!(feed.has_more());

    let prefix_before = feed.grid.clone();
    let first_key_before = titles[0][0].1.key.clone();

    let s0_b1 = page_of("s0", PAGE_SIZE, 10, "srv0");
    let second = feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(s0_b1),
        }],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert_eq!(second.added_grid, 10);
    assert_eq!(&feed.grid[..prefix_before.len()], prefix_before.as_slice());
    assert_eq!(titles[0][0].1.key, first_key_before);
    assert!(!feed.has_more());
}

#[test]
fn combined_grid_waits_for_newer_movies_on_the_busier_server() {
    let mut feed = FeedState::default();
    feed.reset(2, None, 0);
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    let archive = make_movie("archive", Some("987654"), "1990-01-01", "srv1");
    feed.apply_batch(
        vec![
            BatchOutcome {
                server: 0,
                result: Ok(page_of("a", 0, PAGE_SIZE, "srv0")),
            },
            BatchOutcome {
                server: 1,
                result: Ok(vec![archive]),
            },
        ],
        &mut titles,
        |x| x,
        |x| x,
    );
    assert_eq!(feed.grid.len(), PAGE_SIZE);
    let first = feed.grid.clone();
    feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(page_of("a", PAGE_SIZE, 1, "srv0")),
        }],
        &mut titles,
        |x| x,
        |x| x,
    );
    assert_eq!(&feed.grid[..PAGE_SIZE], &first);
    assert_eq!(feed.grid.len(), PAGE_SIZE + 2);
    assert_eq!(titles[*feed.grid.last().unwrap()][0].1.id, "archive");
}

#[test]
fn older_resume_title_stays_in_titles_and_enters_grid_once_when_batch_arrives() {
    let mut feed = FeedState::default();
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(1, None, 0);

    let batch0 = page_of("s0", 0, PAGE_SIZE, "srv0");
    feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(batch0),
        }],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );

    let mut in_batch0 = make_movie("s0-1", Some("10001"), "2026-12-27", "srv0");
    in_batch0.resume = 120.;
    in_batch0.last_played = "2026-12-16".into();

    let next_n = PAGE_SIZE;
    let older_n = PAGE_SIZE + 1;
    let mut older = make_movie(
        &format!("s0-{older_n}"),
        Some(&(10_000 + older_n).to_string()),
        "2024-01-01",
        "srv0",
    );
    older.resume = 450.;
    older.last_played = "2026-12-15".into();

    let continuing = feed.merge_resumes(
        vec![(0, older.clone()), (0, in_batch0)],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    // Both recent titles stay in the main grid, and older resume sits outside grid initially.
    assert_eq!(feed.grid.len(), PAGE_SIZE);
    let older_idx = continuing[1].0;
    assert!(!feed.in_grid.contains(&older_idx));
    assert!(feed.in_grid.contains(&continuing[0].0));

    // When the scrolled batch reaches `older`, it reuses `older_idx` and enters `grid` once.
    let batch1 = vec![
        make_movie(
            &format!("s0-{next_n}"),
            Some(&(10_000 + next_n).to_string()),
            "2024-01-02",
            "srv0",
        ),
        older,
    ];
    let summary = feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(batch1),
        }],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert_eq!(summary.added_grid, 2);
    assert_eq!(feed.grid.iter().filter(|&&idx| idx == older_idx).count(), 1);
    assert_eq!(titles[older_idx].len(), 1);
    assert_eq!(titles[older_idx][0].1.resume, 450.);
}

#[test]
fn repeated_page_and_failed_server_guards_prevent_runaway_fetches() {
    let mut feed = FeedState::default();
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(2, None, 0);

    let full_page = page_of("repeat", 0, PAGE_SIZE, "srv0");
    let first = feed.apply_batch(
        vec![
            BatchOutcome {
                server: 0,
                result: Ok(full_page.clone()),
            },
            BatchOutcome {
                server: 1,
                result: Err("Server 2 · timed out".into()),
            },
        ],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert_eq!(first.errors.len(), 1);
    assert_eq!(first.added_grid, PAGE_SIZE);
    // Failed server 1 is not retried; server 0 still has a pending cursor.
    assert_eq!(feed.next_requests(), vec![(0, PAGE_SIZE)]);
    assert!(feed.has_more());

    // Server 0 ignores StartIndex and returns the exact same page of items again.
    let repeated = feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(full_page),
        }],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert_eq!(repeated.added_grid, 0);
    assert!(feed.next_requests().is_empty());
    assert!(!feed.has_more());
    assert_eq!(feed.grid.len(), PAGE_SIZE);

    // Explicit reset clears both failed and exhausted states.
    feed.reset(2, Some(1), 0);
    assert_eq!(feed.next_requests(), vec![(1, 0)]);
    assert!(feed.has_more());
}

#[test]
fn consecutive_empty_cross_server_batches_pause_until_scroll() {
    let mut feed = FeedState::default();
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(2, None, 0);

    // Seed server 0 with 3 pages of movies.
    for batch in 0..3 {
        let items = page_of("s0", batch * PAGE_SIZE, PAGE_SIZE, "srv0");
        feed.apply_batch(
            vec![BatchOutcome {
                server: 0,
                result: Ok(items),
            }],
            &mut titles,
            |copies| copies,
            |copies| copies,
        );
    }
    // Now server 1 returns 2 full pages whose TMDB keys all collide with server 0.
    for batch in 0..MAX_CONSECUTIVE_EMPTY_BATCHES {
        let dupes = page_of("s1", batch * PAGE_SIZE, PAGE_SIZE, "srv1");
        let summary = feed.apply_batch(
            vec![BatchOutcome {
                server: 1,
                result: Ok(dupes),
            }],
            &mut titles,
            |copies| copies,
            |copies| copies,
        );
        assert_eq!(summary.added_grid, 0);
    }
    assert!(!feed.has_more());
    assert!(feed.resume_on_scroll());
    assert!(feed.has_more());
}

#[test]
fn upsert_detail_preserves_grid_order_and_deduplicates_copies() {
    let mut feed = FeedState::default();
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(1, None, 0);

    feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(vec![make_movie("m1", Some("101"), "2026-12-16", "srv0")]),
        }],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    let extra = make_movie("m2", Some("202"), "2020-01-01", "srv0");
    let extra_idx = feed.upsert_detail(0, extra, &mut titles, |c| c, |c| c);
    assert_eq!(extra_idx, 1);
    assert_eq!(feed.grid, vec![0]);

    let same_key_other_server = make_movie("m1-b", Some("101"), "2026-12-16", "srv1");
    let existing_idx = feed.upsert_detail(1, same_key_other_server, &mut titles, |c| c, |c| c);
    assert_eq!(existing_idx, 0);
    assert_eq!(titles[0].len(), 2);
    assert_eq!(feed.grid, vec![0]);
}

#[test]
fn responsive_card_layout_absorbs_horizontal_space_and_keeps_proportions() {
    for degenerate in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -40.0] {
        let layout = CardLayout::for_width(degenerate);
        assert_eq!(layout.cols, 1);
        assert_eq!(layout.card_width, TARGET_CARD_WIDTH);
        assert!(layout.poster_height.is_finite() && layout.poster_height > 0.0);
        assert_eq!(
            layout.poster_height,
            (layout.card_width * POSTER_ASPECT_RATIO).round()
        );
        assert_eq!(
            layout.card_height,
            layout.poster_height + CARD_FOOTER_HEIGHT
        );
        assert_eq!(layout.row_stride, layout.card_height + CARD_GAP);
    }

    // Narrow single-column widths stay usable (clamped to MIN_CARD_WIDTH..=MAX_CARD_WIDTH).
    let tiny = CardLayout::for_width(80.0);
    assert_eq!(tiny.cols, 1);
    assert_eq!(tiny.card_width, MIN_CARD_WIDTH);

    let narrow = CardLayout::for_width(140.0);
    assert_eq!(narrow.cols, 1);
    assert_eq!(narrow.card_width, 140.0);
    assert!(narrow.row_width() <= 140.0);

    let single_cap = CardLayout::for_width(327.0);
    assert_eq!(single_cap.cols, 1);
    assert_eq!(single_cap.card_width, MAX_CARD_WIDTH);
    assert!(single_cap.row_width() <= 327.0);

    // Multi-column widths evenly absorb remaining horizontal space between breakpoints
    // with no overflow, approx 2:3 artwork, and constant readable footer reservation.
    let mut sample_widths: Vec<f32> = (328..=1800).step_by(7).map(|w| w as f32).collect();
    sample_widths.extend([
        328.0, 448.0, 499.0, 500.0, 612.0, 671.0, 672.0, 843.0, 844.0, 900.0, 952.0, 1015.0,
        1016.0, 1176.0, 1187.0, 1188.0,
    ]);
    for width in sample_widths {
        let layout = CardLayout::for_width(width);
        assert!(layout.cols >= 2, "width={width}");
        assert!(
            layout.card_width >= TARGET_CARD_WIDTH && layout.card_width <= MAX_CARD_WIDTH,
            "width={width} card_width={}",
            layout.card_width
        );
        let row_w = layout.row_width();
        assert!(
            row_w <= width,
            "horizontal overflow at width={width}: row_w={row_w}"
        );
        let trailing_gap = width - row_w;
        assert!(
            trailing_gap < layout.cols as f32,
            "large trailing gap at width={width}: gap={trailing_gap} cols={}",
            layout.cols
        );
        assert_eq!(
            layout.poster_height,
            (layout.card_width * POSTER_ASPECT_RATIO).round()
        );
        let poster_ratio = layout.poster_height / layout.card_width;
        assert!(
            (1.49..=1.51).contains(&poster_ratio),
            "2:3 movie poster aspect ratio out of range at width={width}: {poster_ratio}"
        );
        assert_eq!(
            layout.card_height - layout.poster_height,
            CARD_FOOTER_HEIGHT
        );
        assert_eq!(layout.row_stride, layout.card_height + CARD_GAP);
    }

    // Within one column band, wider containers produce wider cards; at exact breakpoints
    // column count increments and cards reset cleanly to TARGET_CARD_WIDTH.
    let w900 = CardLayout::for_width(900.0);
    let w952 = CardLayout::for_width(952.0);
    let w1015 = CardLayout::for_width(1015.0);
    let w1016 = CardLayout::for_width(1016.0);
    assert_eq!((w900.cols, w952.cols, w1015.cols, w1016.cols), (5, 5, 5, 6));
    assert!(w900.card_width < w952.card_width && w952.card_width < w1015.card_width);
    assert_eq!(w1016.card_width, TARGET_CARD_WIDTH);
}

#[test]
fn virtualization_bounds_mounted_rows_and_preserves_exact_total_height() {
    assert_eq!(columns_for_width(100.0), 1);
    assert_eq!(columns_for_width(156.0), 1);
    assert_eq!(columns_for_width(327.0), 1);
    assert_eq!(columns_for_width(328.0), 2);
    assert_eq!(columns_for_width(499.0), 2);
    assert_eq!(columns_for_width(500.0), 3);
    assert_eq!(columns_for_width(900.0), 5);
    assert_eq!(columns_for_width(f32::NAN), 1);
    assert_eq!(columns_for_width(f32::INFINITY), 1);

    let total_items: usize = 1_200;
    let viewport_h = 720.0;

    for width in [140.0, 448.0, 612.0, 900.0, 952.0, 1176.0] {
        let layout = CardLayout::for_width(width);
        let total_rows = total_items.div_ceil(layout.cols);
        let expected_total_h =
            total_rows as f32 * layout.card_height + (total_rows - 1) as f32 * CARD_GAP;

        for vis_top in [
            0.0,
            layout.row_stride * 10.0,
            layout.row_stride * 120.0,
            (expected_total_h - viewport_h).max(0.0),
        ] {
            let metrics = GridMetrics {
                grid_width: width,
                viewport_height: viewport_h,
                vis_top,
                vis_bottom: vis_top + viewport_h,
                scroll_y: vis_top,
                max_scroll_y: (expected_total_h - viewport_h).max(0.0),
            };
            let win = compute_window(total_items, metrics);
            assert_eq!(win.layout, layout);
            assert_eq!(win.total_rows, total_rows);
            assert!((win.total_height() - expected_total_h).abs() < 0.01);
            // Mounted cards stay tightly bounded even for 1,200 loaded movies.
            assert!(win.materialized.len() <= win.visible.len() + ROW_OVERSCAN * 2);
            assert!(win.item_range(win.materialized.clone(), total_items).len() <= 50);

            // Top spacer + materialized rows (with inter-row gaps) + bottom spacer == total height.
            let mut rendered_rows_h = 0.0;
            for row in win.materialized.clone() {
                rendered_rows_h += layout.card_height;
                if row + 1 < win.total_rows {
                    rendered_rows_h += CARD_GAP;
                }
            }
            let sum = win.top_spacer() + rendered_rows_h + win.bottom_spacer();
            assert!(
                (sum - expected_total_h).abs() < 0.01,
                "height mismatch at width={width} vis_top={vis_top}: sum={sum} expected={expected_total_h}"
            );
        }
    }
}

#[test]
fn prefetch_trigger_respects_distance_and_duplicate_guards() {
    let base = GridMetrics {
        grid_width: 900.0,
        viewport_height: 700.0,
        vis_top: 0.0,
        vis_bottom: 700.0,
        scroll_y: 0.0,
        max_scroll_y: 3_000.0,
    };
    let base_layout = CardLayout::for_width(base.grid_width);
    let prefetch = base_layout.prefetch_distance();
    assert!((prefetch - base_layout.row_stride * PREFETCH_ROWS).abs() < 0.01);
    assert!(!should_load_more(base, 48, true, false, false));
    assert!(!should_load_more(base, 0, true, false, false));

    let just_above = GridMetrics {
        scroll_y: 3_000.0 - prefetch - 1.0,
        ..base
    };
    assert!(!should_load_more(just_above, 48, true, false, false));

    let near_bottom = GridMetrics {
        scroll_y: 3_000.0 - prefetch + 1.0,
        ..base
    };
    assert!(should_load_more(near_bottom, 48, true, false, false));
    assert!(!should_load_more(near_bottom, 48, false, false, false));
    assert!(!should_load_more(near_bottom, 48, true, true, false));
    assert!(!should_load_more(near_bottom, 48, true, false, true));

    // Prefetch distance scales with responsive row stride (taller cards trigger earlier in px).
    let compact_layout = CardLayout::for_width(448.0);
    let narrow_layout = CardLayout::for_width(120.0);
    assert!(compact_layout.prefetch_distance() > narrow_layout.prefetch_distance());
    let mid_remaining =
        (compact_layout.prefetch_distance() + narrow_layout.prefetch_distance()) * 0.5;
    let compact_mid = GridMetrics {
        grid_width: 448.0,
        scroll_y: 3_000.0 - mid_remaining,
        ..base
    };
    let narrow_mid = GridMetrics {
        grid_width: 120.0,
        scroll_y: 3_000.0 - mid_remaining,
        ..base
    };
    assert!(should_load_more(compact_mid, 48, true, false, false));
    assert!(!should_load_more(narrow_mid, 48, true, false, false));

    // Tall screen where first batch doesn't overflow yet still triggers prefetch.
    let short_list = GridMetrics {
        max_scroll_y: 0.0,
        scroll_y: 0.0,
        ..base
    };
    assert!(should_load_more(short_list, 24, true, false, false));
}

#[test]
fn resize_reanchors_scroll_projects_bottom_detection_and_updates_poster_plan() {
    let total_items: usize = 200;
    let grid: Vec<usize> = (0..total_items).collect();
    let viewport_h = 700.0;
    let header_h = 24.0;

    // Resizing at the top never shifts scroll away from 0.
    let top_wide = GridMetrics {
        grid_width: 952.0,
        viewport_height: viewport_h,
        vis_top: 0.0,
        vis_bottom: viewport_h,
        scroll_y: 0.0,
        max_scroll_y: 10_000.0,
    };
    let top_win = compute_window(total_items, top_wide);
    let (top_narrow, top_scroll) = reanchor_metrics_on_resize(
        total_items,
        &top_win,
        GridMetrics {
            grid_width: 612.0,
            ..top_wide
        },
    );
    assert_eq!(top_scroll, None);
    assert_eq!(top_narrow.scroll_y, 0.0);
    assert!(top_narrow.max_scroll_y > top_wide.max_scroll_y);

    // Narrowing while scrolled to row 20 (item 100) keeps item 100 anchored at the top
    // and projects the taller max_scroll_y so bottom detection does not falsely trigger.
    let wide_layout = CardLayout::for_width(952.0);
    let wide_rows = total_items.div_ceil(wide_layout.cols);
    let wide_total_h =
        wide_rows as f32 * wide_layout.card_height + (wide_rows - 1) as f32 * CARD_GAP;
    let wide_max = (header_h + wide_total_h - viewport_h).max(0.0);
    let wide_vis_top = 20.25 * wide_layout.row_stride;
    let wide_metrics = GridMetrics {
        grid_width: 952.0,
        viewport_height: viewport_h,
        vis_top: wide_vis_top,
        vis_bottom: wide_vis_top + viewport_h,
        scroll_y: header_h + wide_vis_top,
        max_scroll_y: wide_max,
    };
    let wide_win = compute_window(total_items, wide_metrics);
    assert_eq!(wide_win.visible.start, 20);

    let narrow_probe = GridMetrics {
        grid_width: 612.0,
        ..wide_metrics
    };
    let (narrow_metrics, scroll_update) =
        reanchor_metrics_on_resize(total_items, &wide_win, narrow_probe);
    let narrow_layout = CardLayout::for_width(612.0);
    let narrow_win = compute_window(total_items, narrow_metrics);
    let expected_row = 100 / narrow_layout.cols;
    assert_eq!(narrow_win.visible.start, expected_row);
    assert!(
        narrow_win
            .item_range(narrow_win.visible.clone(), total_items)
            .contains(&100)
    );
    assert!(scroll_update.is_some());
    assert!(!should_load_more(
        narrow_metrics,
        total_items,
        true,
        false,
        false
    ));

    // Same-column resize (still 5 cols) still changes RowWindow and keeps row 20 anchored.
    let mid_probe = GridMetrics {
        grid_width: 1010.0,
        ..wide_metrics
    };
    let (mid_metrics, mid_scroll) = reanchor_metrics_on_resize(total_items, &wide_win, mid_probe);
    let mid_win = compute_window(total_items, mid_metrics);
    assert_eq!(mid_win.layout.cols, wide_win.layout.cols);
    assert_ne!(mid_win, wide_win);
    assert_eq!(mid_win.visible.start, 20);
    assert!(mid_scroll.is_some());

    // Widening from the bottom of a narrow grid clamps scroll to the shorter max_scroll_y
    // and keeps bottom prefetch active while sidebar posters remain pinned.
    let narrow_total_h = narrow_win.total_height();
    let narrow_max = (header_h + narrow_total_h - viewport_h).max(0.0);
    let narrow_bottom = GridMetrics {
        grid_width: 612.0,
        viewport_height: viewport_h,
        vis_top: (narrow_max - header_h).max(0.0),
        vis_bottom: (narrow_max - header_h).max(0.0) + viewport_h,
        scroll_y: narrow_max,
        max_scroll_y: narrow_max,
    };
    let narrow_bottom_win = compute_window(total_items, narrow_bottom);
    let (widened_bottom, widened_scroll) = reanchor_metrics_on_resize(
        total_items,
        &narrow_bottom_win,
        GridMetrics {
            grid_width: 1176.0,
            ..narrow_bottom
        },
    );
    assert!(widened_scroll.is_some());
    assert!(widened_bottom.scroll_y <= widened_bottom.max_scroll_y + 0.01);
    assert!(should_load_more(
        widened_bottom,
        total_items,
        true,
        false,
        false
    ));

    let widened_win = compute_window(total_items, widened_bottom);
    let plan = plan_poster_targets(Some(5), &[12], &grid, &widened_win);
    assert!(plan.pinned.contains(&5));
    assert!(plan.pinned.contains(&12));
    assert!(plan.retain.contains(&(total_items - 1)));
}

#[test]
fn poster_plan_prioritizes_sidebar_then_visible_and_cache_stays_bounded() {
    let grid: Vec<usize> = (0..200).collect();
    let stride = CardLayout::for_width(900.0).row_stride;
    let win = compute_window(
        grid.len(),
        GridMetrics {
            grid_width: 900.0, // 5 columns
            viewport_height: 560.0,
            vis_top: stride * 10.0,
            vis_bottom: stride * 10.0 + 560.0,
            scroll_y: stride * 10.0,
            max_scroll_y: stride * 38.0,
        },
    );
    let plan = plan_poster_targets(Some(50), &[199, 50, 2], &grid, &win);
    // Priority order: selected (50), then continuing (199, 2), then visible row 10 (51..).
    assert_eq!(plan.priority_fetch[0], 50);
    assert_eq!(plan.priority_fetch[1], 199);
    assert_eq!(plan.priority_fetch[2], 2);
    assert_eq!(plan.priority_fetch[3], 51);
    // Deduplicated: 50 appears once even though selected, continuing, and visible.
    assert_eq!(plan.priority_fetch.iter().filter(|&&i| i == 50).count(), 1);
    // Far off-screen indices are neither fetched nor retained.
    assert!(!plan.retain.contains(&0));
    assert!(!plan.retain.contains(&150));

    let mut cache = PosterCache::new(12);
    for idx in 0..25 {
        let _ = cache.insert(idx, idx as u32, &plan.retain, &plan.pinned);
    }
    assert!(cache.len() <= 12);

    // Pinned entries survive pruning while off-screen entries are evicted immediately.
    let _ = cache.insert(50, 50, &plan.retain, &plan.pinned);
    let _ = cache.insert(199, 199, &plan.retain, &plan.pinned);
    let evicted = cache.prune(&plan.retain, &plan.pinned);
    assert_eq!(cache.get(50), Some(&50));
    assert_eq!(cache.get(199), Some(&199));
    assert!(cache.len() <= 12);
    assert!(!evicted.contains(&50));
    assert!(!evicted.contains(&199));

    cache.mark_failed(77);
    assert!(cache.is_failed(77));
    let drained = cache.clear();
    assert!(!drained.is_empty());
    assert_eq!(cache.len(), 0);
    assert!(!cache.is_failed(77));
}

#[gpui::test]
fn sign_in_fades_once_after_loading_and_respects_motion_preferences(cx: &mut TestAppContext) {
    cx.update(|cx| hik_gpui::init(cx, Default::default()));
    let (session, cx) = cx.add_window_view(Session::new);
    cx.update(|_, app| {
        session.update(app, |v, cx| {
            let mut ui = HikUiState::snapshot(cx);
            ui.reduced_motion = false;
            let start = Instant::now();
            let duration = ui.motion.content_fade.duration;
            let library = &mut v.library;
            assert_eq!(library.entry_opacity(ui, true, start), Some(1.));
            library.begin_sign_in_fade(ui);
            assert_eq!(library.entry_opacity(ui, true, start + duration * 10), None);
            let ready = start + duration * 12;
            assert_eq!(library.entry_opacity(ui, false, ready), Some(0.));
            let halfway = library
                .entry_opacity(ui, false, ready + duration / 2)
                .unwrap();
            assert!(halfway > 0. && halfway < 1.);
            assert_eq!(library.entry_opacity(ui, false, ready + duration), Some(1.));
            assert_eq!(library.entry_opacity(ui, true, ready + duration), Some(1.));
            assert!(library.sign_in_fade.is_none());

            library.begin_sign_in_fade(ui);
            ui.reduced_motion = true;
            assert_eq!(library.entry_opacity(ui, false, ready), Some(1.));
            assert!(library.sign_in_fade.is_none());
            ui.reduced_motion = false;
            library.begin_sign_in_fade(ui);
            assert_eq!(library.entry_opacity(ui, false, ready), Some(0.));
            ui.theme_revision += 1;
            assert_eq!(
                library.entry_opacity(ui, false, ready + duration / 3),
                Some(1.)
            );
        })
    });
}

#[gpui::test]
fn continue_watching_uses_separate_focus_handles_and_library_return_restores_scroll(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| hik_gpui::init(cx, Default::default()));
    let (session, cx) = cx.add_window_view(Session::new);
    cx.update(|w, app| {
        session.update(app, |v, cx| {
            v.page = PageId::Library;
            v.library.feed.reset(1, None, 0);
            let movies = page_of("m", 0, 30, "srv0");
            v.library.feed.apply_batch(
                vec![BatchOutcome {
                    server: 0,
                    result: Ok(movies),
                }],
                &mut v.library.titles,
                |copies| Title { copies },
                |title| &mut title.copies,
            );
            // Update resume on a deep title (past batch 0) and confirm it enters Continue Watching
            // while remaining in the main grid.
            v.library.selected = 26;
            v.library.update_resume(0, 125.0);
            assert_eq!(v.library.continuing, vec![(26, 0)]);
            assert!(v.library.feed.in_grid.contains(&26));
            // End-of-stream can arrive before the final position sample.
            v.library.update_resume_at(26, 0, 125., true);
            assert!(v.library.continuing.is_empty());
            assert!(v.library.titles[26].copies[0].1.played);
            assert_eq!(v.library.titles[26].copies[0].1.resume, 0.);
            v.library.update_resume(0, 125.);

            v.sync_after_data_change(w, cx);
            let card_handle = v.library.card_focus.get(&26).unwrap().handle.clone();
            let continue_handle = v.library.continue_focus.get(&26).unwrap().clone();
            assert_ne!(card_handle, continue_handle);

            // Simulate leaving Library while an incremental batch was in flight,
            // then returning after navigation reset canvas_scroll to 0.
            v.library.saved_scroll.set(gpui::point(px(0.), px(-900.)));
            v.library.loading_more_epoch = Some(v.epoch);
            v.go(PageId::Connect, cx);
            v.go(PageId::Library, cx);
            assert_eq!(v.library.scroll.offset().y, px(0.));

            v.library_return(w, cx);
            assert_eq!(v.library.last_rendered_epoch, v.epoch);
            assert_eq!(v.library.loading_more_epoch, None);
            assert_eq!(v.library.scroll.offset().y, px(-900.));
            v.library.restore_focus(w, cx);
            assert_eq!(v.library.scroll.offset().y, px(-900.));
        });
    });
}

#[gpui::test]
fn resize_preserves_scroll_anchor_focus_and_sidebar_selection(cx: &mut TestAppContext) {
    cx.update(|cx| hik_gpui::init(cx, Default::default()));
    let (session, cx) = cx.add_window_view(Session::new);
    cx.update(|w, app| {
        session.update(app, |v, cx| {
            v.page = PageId::Library;
            v.library.feed.reset(1, None, 0);
            let movies = page_of("r", 0, 120, "srv0");
            v.library.feed.apply_batch(
                vec![BatchOutcome {
                    server: 0,
                    result: Ok(movies),
                }],
                &mut v.library.titles,
                |copies| Title { copies },
                |title| &mut title.copies,
            );
            v.library.selected = 52;
            v.library.last_rendered_epoch = v.epoch;

            let wide_layout = CardLayout::for_width(952.0);
            let wide_rows = 120usize.div_ceil(wide_layout.cols);
            let wide_total_h =
                wide_rows as f32 * wide_layout.card_height + (wide_rows - 1) as f32 * CARD_GAP;
            let header_h = 20.0;
            let viewport_h = 700.0;
            let wide_vis_top = wide_layout.row_stride * 10.0;
            let wide_metrics = GridMetrics {
                grid_width: 952.0,
                viewport_height: viewport_h,
                vis_top: wide_vis_top,
                vis_bottom: wide_vis_top + viewport_h,
                scroll_y: header_h + wide_vis_top,
                max_scroll_y: (header_h + wide_total_h - viewport_h).max(0.0),
            };
            v.library
                .scroll
                .set_offset(gpui::point(px(0.), px(-wide_metrics.scroll_y)));
            v.sync_library_viewport(v.library.generation, wide_metrics, false, w, cx);
            assert_eq!(v.library.window.layout, wide_layout);
            let focus_before = v.library.card_focus.get(&52).unwrap().handle.clone();
            w.focus(&focus_before, cx);
            assert!(focus_before.is_focused(w));

            // Resize narrower (e.g. sidebar opens or window narrows to 3 columns).
            let narrow_metrics = GridMetrics {
                grid_width: 612.0,
                ..wide_metrics
            };
            v.sync_library_viewport(v.library.generation, narrow_metrics, false, w, cx);
            let narrow_layout = CardLayout::for_width(612.0);
            assert_eq!(v.library.window.layout, narrow_layout);
            assert_eq!(narrow_layout.cols, 3);
            let visible_items = v
                .library
                .window
                .item_range(v.library.window.visible.clone(), v.library.feed.grid.len());
            assert!(visible_items.contains(&50));
            assert!(visible_items.contains(&52));
            assert_eq!(v.library.selected, 52);
            let focus_after = v.library.card_focus.get(&52).unwrap().handle.clone();
            assert_eq!(focus_before, focus_after);
            assert!(focus_after.is_focused(w));

            let expected_scroll_y =
                header_h + (50 / narrow_layout.cols) as f32 * narrow_layout.row_stride;
            assert!(((-f32::from(v.library.scroll.offset().y)) - expected_scroll_y).abs() < 1.0);
            assert_eq!(v.library.saved_scroll.get(), v.library.scroll.offset());

            // Returning to Library after navigation restores both the reanchored scroll and focus.
            v.library.scroll.set_offset(Default::default());
            v.go(PageId::Connect, cx);
            v.go(PageId::Library, cx);
            v.library_return(w, cx);
            v.library.restore_focus(w, cx);
            assert!(((-f32::from(v.library.scroll.offset().y)) - expected_scroll_y).abs() < 1.0);
            assert!(v.library.card_focus.get(&52).unwrap().handle.is_focused(w));
        });
    });
}

#[cfg(debug_assertions)]
fn library_with_cards(cx: &mut TestAppContext) -> (Entity<Session>, &mut gpui::VisualTestContext) {
    let (session, cx) = crate::tests::setup(cx);
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| {
        session.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            v.library.feed.reset(1, None, 0);
            v.library.feed.apply_batch(
                vec![BatchOutcome {
                    server: 0,
                    result: Ok(page_of("library", 0, 80, "srv0")),
                }],
                &mut v.library.titles,
                |copies| Title { copies },
                |t| &mut t.copies,
            );
            v.library.titles[0].copies[0].1.resume = 1800.;
            v.library.last_rendered_epoch = v.epoch;
            v.sync_after_data_change(w, cx);
        })
    });
    (session, cx)
}

#[cfg(debug_assertions)]
#[gpui::test]
fn library_viewport_tracks_the_grid_across_matte_and_glass(cx: &mut TestAppContext) {
    use hik_gpui::tokens::ThemeId;

    let (session, cx) = library_with_cards(cx);
    let draw = |cx: &mut gpui::VisualTestContext| {
        for _ in 0..3 {
            cx.update(|w, app| w.draw(app).clear(app));
            cx.run_until_parked();
        }
    };
    for theme in [
        ThemeId::Obsidian,
        ThemeId::GlassLight,
        ThemeId::GlassDark,
        ThemeId::Obsidian,
    ] {
        cx.update(|_, app| HikUiState::set_theme(app, theme));
        draw(cx);
        let tools = cx.debug_bounds("browse-tools").unwrap();
        let grid = cx.debug_bounds("browse-results-viewport").unwrap();
        assert_eq!(grid, cx.debug_bounds("browse-canvas").unwrap());
        assert!(cx.debug_bounds("hi-canvas-scroll-viewport").is_none());
        assert_eq!(tools.top(), grid.top());
        assert!(cx.debug_bounds("library-card-0").unwrap().top() > tools.bottom());
        assert_eq!(
            session.read_with(cx, |v, _| v.discovery.height),
            grid.size.height.as_f32()
        );
        if theme.is_glass() {
            assert_eq!(
                grid.top(),
                cx.debug_bounds("window-toolbar").unwrap().bottom()
            );
        }
        let shell_offset = session.read_with(cx, |v, _| v.shell.canvas_scroll().offset());
        for y in [-170., 0.] {
            session.update(cx, |v, cx| {
                v.library.scroll.set_offset(gpui::point(px(0.), px(y)));
                cx.notify();
            });
            draw(cx);
            assert_eq!(cx.debug_bounds("browse-tools"), Some(tools));
            assert_eq!(
                session.read_with(cx, |v, _| v.library.scroll.offset().y),
                px(y)
            );
            assert_eq!(
                session.read_with(cx, |v, _| v.shell.canvas_scroll().offset()),
                shell_offset
            );
            assert_eq!(
                cx.debug_bounds("canvas-scroll-edge").is_some(),
                theme.is_glass() && y < 0.,
                "{theme:?}, y = {y}"
            );
        }
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn library_cards_fill_each_row_and_scroll_under_a_fixed_toolbar(cx: &mut TestAppContext) {
    let (session, cx) = library_with_cards(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    let mut width = px(0.);
    for x in [1240., 1275.] {
        cx.simulate_resize(gpui::size(px(x), px(760.)));
        for _ in 0..3 {
            draw(cx);
            cx.run_until_parked();
        }
        let first = cx.debug_bounds("library-card-0").unwrap();
        assert!(first.size.width > width);
        width = first.size.width;
        let pill = cx.debug_bounds("movie-0-0-progress").unwrap();
        assert!(pill.top() > first.bottom() - px(20.) && pill.bottom() < first.bottom());
        assert!(cx.debug_bounds("add").is_none());
        let left = cx.debug_bounds("servers").unwrap();
        assert!(cx.debug_bounds("toolbar-refresh").is_some());
        assert!(cx.debug_bounds("refresh").is_none());
        let filter = cx.debug_bounds("library-filters").unwrap();
        let search = cx.debug_bounds("search").unwrap();
        assert!(left.right() < filter.left() && filter.right() <= search.left());
        assert!(first.top() > search.bottom());
    }
    let toolbar = cx.debug_bounds("browse-tools").unwrap();
    cx.update(|_, app| {
        session.update(app, |v, cx| {
            v.library.scroll.set_offset(gpui::point(px(0.), px(-450.)));
            cx.notify();
        })
    });
    draw(cx);
    assert_eq!(cx.debug_bounds("browse-tools"), Some(toolbar));
    assert!(session.read_with(cx, |v, _| v.library.scroll.offset().y < px(-400.)));
    cx.update(|w, app| session.update(app, |v, cx| v.connection_settings(w, cx)));
    draw(cx);
    let tab = cx.debug_bounds("settings-cat-jellyfin").unwrap().center();
    cx.simulate_click(tab, Default::default());
    draw(cx);
    let add = cx.debug_bounds("add-jellyfin").unwrap().center();
    cx.simulate_click(add, Default::default());
    draw(cx);
    assert!(session.read_with(cx, |v, cx| v.page == PageId::Library
        && v.settings.read(cx).is_open()
        && v.library.scroll.offset().y < px(-400.)));
}

#[test]
fn mixed_library_all_movies_tv_filter_and_stable_multi_server_merge() {
    let mut feed = FeedState::default();
    assert_eq!(feed.kind, LibraryKind::All);
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(2, None, 0);

    let mut s0_b0 = Vec::with_capacity(PAGE_SIZE);
    for n in 0..PAGE_SIZE {
        let month_index = n / 28;
        let year = 2026 - (month_index / 12);
        let month = 12 - (month_index % 12);
        let day = 28 - (n % 28);
        let added = format!("{year:04}-{month:02}-{day:02}");
        if n % 2 == 0 {
            s0_b0.push(make_series(
                &format!("s0-tv-{n}"),
                &format!("Series {n}"),
                Some(&(50_000 + n).to_string()),
                &added,
                "srv0",
            ));
        } else {
            s0_b0.push(make_movie(
                &format!("s0-mv-{n}"),
                Some(&(50_000 + n).to_string()),
                &added,
                "srv0",
            ));
        }
    }
    let s1_b0 = vec![
        make_series("s1-tv-dup", "Series 0", Some("50000"), "2026-12-26", "srv1"),
        make_movie("s1-mv-dup", Some("50001"), "2026-12-25", "srv1"),
        make_series(
            "s1-tv-only",
            "Exclusive Show",
            Some("99001"),
            "2026-12-24",
            "srv1",
        ),
        make_series(
            "s1-tv-archive",
            "Archive Show",
            Some("99002"),
            "1999-01-01",
            "srv1",
        ),
    ];
    let first = feed.apply_batch(
        vec![
            BatchOutcome {
                server: 0,
                result: Ok(s0_b0),
            },
            BatchOutcome {
                server: 1,
                result: Ok(s1_b0),
            },
        ],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert!(first.errors.is_empty());
    // Archive show waits behind server 0's frontier while mixed movies + TV enter together.
    assert_eq!(feed.grid.len(), PAGE_SIZE + 1);
    assert!(titles[feed.grid[0]][0].1.is_series());
    assert_eq!(titles[feed.grid[0]].len(), 2);
    assert!(!titles[feed.grid[1]][0].1.is_series());
    assert_eq!(titles[feed.grid[1]].len(), 2);
    assert_eq!(feed.next_requests(), vec![(0, PAGE_SIZE)]);

    let prefix_before = feed.grid.clone();
    let s0_b1 = vec![make_movie("s0-last", Some("50999"), "2020-01-01", "srv0")];
    let second = feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(s0_b1),
        }],
        &mut titles,
        |copies| copies,
        |copies| copies,
    );
    assert_eq!(second.added_grid, 2);
    assert_eq!(&feed.grid[..prefix_before.len()], prefix_before.as_slice());
    assert_eq!(titles[*feed.grid.last().unwrap()][0].1.id, "s1-tv-archive");
    assert!(!feed.has_more());

    // Client-side kind guard keeps Movies, TV and All strictly scoped and excludes loose episodes.
    let mixed = vec![
        make_movie("m1", Some("1"), "2026-12-16", "srv0"),
        make_series("t1", "Severance", Some("2"), "2026-12-15", "srv0"),
        make_episode(
            "e1",
            "Episode 1",
            Some("t1"),
            Some(1),
            Some(1),
            Some("3"),
            0.,
            "",
            "srv0",
        ),
    ];
    for (kind, expected_ids) in [
        (LibraryKind::All, vec!["m1", "t1"]),
        (LibraryKind::Movies, vec!["m1"]),
        (LibraryKind::Tv, vec!["t1"]),
    ] {
        let mut kind_feed = FeedState::default();
        kind_feed.reset(1, None, 0);
        kind_feed.kind = kind;
        let mut kind_titles: Vec<Vec<MovieCopy>> = Vec::new();
        kind_feed.apply_batch(
            vec![BatchOutcome {
                server: 0,
                result: Ok(mixed.clone()),
            }],
            &mut kind_titles,
            |c| c,
            |c| c,
        );
        let ids: Vec<&str> = kind_feed
            .grid
            .iter()
            .map(|&i| kind_titles[i][0].1.id.as_str())
            .collect();
        assert_eq!(ids, expected_ids, "kind={kind:?}");
    }
}

#[test]
fn series_and_episodes_never_coalesce_with_movies_or_each_other() {
    let mut feed = FeedState::default();
    let mut titles: Vec<Vec<MovieCopy>> = Vec::new();
    feed.reset(1, None, 0);

    let film = make_movie("film-42", Some("42"), "2026-12-16", "srv0");
    let mut show = make_series("show-42", "Show 42", Some("42"), "2026-12-15", "srv0");
    let mut ep1 = make_episode(
        "ep-1",
        "Spoiler One",
        Some("show-42"),
        Some(1),
        Some(1),
        Some("42"),
        120.,
        "2026-12-16T10:00:00Z",
        "srv0",
    );
    let mut ep2 = make_episode(
        "ep-2",
        "Spoiler Two",
        Some("show-42"),
        Some(1),
        Some(2),
        Some("42"),
        240.,
        "2026-12-16T11:00:00Z",
        "srv0",
    );
    // Force colliding raw keys to verify FeedState separates media kinds and episode slots.
    show.key = film.key.clone();
    ep1.key = film.key.clone();
    ep2.key = film.key.clone();

    feed.apply_batch(
        vec![BatchOutcome {
            server: 0,
            result: Ok(vec![film, show]),
        }],
        &mut titles,
        |c| c,
        |c| c,
    );
    assert_eq!(feed.grid.len(), 2);
    assert_eq!(titles.len(), 2);
    assert!(!titles[0][0].1.is_series());
    assert!(titles[1][0].1.is_series());

    let continuing = feed.merge_resumes(
        vec![(0, ep1.clone()), (0, ep2.clone())],
        &mut titles,
        |c| c,
        |c| c,
    );
    assert_eq!(continuing.len(), 2);
    assert_eq!(titles.len(), 4);
    assert_eq!(feed.grid.len(), 2);
    assert_ne!(continuing[0].0, continuing[1].0);
    assert!(titles[continuing[0].0][0].1.is_episode());
    assert!(titles[continuing[1].0][0].1.is_episode());

    let mut ep1_updated = ep1;
    ep1_updated.resume = 360.;
    let ep1_idx = feed.upsert_detail(0, ep1_updated, &mut titles, |c| c, |c| c);
    assert_eq!(titles.len(), 4);
    assert_eq!(feed.grid.len(), 2);
    assert_eq!(titles[ep1_idx][0].1.id, "ep-1");
    assert_eq!(titles[ep1_idx][0].1.resume, 360.);
    let other = make_episode(
        "ep-1",
        "One",
        Some("show-42"),
        Some(1),
        Some(1),
        Some("42"),
        45.,
        "2026-12-16T12:00:00Z",
        "srv1",
    );
    feed.merge_resumes(vec![(1, other.clone())], &mut titles, |c| c, |c| c);
    let other_idx = feed.upsert_detail(1, other, &mut titles, |c| c, |c| c);
    assert_ne!(other_idx, ep1_idx);
    assert_eq!(titles[other_idx].len(), 1);
    assert_eq!(titles[other_idx][0].0, 1);
    assert_eq!(titles[ep1_idx][0].1.resume, 360.);
}

#[test]
fn continue_watching_episodes_hide_spoilers_use_series_poster_and_skip_cinema() {
    let show = make_series("show-1", "Severance", Some("95396"), "2026-12-16", "srv0");
    let mut ep = make_episode(
        "ep-3",
        "Spoiler: The Finale Twist",
        Some("show-1"),
        Some(1),
        Some(3),
        Some("777"),
        600.,
        "2026-12-16T20:00:00Z",
        "srv0",
    );
    let mut film = make_movie("film-1", Some("101"), "2026-12-16", "srv0");

    let (primary, secondary) = continue_labels(Some("Severance"), &ep);
    assert_eq!(primary, "Severance");
    assert_eq!(secondary, "S01E03 · Resume 10:00");
    assert!(!primary.contains("Spoiler") && !secondary.contains("Spoiler"));

    let (fallback_primary, fallback_secondary) = continue_labels(None, &ep);
    assert_eq!(fallback_primary, "TV · S01E03");
    assert_eq!(fallback_secondary, "Resume 10:00");
    assert!(!fallback_primary.contains("Spoiler") && !fallback_secondary.contains("Spoiler"));

    // `Server::resume_movies()` formats episode display names as "{Series} · S01E03 · {Episode}".
    // Strip the trailing episode name so only the series title and code ever appear.
    assert_eq!(series_name_from_episode_title(&ep), None);
    let mut formatted = ep.clone();
    formatted.title = "Severance · S01E03 · In Perpetuity".into();
    assert_eq!(
        series_name_from_episode_title(&formatted),
        Some("Severance")
    );
    let (parsed_primary, parsed_secondary) =
        continue_labels(series_name_from_episode_title(&formatted), &formatted);
    assert_eq!(parsed_primary, "Severance");
    assert_eq!(parsed_secondary, "S01E03 · Resume 10:00");
    assert!(
        !parsed_primary.contains("In Perpetuity") && !parsed_secondary.contains("In Perpetuity")
    );
    formatted.title = "Severance · S01E03".into();
    assert_eq!(
        series_name_from_episode_title(&formatted),
        Some("Severance")
    );
    formatted.title = "S01E03 · In Perpetuity".into();
    assert_eq!(series_name_from_episode_title(&formatted), None);
    formatted.title = "Fake · S01E030".into();
    assert_eq!(series_name_from_episode_title(&formatted), None);
    let mut film_like = film.clone();
    film_like.title = "Severance · S01E03 · In Perpetuity".into();
    assert_eq!(series_name_from_episode_title(&film_like), None);

    assert_eq!(poster_target_id(&ep), Some("show-1"));
    assert_eq!(poster_target_id(&show), Some("show-1"));
    ep.series_id = None;
    assert_eq!(poster_target_id(&ep), None);

    // Cinema Mode prompt applies only to unwatched movies, never series or episodes.
    assert!(should_prompt_cinema(true, &film));
    assert!(!should_prompt_cinema(false, &film));
    film.resume = 30.;
    assert!(!should_prompt_cinema(true, &film));
    assert!(!should_prompt_cinema(true, &show));
    ep.resume = 0.;
    assert!(!should_prompt_cinema(true, &ep));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn series_index_and_series_names_resolve_episode_metadata_in_constant_time(
    cx: &mut TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    let mut series = Movie::parse(
        &json!({
            "Id": "show-42",
            "Name": "Severance",
            "Type": "Series",
            "Overview": "Lumon Industries mystery.",
            "BackdropImageTags": ["bg-tag"],
            "ImageTags": {"Primary": "p-tag"}
        }),
        "srv:u",
    )
    .unwrap();
    series.has_poster = true;
    let episode = Movie::parse(
        &json!({
            "Id": "ep-42-1",
            "Name": "Severance · S01E01 · Good News About Hell",
            "Type": "Episode",
            "SeriesId": "show-42",
            "ParentIndexNumber": 1,
            "IndexNumber": 1,
            "RunTimeTicks": 30_000_000_000u64,
            "UserData": {"PlaybackPositionTicks": 5_000_000_000u64}
        }),
        "srv:u",
    )
    .unwrap();
    cx.update(|_, app| {
        view.update(app, |v, _| {
            v.library.titles = vec![
                Title {
                    copies: vec![(0, series.clone())],
                },
                Title {
                    copies: vec![(0, episode.clone())],
                },
            ];
            v.library.remember_series_names();
            v.library.continuing = vec![(1, 0)];
            v.library.titles[1].copies[0].1.played = true;
            assert_eq!(v.library.resume_season("srv:u", "show-42"), Some(1));
            assert_eq!(v.library.resume_season("srv:guest", "show-42"), None);
            assert_eq!(v.library.resume_season("srv:u", "other"), None);
            v.library.titles[1].copies[0].1.resume = 0.;
            assert_eq!(v.library.resume_season("srv:u", "show-42"), None);
            assert_eq!(v.library.series_index.get(&(0, "show-42".into())), Some(&0));
            assert_eq!(v.library.series_title_for(0, &episode), Some("Severance"));
            assert_eq!(
                v.library.series_overview_for(0, &episode),
                Some("Lumon Industries mystery.")
            );
            assert_eq!(
                v.library.rail_backdrop_target(1),
                Some((0, "show-42".into(), "Backdrop"))
            );
            // series_names HashMap takes precedence before any title scan, even if titles are cleared.
            v.library.titles.clear();
            v.library.series_index.clear();
            assert_eq!(v.library.series_title_for(0, &episode), Some("Severance"));
        });
    });
}

#[gpui::test]
fn insert_episode_and_series_sources_preserve_grid_and_return_to_series(cx: &mut TestAppContext) {
    let (session, cx) = crate::tests::setup(cx);
    cx.update(|w, app| {
        session.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            v.library.feed.reset(1, None, 0);
            let film = make_movie("m-1", Some("100"), "2026-12-16", "srv0");
            let show = make_series("s-1", "Severance", Some("95396"), "2026-12-15", "srv0");
            v.library.feed.apply_batch(
                vec![BatchOutcome {
                    server: 0,
                    result: Ok(vec![film, show]),
                }],
                &mut v.library.titles,
                |copies| Title { copies },
                |t| &mut t.copies,
            );
            v.library.selected = 0;
            assert_eq!(v.library.feed.grid, vec![0, 1]);

            v.go(PageId::Series, cx);
            let ep = make_episode(
                "ep-1",
                "Good News About Hell",
                Some("s-1"),
                Some(1),
                Some(1),
                Some("501"),
                0.,
                "",
                "srv0",
            );
            let ep_idx = v.insert_episode(0, ep.clone(), cx);
            assert_eq!(ep_idx, 2);
            assert_eq!(v.library.feed.grid, vec![0, 1]);
            assert!(!v.library.feed.in_grid.contains(&ep_idx));

            let mut updated = ep;
            updated.resume = 900.;
            assert_eq!(v.insert_episode(0, updated, cx), ep_idx);
            assert_eq!(v.library.titles.len(), 3);
            assert_eq!(v.library.titles[ep_idx].copies[0].1.resume, 900.);
            assert_eq!(v.library.feed.grid, vec![0, 1]);

            v.show_sources(ep_idx, w, cx);
            assert!(v.page == PageId::Sources);
            assert!(v.sources_open());
            assert!(v.displayed_page() == PageId::Series);
            assert_eq!(v.library.selected, ep_idx);
            assert_eq!(v.library.rating_id(), None);

            v.close_sources(w, cx);
            assert!(v.page == PageId::Series);
            assert!(!v.sources_open());
            assert!(v.displayed_page() == PageId::Series);
            assert_eq!(v.library.selected, 0);
            assert_eq!(v.library.feed.grid, vec![0, 1]);
        });
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn library_kind_filter_and_spoiler_free_continue_watching_preserve_context(
    cx: &mut TestAppContext,
) {
    let (session, cx) = crate::tests::setup(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let ep = make_episode(
        "ep-3",
        "Spoiler: The Finale Twist",
        Some("show-1"),
        Some(1),
        Some(3),
        Some("777"),
        600.,
        "2026-12-16T20:00:00Z",
        "srv0",
    );
    cx.update(|w, app| {
        session.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            assert_eq!(v.library.selected_kind(cx), LibraryKind::All);
            v.library.feed.reset(1, None, 0);
            let show = make_series("show-1", "Severance", Some("95396"), "2026-12-16", "srv0");
            let film = make_movie("film-1", Some("101"), "2026-12-15", "srv0");
            v.library.feed.apply_batch(
                vec![BatchOutcome {
                    server: 0,
                    result: Ok(vec![show, film]),
                }],
                &mut v.library.titles,
                |copies| Title { copies },
                |t| &mut t.copies,
            );
            v.library.continuing = v.library.feed.merge_resumes(
                vec![(0, ep.clone())],
                &mut v.library.titles,
                |copies| Title { copies },
                |t| &mut t.copies,
            );
            v.library.remember_series_names();
            v.library.selected = 0;
            v.library.last_rendered_epoch = v.epoch;
            v.sync_after_data_change(w, cx);
            assert_eq!(v.library.rating_id(), None);
        });
    });
    draw(cx);
    assert!(cx.debug_bounds("library-kind").is_some());
    let kinds = cx.debug_bounds("library-kind-bar").unwrap();
    let filters = cx.debug_bounds("library-filters").unwrap();
    assert!(kinds.right() <= filters.left() && kinds.center().y == filters.center().y);
    assert!(cx.debug_bounds("open-series").is_some());
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        for expected in ["All", "Movies", "TV", "View series", "Severance", "S01E03"] {
            assert!(tree.contains(expected), "missing {expected} in a11y tree");
        }
        assert!(!tree.contains("Spoiler: The Finale Twist"));
        assert!(!tree.contains("hidden villain"));
    });

    // Switching All -> TV preserves active search text, local filters, and cached series names.
    let kind_filter = cx.update(|_, app| {
        session.update(app, |v, cx| {
            v.discovery.local_filters.rating = Some(750);
            v.library
                .search
                .update(cx, |s, cx| s.set_text("Severance", cx));
            v.library.kind_filter.clone()
        })
    });
    cx.update(|_, app| {
        kind_filter.update(app, |k, cx| {
            k.set_selected("tv", cx);
            cx.emit(SegmentedChanged { id: "tv".into() });
        });
    });
    cx.run_until_parked();
    cx.update(|_, app| {
        let v = session.read(app);
        assert_eq!(v.library.selected_kind(app), LibraryKind::Tv);
        assert_eq!(v.library.kind, LibraryKind::Tv);
        assert_eq!(v.library.feed.kind, LibraryKind::Tv);
        assert_eq!(v.library.search.read(app).text(), "Severance");
        assert_eq!(v.library.query, "Severance");
        assert_eq!(v.discovery.local_filters.rating, Some(750));
        assert_eq!(v.library.feed.filters.rating, Some(750));
        assert_eq!(v.library.series_title_for(0, &ep), Some("Severance"));
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn sidebar_section_disclosure_and_continue_rows_toggle_and_open_sources(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(gpui::size(px(1380.), px(960.)));
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            let mut films = page_of("film", 0, 2, "one");
            films[1].resume = 120.;
            films[1].duration = 240.;
            v.library.titles = films
                .into_iter()
                .map(|m| Title {
                    copies: vec![(0, m)],
                })
                .collect();
            v.library.continuing = vec![(1, 0)];
            v.ensure_continue_focus(cx);
        });
    });
    draw(cx);
    let row_id = "continue-0-1-0";
    assert!(cx.debug_bounds("rail-continuing-section").is_some());
    assert!(cx.debug_bounds(row_id).is_some());

    // Collapsing the HIK section disclosure hides the HikSidebarItem rows.
    let toggle = cx.debug_bounds("rail-continuing-section").unwrap().center();
    cx.simulate_click(toggle, Default::default());
    draw(cx);
    assert!(cx.debug_bounds(row_id).is_none());

    // Expanding restores the row, and clicking it opens the source picker overlay.
    let toggle = cx.debug_bounds("rail-continuing-section").unwrap().center();
    cx.simulate_click(toggle, Default::default());
    draw(cx);
    let row = cx.debug_bounds(row_id).unwrap().center();
    cx.simulate_click(row, Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, cx| v.shell.overlays().has_modal(cx)));

    // Dismiss modal and verify wide sidebar toggle persists via ShellHost::sidebar_preference_changed.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.preferences.snapshot().sidebar_collapsed));
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        });
    });
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.preferences.snapshot().sidebar_collapsed));
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        });
    });
    draw(cx);
    assert!(!view.read_with(cx, |v, _| v.preferences.snapshot().sidebar_collapsed));
}

#[test]
fn poster_cache_remap_preserves_shared_assets_and_drops_only_unreferenced() {
    let mut cache: PosterCache<(u64, &'static str)> = PosterCache::new(8);
    let retain = HashSet::from([0, 1, 2]);
    let _ = cache.insert(0, (100, "series-art"), &retain, &retain);
    let _ = cache.insert(1, (200, "movie-art"), &retain, &retain);
    // Simulate a shared texture ID between a Series (0) and its Episode (2).
    let _ = cache.insert(2, (100, "series-art"), &retain, &retain);

    // Switching All -> Movies drops Series (0) while keeping Episode (new 0) and Movie (new 1).
    let old_keys = |i: usize| match i {
        0 => Some("show-1"),
        1 => Some("movie-1"),
        2 => Some("show-1"),
        _ => None,
    };
    let new_keys = |i: usize| match i {
        0 => Some("show-1"),
        1 => Some("movie-1"),
        _ => None,
    };
    let evicted = cache.remap(3, 2, old_keys, new_keys, |v| v.0);
    assert!(
        evicted.is_empty(),
        "shared asset must not be evicted while still kept"
    );
    assert_eq!(cache.get(0), Some(&(100, "series-art")));
    assert_eq!(cache.get(1), Some(&(200, "movie-art")));

    // Dropping both entries that reference asset 100 evicts it exactly once.
    let evicted = cache.remap(
        2,
        1,
        |i| {
            if i == 0 {
                Some("show-1")
            } else {
                Some("movie-1")
            }
        },
        |_| Some("movie-1"),
        |v| v.0,
    );
    assert_eq!(evicted, vec![(100, "series-art")]);
    assert_eq!(cache.get(0), Some(&(200, "movie-art")));
}

#[gpui::test]
fn direct_play_hydrates_slim_library_movie_and_filters_forward_server_params(
    cx: &mut TestAppContext,
) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let stop_bg = stop.clone();
    let paths_bg = paths.clone();
    let server_thread = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
            paths_bg.lock().unwrap().push(path.clone());
            let payload = if path.contains("AuthenticateByName") {
                json!({
                    "User": { "Id": "u1" },
                    "ServerId": "srv-hydrate",
                    "AccessToken": "tok-hydrate"
                })
            } else if path.contains("System/Info/Public") {
                json!({ "ServerName": "Home" })
            } else if path.contains("/UserItems/Resume") {
                json!({ "Items": [] })
            } else if path.starts_with("/Items/movie-slim?") {
                json!({
                    "Id": "movie-slim",
                    "Type": "Movie",
                    "Name": "Arrival",
                    "ProductionYear": 2016,
                    "CommunityRating": 7.9,
                    "RunTimeTicks": 69_600_000_000_u64,
                    "Genres": ["Science Fiction", "Drama"],
                    "ProviderIds": { "Tmdb": "329865" },
                    "MediaSources": [{
                        "Id": "src-uhd",
                        "Name": "4K Remux",
                        "Bitrate": 64_000_000,
                        "MediaStreams": [
                            { "Type": "Video", "Height": 2160, "VideoRange": "HDR", "Codec": "hevc" },
                            { "Type": "Audio", "Codec": "truehd", "IsDefault": true }
                        ]
                    }],
                    "Chapters": [
                        { "StartPositionTicks": 0, "Name": "Prologue" },
                        { "StartPositionTicks": 6_000_000_000_u64, "Name": "Arrival" }
                    ]
                })
            } else if path.starts_with("/Items?") {
                // Some servers still include a source ID but omit its streams and chapters.
                json!({
                    "Items": [{
                        "Id": "movie-slim",
                        "Type": "Movie",
                        "Name": "Arrival",
                        "ProductionYear": 2016,
                        "CommunityRating": 7.9,
                        "RunTimeTicks": 69_600_000_000_u64,
                        "DateCreated": "2026-12-20",
                        "Genres": ["Science Fiction", "Drama"],
                        "ProviderIds": { "Tmdb": "329865" },
                        "MediaSources": [{"Id": "partial-source"}]
                    }]
                })
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            };
            let text = payload.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });

    struct StopGuard(Arc<AtomicBool>, std::net::SocketAddr);
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.1);
        }
    }
    let _guard = StopGuard(stop.clone(), addr);

    let server = Server::login(&format!("http://{addr}"), "viewer", "pass").unwrap();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1380.), px(960.)));

    let pump_until =
        |vcx: &mut gpui::VisualTestContext,
         cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                if cond(vcx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for hydration/filter state"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    // 1. Initial Library load receives a slim Movie (runtime present, sources/chapters empty).
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.connected(server, w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy && !v.library.initial_pending && v.library.feed.grid.len() == 1
        })
    });
    view.read_with(vcx, |v, _| {
        let movie = &v.library.titles[0].copies[0].1;
        assert_eq!(movie.id, "movie-slim");
        assert_eq!(movie.runtime, "1h 56m");
        assert!(movie.sources.is_empty());
        assert!(movie.chapters.is_empty());
        assert!(!movie.playback_hydrated);
    });

    // 2. Direct-play (`show_sources`) hydrates the slim movie on demand via `GET /Items/movie-slim`.
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.show_sources(0, w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.sources_open() && v.library.hydrating.is_empty() && v.library.source(0, 0).is_some()
        })
    });
    view.read_with(vcx, |v, _| {
        let (_, movie, source) = v.library.source(0, 0).unwrap();
        assert!(movie.playback_hydrated);
        assert_eq!(source.id, "src-uhd");
        assert!(source.quality.contains("2160p"));
        assert_eq!(
            movie.chapters,
            vec![(0.0, "Prologue".into()), (600.0, "Arrival".into())]
        );
    });
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.close_sources(w, cx));
    });

    // Reopening Sources on the already-hydrated movie reuses cached sources with zero extra Items/{id} RTT.
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.show_sources(0, w, cx));
    });
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert!(v.library.hydrating.is_empty());
        assert!(v.library.source(0, 0).is_some());
    });
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.close_sources(w, cx));
    });

    // 3. Applying local filters resets pagination and forwards Genres, Years, and MinCommunityRating.
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.discovery.local_filters.require_genre(14); // Sci-Fi
            v.discovery.local_filters.from = 2015;
            v.discovery.local_filters.until = 2017;
            v.discovery.local_filters.rating = Some(750);
            v.load_filtered(w, cx);
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy
                && !v.library.initial_pending
                && v.library.feed.filters.rating == Some(750)
                && v.library.feed.grid.len() == 1
        })
    });

    let seen = paths.lock().unwrap().clone();
    let hydrate_hits = seen
        .iter()
        .filter(|p| p.starts_with("/Items/movie-slim?") && p.contains("MediaSources"))
        .count();
    assert_eq!(
        hydrate_hits, 1,
        "expected exactly 1 on-demand Items/{{id}} hydration request, got {seen:?}"
    );
    let filtered_req = seen
        .iter()
        .find(|p| p.starts_with("/Items?") && p.contains("MinCommunityRating=7.5"))
        .expect("expected filtered GET /Items request");
    assert!(filtered_req.contains("Genres="));
    assert!(filtered_req.contains("Science+Fiction") || filtered_req.contains("Science%20Fiction"));
    assert!(filtered_req.contains("Years=2015%2C2016%2C2017"));
    assert!(filtered_req.contains("StartIndex=0"));
    assert!(filtered_req.contains("Limit=120"));
    assert!(!filtered_req.contains("MediaSources"));

    drop(_guard);
    let _ = server_thread.join();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn toggling_library_kind_keeps_sidebar_visible_and_avoids_reloading_resumes_and_artwork(
    cx: &mut TestAppContext,
) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let resume_hits = Arc::new(AtomicUsize::new(0));
    let image_hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let hold_items = Arc::new((Mutex::new(false), Condvar::new()));

    let stop_bg = stop.clone();
    let resume_bg = resume_hits.clone();
    let image_bg = image_hits.clone();
    let hold_bg = hold_items.clone();

    let server_thread = std::thread::spawn(move || {
        let movie_a = json!({
            "Id": "movie-a",
            "Type": "Movie",
            "Name": "The Thursday Murder Club",
            "ProductionYear": 2025,
            "DateCreated": "2026-12-20",
            "ProviderIds": { "Tmdb": "101" },
            "ImageTags": { "Primary": "p-a" },
            "BackdropImageTags": ["bg-a"],
            "RunTimeTicks": 600_000_000_000u64,
            "UserData": {
                "PlaybackPositionTicks": 120_000_000_000u64,
                "LastPlayedDate": "2026-12-26T10:00:00Z"
            }
        });
        let movie_b = json!({
            "Id": "movie-b",
            "Type": "Movie",
            "Name": "Harry Potter",
            "ProductionYear": 2001,
            "DateCreated": "2026-12-19",
            "ProviderIds": { "Tmdb": "102" },
            "ImageTags": { "Primary": "p-b" },
            "BackdropImageTags": ["bg-b"],
            "RunTimeTicks": 600_000_000_000u64
        });
        let show_1 = json!({
            "Id": "show-1",
            "Type": "Series",
            "Name": "Severance",
            "ProductionYear": 2022,
            "DateCreated": "2026-12-18",
            "ProviderIds": { "Tmdb": "201" },
            "ImageTags": { "Primary": "p-show" },
            "BackdropImageTags": ["bg-show"]
        });
        let resume_ep = json!({
            "Id": "ep-1",
            "Type": "Episode",
            "Name": "Good News About Hell",
            "SeriesId": "show-1",
            "SeriesName": "Severance",
            "ParentIndexNumber": 1,
            "IndexNumber": 1,
            "DateCreated": "2026-12-18",
            "ImageTags": { "Primary": "still-1" },
            "RunTimeTicks": 300_000_000_000u64,
            "UserData": {
                "PlaybackPositionTicks": 90_000_000_000u64,
                "LastPlayedDate": "2026-12-26T12:00:00Z"
            }
        });

        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("");
            if path.contains("/Images/") {
                let key = path.split('?').next().unwrap_or(path).to_owned();
                *image_bg.lock().unwrap().entry(key).or_insert(0) += 1;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TINY_JPG.len()
                );
                let _ = stream.write_all(TINY_JPG);
                continue;
            }
            let payload = if path.contains("AuthenticateByName") {
                json!({
                    "User": { "Id": "user-1" },
                    "ServerId": "srv-sidebar-stable",
                    "AccessToken": "tok-test"
                })
            } else if path.contains("System/Info/Public") {
                json!({ "ServerName": "Home" })
            } else if path.contains("/UserItems/Resume") {
                resume_bg.fetch_add(1, Ordering::AcqRel);
                json!({ "Items": [resume_ep.clone(), movie_a.clone()] })
            } else if path.contains("/Items?") {
                {
                    let (lock, cvar) = &*hold_bg;
                    let mut held = lock.lock().unwrap();
                    while *held && !stop_bg.load(Ordering::Acquire) {
                        held = cvar.wait(held).unwrap();
                    }
                }
                if path.contains("IncludeItemTypes=Movie%2CSeries")
                    || path.contains("IncludeItemTypes=Movie,Series")
                {
                    json!({ "Items": [movie_a.clone(), movie_b.clone(), show_1.clone()] })
                } else if path.contains("IncludeItemTypes=Movie") {
                    json!({ "Items": [movie_a.clone(), movie_b.clone()] })
                } else {
                    json!({ "Items": [show_1.clone()] })
                }
            } else {
                json!({})
            };
            let text = payload.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });

    struct StopGuard(
        Arc<AtomicBool>,
        std::net::SocketAddr,
        Arc<(Mutex<bool>, Condvar)>,
    );
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            *self.2.0.lock().unwrap() = false;
            self.2.1.notify_all();
            let _ = TcpStream::connect(self.1);
        }
    }
    let _guard = StopGuard(stop.clone(), addr, hold_items.clone());

    let server = Server::login(&format!("http://{addr}"), "viewer", "pass").unwrap();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1380.), px(960.)));

    let draw = |vcx: &mut gpui::VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
    let pump_until =
        |vcx: &mut gpui::VisualTestContext,
         cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                if cond(vcx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for library state"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
    let hits_for = |path: &str| *image_hits.lock().unwrap().get(path).unwrap_or(&0);

    // 1. Initial load on "All": fetches Items + 1 UserItems/Resume + grid posters +
    // ONLY the selected title's rail backdrop (lazy sidebar artwork).
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.connected(server, w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy
                && !v.library.initial_pending
                && v.library.feed.grid.len() == 3
                && v.library.continuing.len() == 2
                && v.library.posters.len() >= 3
                && v.library.rail_backdrops.len() == 1
                && v.library.rail_backdrop_workers == 0
        })
    });
    assert_eq!(resume_hits.load(Ordering::Acquire), 1);
    assert_eq!(hits_for("/Items/movie-a/Images/Backdrop"), 1);
    assert_eq!(hits_for("/Items/movie-b/Images/Backdrop"), 0);
    assert_eq!(hits_for("/Items/show-1/Images/Backdrop"), 0);

    // Highlight "Harry Potter" (movie-b) in the sidebar and lazily fetch its backdrop.
    let hp_idx = view.read_with(vcx, |v, _| {
        v.library
            .titles
            .iter()
            .position(|t| t.copies[0].1.id == "movie-b")
            .unwrap()
    });
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.highlight(hp_idx, w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| v.library.rail_backdrops.get(hp_idx).is_some())
    });
    draw(vcx);
    assert_eq!(hits_for("/Items/show-1/Images/Backdrop"), 0);

    let (hp_backdrop_id, continuing_snapshot) = view.read_with(vcx, |v, _| {
        let hp_bg = v.library.rail_backdrops.get(hp_idx).unwrap().image.id;
        let cont: Vec<_> = v
            .library
            .continuing
            .iter()
            .map(|&(idx, _)| {
                (
                    v.library.titles[idx].copies[0].1.id.clone(),
                    v.library.poster_for(idx).unwrap().image.id,
                    v.library.continue_focus.get(&idx).unwrap().clone(),
                )
            })
            .collect();
        (hp_bg, cont)
    });
    assert_eq!(continuing_snapshot.len(), 2);
    let hp_bg_hits_baseline = hits_for("/Items/movie-b/Images/Backdrop");
    let movie_a_poster_hits_baseline = hits_for("/Items/movie-a/Images/Primary");
    let movie_b_poster_hits_baseline = hits_for("/Items/movie-b/Images/Primary");
    let show_1_poster_hits_baseline = hits_for("/Items/show-1/Images/Primary");
    assert_eq!(hp_bg_hits_baseline, 1);

    // 2. Toggle All -> Movies while holding the HTTP response in flight:
    // sidebar preview + Continue Watching must remain rendered while loading.
    *hold_items.0.lock().unwrap() = true;
    let kind_filter = view.read_with(vcx, |v, _| v.library.kind_filter.clone());
    vcx.update(|_, app| {
        kind_filter.update(app, |k, cx| {
            k.set_selected("movies", cx);
            cx.emit(SegmentedChanged {
                id: "movies".into(),
            });
        });
    });
    assert!(view.read_with(vcx, |v, _| v.busy && v.library.initial_pending));
    draw(vcx);
    assert!(vcx.debug_bounds("rail-cinema-card").is_some());
    assert!(vcx.debug_bounds("rail-primary").is_some());
    assert!(vcx.debug_bounds("rail-synopsis").is_some());
    assert!(vcx.debug_bounds("rail-continuing").is_some());

    // Release Movies response and verify zero resume fetches, zero artwork re-downloads,
    // and preserved sidebar preview + Continue Watching.
    *hold_items.0.lock().unwrap() = false;
    hold_items.1.notify_all();
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy && !v.library.initial_pending && v.library.kind == LibraryKind::Movies
        })
    });
    draw(vcx);
    assert_eq!(resume_hits.load(Ordering::Acquire), 1);
    assert_eq!(
        hits_for("/Items/movie-b/Images/Backdrop"),
        hp_bg_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/movie-a/Images/Primary"),
        movie_a_poster_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/movie-b/Images/Primary"),
        movie_b_poster_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/show-1/Images/Primary"),
        show_1_poster_hits_baseline
    );
    view.read_with(vcx, |v, _| {
        assert_eq!(v.library.active().unwrap().copies[0].1.id, "movie-b");
        assert_eq!(
            v.library
                .rail_backdrops
                .get(v.library.selected)
                .unwrap()
                .image
                .id,
            hp_backdrop_id
        );
        for (expected_id, expected_img, expected_focus) in &continuing_snapshot {
            let &(idx, _) = v
                .library
                .continuing
                .iter()
                .find(|&&(i, _)| v.library.titles[i].copies[0].1.id == *expected_id)
                .unwrap();
            assert_eq!(v.library.poster_for(idx).unwrap().image.id, *expected_img);
            assert_eq!(v.library.continue_focus.get(&idx), Some(expected_focus));
        }
    });

    // 3. Toggle Movies -> TV: movie-b isn't in TV grid, yet sidebar preview stays pinned
    // without re-fetching resumes or sidebar/Continue Watching artwork.
    vcx.update(|_, app| {
        kind_filter.update(app, |k, cx| {
            k.set_selected("tv", cx);
            cx.emit(SegmentedChanged { id: "tv".into() });
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy && !v.library.initial_pending && v.library.kind == LibraryKind::Tv
        })
    });
    draw(vcx);
    assert_eq!(resume_hits.load(Ordering::Acquire), 1);
    assert_eq!(
        hits_for("/Items/movie-b/Images/Backdrop"),
        hp_bg_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/movie-a/Images/Primary"),
        movie_a_poster_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/show-1/Images/Primary"),
        show_1_poster_hits_baseline
    );
    view.read_with(vcx, |v, _| {
        assert_eq!(v.library.feed.grid.len(), 1);
        assert_eq!(
            v.library.titles[v.library.feed.grid[0]].copies[0].1.id,
            "show-1"
        );
        assert_eq!(v.library.active().unwrap().copies[0].1.id, "movie-b");
        assert_eq!(
            v.library
                .rail_backdrops
                .get(v.library.selected)
                .unwrap()
                .image
                .id,
            hp_backdrop_id
        );
        assert_eq!(v.library.continuing.len(), 2);
    });

    // 4. Toggle TV -> All: still zero resume fetches and zero sidebar artwork re-downloads.
    vcx.update(|_, app| {
        kind_filter.update(app, |k, cx| {
            k.set_selected("all", cx);
            cx.emit(SegmentedChanged { id: "all".into() });
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy && !v.library.initial_pending && v.library.kind == LibraryKind::All
        })
    });
    assert_eq!(resume_hits.load(Ordering::Acquire), 1);
    assert_eq!(
        hits_for("/Items/movie-b/Images/Backdrop"),
        hp_bg_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/movie-a/Images/Primary"),
        movie_a_poster_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/show-1/Images/Primary"),
        show_1_poster_hits_baseline
    );
    assert_eq!(
        view.read_with(vcx, |v, _| v.library.active().unwrap().copies[0]
            .1
            .id
            .clone()),
        "movie-b"
    );

    // 5. Explicit Refresh DOES refresh UserItems/Resume while keeping cached artwork intact.
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.refresh_active_page(w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy && !v.library.initial_pending && resume_hits.load(Ordering::Acquire) == 2
        })
    });
    assert_eq!(
        hits_for("/Items/movie-b/Images/Backdrop"),
        hp_bg_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/movie-a/Images/Primary"),
        movie_a_poster_hits_baseline
    );
    assert_eq!(
        hits_for("/Items/show-1/Images/Primary"),
        show_1_poster_hits_baseline
    );
    view.read_with(vcx, |v, _| {
        assert_eq!(v.library.active().unwrap().copies[0].1.id, "movie-b");
        assert_eq!(
            v.library
                .rail_backdrops
                .get(v.library.selected)
                .unwrap()
                .image
                .id,
            hp_backdrop_id
        );
    });

    drop(_guard);
    let _ = server_thread.join();
}

#[test]
fn watchlist_poster_plan_prioritizes_visible_and_keyed_cache_bounds_entries() {
    let layout = CardLayout::for_width(900.0);
    let cols = layout.cols;
    assert!(cols >= 4);
    let total_items = cols * 20;
    let metrics = GridMetrics {
        grid_width: 900.0,
        viewport_height: layout.row_stride * 2.0,
        vis_top: layout.row_stride * 8.0,
        vis_bottom: layout.row_stride * 10.0,
        scroll_y: layout.row_stride * 8.0,
        max_scroll_y: layout.row_stride * 18.0,
    };
    let window = compute_window(total_items, metrics);
    assert_eq!(window.visible, 8..10);
    assert_eq!(window.materialized, 6..12);
    assert_eq!(window.poster_keep, 4..14);

    let plan = plan_window_poster_targets(total_items, &window);
    let visible_indices: Vec<usize> = (8 * cols..10 * cols).collect();
    assert_eq!(
        &plan.priority_fetch[..visible_indices.len()],
        visible_indices.as_slice()
    );
    assert_eq!(plan.priority_fetch.len(), 6 * cols);
    for &idx in &visible_indices {
        assert!(plan.pinned.contains(&idx));
        assert!(plan.retain.contains(&idx));
    }
    assert!(!plan.retain.contains(&0));
    assert!(!plan.retain.contains(&(total_items - 1)));

    // KeyedPosterCache enforces bounds, protects pinned items, and tracks failures.
    let mut cache: KeyedPosterCache<String, usize> = KeyedPosterCache::new(3);
    let retain: HashSet<String> = (0..5).map(|i| format!("k-{i}")).collect();
    let pinned: HashSet<String> = ["k-0".to_owned(), "k-1".to_owned()].into_iter().collect();
    for i in 0..5 {
        cache.insert(format!("k-{i}"), i, &retain, &pinned);
    }
    assert_eq!(cache.len(), 3);
    assert!(cache.contains("k-0"));
    assert!(cache.contains("k-1"));
    assert!(cache.contains("k-4"));

    // Prune drops entries outside retain/pinned.
    let narrow: HashSet<String> = ["k-0".to_owned()].into_iter().collect();
    let evicted = cache.prune(&narrow, &narrow);
    assert_eq!(evicted.len(), 2);
    assert_eq!(cache.len(), 1);
    assert!(cache.contains("k-0"));

    cache.mark_failed("k-miss".to_owned());
    assert!(cache.is_failed("k-miss"));
    cache.clear_failed();
    assert!(!cache.is_failed("k-miss"));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn unmatched_watchlist_cache_matches_titles_filters_and_avoids_redundant_rebuilds(
    cx: &mut TestAppContext,
) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            let owned_movie = make_movie("jf-m1", Some("603"), "2026-12-01", "srv-a");
            let owned_no_tmdb = Movie::parse(
                &json!({
                    "Id": "jf-imdb",
                    "Type": "Movie",
                    "Name": "Imdb Only",
                    "ProviderIds": {"Imdb": "tt1234567"}
                }),
                "srv-a",
            )
            .unwrap();
            let owned_series =
                make_series("jf-s1", "Severance", Some("95396"), "2026-12-01", "srv-a");
            let owned_by_jf_id = Movie::parse(
                &json!({
                    "Id": "jf-direct",
                    "Type": "Movie",
                    "Name": "Direct Match"
                }),
                "srv-b",
            )
            .unwrap();
            v.library.titles = vec![
                Title {
                    copies: vec![(0, owned_movie.clone())],
                },
                Title {
                    copies: vec![(0, owned_no_tmdb.clone())],
                },
                Title {
                    copies: vec![(0, owned_series.clone())],
                },
                Title {
                    copies: vec![(1, owned_by_jf_id.clone())],
                },
            ];

            // Owned entries (should be excluded from unmatched):
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    603,
                    false,
                    "The Matrix".into(),
                ))
                .unwrap();
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_movie(&owned_no_tmdb))
                .unwrap();
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    95396,
                    true,
                    "Severance".into(),
                ))
                .unwrap();
            let mut direct_entry =
                crate::watchlist::WatchlistEntry::from_trailer("Direct".into(), None);
            direct_entry.jellyfin_ids = vec![("srv-b".to_owned(), "jf-direct".to_owned())];
            v.watchlist.toggle(direct_entry).unwrap();

            // Unmatched entries:
            // 4: Movie sharing TMDB 95396 with owned Series (tv mismatch -> still unmatched!)
            v.watchlist
                .toggle(
                    crate::watchlist::WatchlistEntry::from_tmdb(
                        95396,
                        false,
                        "Unrelated Film".into(),
                    )
                    .with_meta(Some(1999), None),
                )
                .unwrap();
            // 5: Unmatched 2024 movie
            v.watchlist
                .toggle(
                    crate::watchlist::WatchlistEntry::from_tmdb(
                        693134,
                        false,
                        "Dune Part Two".into(),
                    )
                    .with_meta(Some(2024), None),
                )
                .unwrap();
            // 6: Unmatched movie with year filled in later via watchlist_meta
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    77777,
                    false,
                    "Dune Classic".into(),
                ))
                .unwrap();

            assert_eq!(v.library.unmatched_watchlist.rebuilds, 0);
            v.sync_unmatched_watchlist_cache();
            assert_eq!(v.library.unmatched_watchlist.rebuilds, 1);
            assert_eq!(v.library.unmatched_watchlist.indices, vec![4, 5, 6]);

            // Repeated sync with unchanged inputs is an O(1) cache hit (zero rebuilds).
            v.sync_unmatched_watchlist_cache();
            assert_eq!(v.library.unmatched_watchlist.rebuilds, 1);

            // Search query filters unmatched entries and rebuilds once.
            v.library.query = "dune".into();
            v.sync_unmatched_watchlist_cache();
            assert_eq!(v.library.unmatched_watchlist.rebuilds, 2);
            assert_eq!(v.library.unmatched_watchlist.indices, vec![5, 6]);

            // Year filter excludes 1999 entry when query cleared, keeps 2024 + unknown year.
            v.library.query.clear();
            v.discovery.local_filters.from = 2020;
            v.sync_unmatched_watchlist_cache();
            assert_eq!(v.library.unmatched_watchlist.rebuilds, 3);
            assert_eq!(v.library.unmatched_watchlist.indices, vec![5, 6]);

            // Metadata arrival with year 1984 invalidates via watchlist_meta_revision.
            v.library
                .watchlist_meta
                .insert("m:tmdb:77777".into(), (Some(1984), None));
            v.library.watchlist_meta_revision += 1;
            v.sync_unmatched_watchlist_cache();
            assert_eq!(v.library.unmatched_watchlist.rebuilds, 4);
            assert_eq!(v.library.unmatched_watchlist.indices, vec![5]);

            // Watchlist mutation invalidates via Watchlist::version().
            v.watchlist
                .toggle(
                    crate::watchlist::WatchlistEntry::from_tmdb(88888, false, "Future Film".into())
                        .with_meta(Some(2025), None),
                )
                .unwrap();
            v.sync_unmatched_watchlist_cache();
            assert_eq!(v.library.unmatched_watchlist.rebuilds, 5);
            assert_eq!(v.library.unmatched_watchlist.indices, vec![5, 7]);
        });
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn watchlist_load_uses_discovery_index_and_batched_items_including_series(cx: &mut TestAppContext) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let discovery_index_hits = Arc::new(AtomicUsize::new(0));
    let batch_ids_hits = Arc::new(AtomicUsize::new(0));

    let stop_bg = stop.clone();
    let paths_bg = paths.clone();
    let index_hits_bg = discovery_index_hits.clone();
    let batch_hits_bg = batch_ids_hits.clone();

    let server_thread = std::thread::spawn(move || {
        let fav_movie = json!({
            "Id": "fav-1",
            "Type": "Movie",
            "Name": "Favorite Film",
            "ProductionYear": 2024,
            "DateCreated": "2026-12-20",
            "ProviderIds": { "Tmdb": "101" }
        });
        let local_movie = json!({
            "Id": "local-m",
            "Type": "Movie",
            "Name": "Local Watchlist Film",
            "ProductionYear": 2023,
            "DateCreated": "2026-12-19",
            "ProviderIds": { "Tmdb": "202" }
        });
        let local_series = json!({
            "Id": "local-s",
            "Type": "Series",
            "Name": "Local Watchlist Show",
            "ProductionYear": 2022,
            "DateCreated": "2026-12-18",
            "ProviderIds": { "Tmdb": "303" }
        });
        let direct_movie = json!({
            "Id": "direct-m",
            "Type": "Movie",
            "Name": "Direct ID Movie",
            "ProductionYear": 2021,
            "DateCreated": "2026-12-17"
        });

        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
            paths_bg.lock().unwrap().push(path.clone());

            let payload = if path.contains("AuthenticateByName") {
                json!({
                    "User": { "Id": "user-1" },
                    "ServerId": "srv-wl-batch",
                    "AccessToken": "tok-test"
                })
            } else if path.contains("System/Info/Public") {
                json!({ "ServerName": "Home" })
            } else if path.contains("/UserItems/Resume") {
                json!({ "Items": [] })
            } else if path.contains("Filters=IsFavorite") {
                json!({
                    "TotalRecordCount": 1,
                    "Items": [fav_movie.clone()]
                })
            } else if path.contains("Fields=ProviderIds") && path.contains("EnableImages=false") {
                index_hits_bg.fetch_add(1, Ordering::AcqRel);
                json!({
                    "TotalRecordCount": 3,
                    "Items": [
                        {"Id": "fav-1", "Type": "Movie", "ProviderIds": {"Tmdb": "101"}},
                        {"Id": "local-m", "Type": "Movie", "ProviderIds": {"Tmdb": "202"}},
                        {"Id": "local-s", "Type": "Series", "ProviderIds": {"Tmdb": "303"}}
                    ]
                })
            } else if path.contains("/Items?") && path.contains("Ids=") {
                batch_hits_bg.fetch_add(1, Ordering::AcqRel);
                let mut out = Vec::new();
                if path.contains("local-m") {
                    out.push(local_movie.clone());
                }
                if path.contains("local-s") {
                    out.push(local_series.clone());
                }
                if path.contains("direct-m") {
                    out.push(direct_movie.clone());
                }
                json!({ "Items": out })
            } else if path.contains("/Items?") {
                json!({ "Items": [fav_movie.clone()] })
            } else {
                json!({})
            };
            let text = payload.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });

    struct StopGuard(Arc<AtomicBool>, std::net::SocketAddr);
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.1);
        }
    }
    let _guard = StopGuard(stop.clone(), addr);

    let server = Server::login(&format!("http://{addr}"), "viewer", "pass").unwrap();
    let server_id = server.id.clone();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1380.), px(960.)));

    let pump_until =
        |vcx: &mut gpui::VisualTestContext,
         cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                if cond(vcx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for watchlist batch load"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    // Connect server and wait for initial All load.
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.connected(server, w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| !v.busy && !v.library.initial_pending)
    });

    // Seed local watchlist: 1 local-only movie, 1 local-only TV Series, 1 direct-ID movie,
    // plus 12 unowned entries that do not exist on Jellyfin.
    vcx.update(|_, app| {
        view.update(app, |v, _| {
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    202,
                    false,
                    "Local Watchlist Film".into(),
                ))
                .unwrap();
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    303,
                    true,
                    "Local Watchlist Show".into(),
                ))
                .unwrap();
            let direct = Movie::parse(
                &json!({"Id": "direct-m", "Type": "Movie", "Name": "Direct ID Movie"}),
                &server_id,
            )
            .unwrap();
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_movie(&direct))
                .unwrap();
            for tmdb in 9001..=9012u64 {
                v.watchlist
                    .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                        tmdb,
                        tmdb % 2 == 0,
                        format!("Unowned {tmdb}"),
                    ))
                    .unwrap();
            }
        });
    });

    // Switch to Watchlist mode.
    let kind_filter = view.read_with(vcx, |v, _| v.library.kind_filter.clone());
    vcx.update(|_, app| {
        kind_filter.update(app, |k, cx| {
            k.set_selected("watchlist", cx);
            cx.emit(SegmentedChanged {
                id: "watchlist".into(),
            });
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy && !v.library.initial_pending && v.library.kind == LibraryKind::Watchlist
        })
    });

    // All 4 owned titles (including the TV Series!) must be present in the library grid,
    // and all 12 unowned entries must be cached in unmatched_watchlist.
    view.read_with(vcx, |v, _| {
        let ids: HashSet<&str> = v
            .library
            .feed
            .grid
            .iter()
            .map(|&idx| v.library.titles[idx].copies[0].1.id.as_str())
            .collect();
        assert_eq!(ids.len(), 4, "got ids: {ids:?}");
        assert!(ids.contains("fav-1"));
        assert!(ids.contains("local-m"));
        assert!(ids.contains("local-s"));
        assert!(ids.contains("direct-m"));
        let series_title = v
            .library
            .titles
            .iter()
            .find(|t| t.copies[0].1.id == "local-s")
            .unwrap();
        assert!(series_title.copies[0].1.is_series());
        assert_eq!(v.library.unmatched_watchlist.indices.len(), 12);
    });

    // Verify zero serial N+1 calls: 1 DiscoveryIndex + 1 batched Ids= call, 0 item_by_id / AnyProviderIdEquals.
    assert_eq!(discovery_index_hits.load(Ordering::Acquire), 1);
    assert_eq!(batch_ids_hits.load(Ordering::Acquire), 1);
    {
        let recorded = paths.lock().unwrap();
        assert!(
            !recorded.iter().any(|p| p.contains("AnyProviderIdEquals")),
            "unexpected serial provider search: {recorded:?}"
        );
        assert!(
            !recorded.iter().any(|p| p.starts_with("/Items/")),
            "unexpected per-item GET /Items/{{id}}: {recorded:?}"
        );
    }

    // Mutate watchlist -> refresh_watchlist_view_if_stale reloads via Watchlist::version(),
    // and reuses the already-warm DiscoveryIndex (0 additional index requests!).
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    9099,
                    false,
                    "Another Unowned".into(),
                ))
                .unwrap();
            v.refresh_watchlist_view_if_stale(PageId::Library, w, cx);
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy
                && !v.library.initial_pending
                && v.library.unmatched_watchlist.indices.len() == 13
        })
    });
    assert_eq!(discovery_index_hits.load(Ordering::Acquire), 1);
    assert_eq!(batch_ids_hits.load(Ordering::Acquire), 2);

    drop(_guard);
    let _ = server_thread.join();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn saved_watchlist_grid_virtualizes_rows_and_caps_poster_workers(cx: &mut TestAppContext) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    const TINY_JPG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00,
        0x60, 0x00, 0x60, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x03, 0x02,
        0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x03, 0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04,
        0x05, 0x0a, 0x07, 0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b, 0x0a, 0x0b, 0x0b, 0x0d,
        0x0e, 0x12, 0x10, 0x0d, 0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10, 0x11, 0x13, 0x14,
        0x15, 0x15, 0x15, 0x0c, 0x0f, 0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff,
        0xdb, 0x00, 0x43, 0x01, 0x03, 0x04, 0x04, 0x05, 0x04, 0x05, 0x09, 0x05, 0x05, 0x09, 0x14,
        0x0d, 0x0b, 0x0d, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x02,
        0x00, 0x02, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00,
        0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
        0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05,
        0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
        0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08,
        0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a,
        0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37,
        0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56,
        0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
        0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93,
        0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9,
        0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6,
        0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
        0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7,
        0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02,
        0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02,
        0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22,
        0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
        0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
        0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47,
        0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66,
        0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84,
        0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a,
        0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
        0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4,
        0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea,
        0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01,
        0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf9, 0xb2, 0x8a, 0x28, 0xaf, 0xd2, 0x0f,
        0x82, 0x3f, 0xff, 0xd9,
    ];

    // Mock Seerr server serving proxied TMDB posters and tracking concurrency.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let active_art = Arc::new(AtomicUsize::new(0));
    let peak_art = Arc::new(AtomicUsize::new(0));
    let total_art = Arc::new(AtomicUsize::new(0));

    let stop_bg = stop.clone();
    let active_bg = active_art.clone();
    let peak_bg = peak_art.clone();
    let total_bg = total_art.clone();
    let seerr_thread = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let active = active_bg.clone();
            let peak = peak_bg.clone();
            let total = total_bg.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut reader = BufReader::new(&stream);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    return;
                }
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                if content_len > 0 {
                    let mut body = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut body);
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("");
                if path.contains("/imageproxy/tmdb/") {
                    let cur = active.fetch_add(1, Ordering::AcqRel) + 1;
                    peak.fetch_max(cur, Ordering::AcqRel);
                    total.fetch_add(1, Ordering::AcqRel);
                    std::thread::sleep(Duration::from_millis(8));
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        TINY_JPG.len()
                    );
                    let _ = stream.write_all(TINY_JPG);
                    active.fetch_sub(1, Ordering::AcqRel);
                } else if path.contains("api/v1/settings/public") {
                    let text = json!({"initialized": true, "cacheImages": true}).to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    );
                } else if path.contains("api/v1/auth/local") {
                    let text = json!({"id": 7, "displayName": "Tester"}).to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: connect.sid=test-sid; Path=/\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    );
                } else if path.contains("api/v1/auth/me") {
                    let text = json!({"id": 7, "permissions": 2}).to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    );
                } else {
                    let text = json!({}).to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    );
                }
            });
        }
    });

    struct StopGuard(Arc<AtomicBool>, std::net::SocketAddr);
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.1);
        }
    }
    let _guard = StopGuard(stop.clone(), addr);

    let seerr =
        seerr::Seerr::login(&format!("http://{addr}"), "test@example.com", "pw", true).unwrap();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1380.), px(780.)));

    let draw = |vcx: &mut gpui::VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
    let pump_until =
        |vcx: &mut gpui::VisualTestContext,
         cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                if cond(vcx) {
                    return;
                }
                if Instant::now() >= deadline {
                    let diag = view.read_with(vcx, |v, _| {
                        format!(
                            "workers={} in_flight={} queue={} posters={} win={:?} metrics={:?} scroll={:?} max={:?} total_art={}",
                            v.library.watchlist_poster_workers,
                            v.library.watchlist_in_flight.len(),
                            v.library.watchlist_poster_queue.len(),
                            v.library.watchlist_posters.len(),
                            v.library.watchlist_window,
                            v.library.watchlist_metrics,
                            v.library.scroll.offset(),
                            v.library.scroll.max_offset(),
                            total_art.load(Ordering::Acquire),
                        )
                    });
                    panic!("timed out waiting for watchlist poster workers: {diag}");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Library;
            v.library.kind = LibraryKind::Watchlist;
            v.library
                .kind_filter
                .update(cx, |k, cx| k.set_selected("watchlist", cx));
            v.library.initial_pending = false;
            v.catalog.connections.push(catalog::Connection::new(
                seerr,
                "Tester".into(),
                String::new(),
            ));
            for i in 0..60u64 {
                v.watchlist
                    .toggle(
                        crate::watchlist::WatchlistEntry::from_tmdb(
                            5000 + i,
                            false,
                            format!("Saved Movie {i}"),
                        )
                        .with_meta(Some(2024), Some(format!("/p{i}.jpg"))),
                    )
                    .unwrap();
            }
            v.library.feed.watchlist = v.watchlist.clone();
            v.sync_after_data_change(w, cx);
            v.fetch_watchlist_posters(cx);
        });
    });

    draw(vcx);
    draw(vcx);

    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.watchlist_poster_workers == 0
                && v.library.watchlist_in_flight.is_empty()
                && v.library.watchlist_posters.len() > 0
        })
    });
    draw(vcx);

    let (total_rows, materialized_rows, peak_workers, notify_count, fetched_initial) = view
        .read_with(vcx, |v, _| {
            (
                v.library.watchlist_window.total_rows,
                v.library.watchlist_window.materialized.len(),
                v.library.watchlist_peak_workers,
                v.library.watchlist_notify_count,
                total_art.load(Ordering::Acquire),
            )
        });
    // Virtualization mounts only visible + overscan rows, not all 60 cards.
    assert!(total_rows >= 8, "expected >=8 rows, got {total_rows}");
    assert!(
        materialized_rows < total_rows,
        "expected materialized ({materialized_rows}) < total ({total_rows})"
    );
    assert!(vcx.debug_bounds("watchlist-saved-0").is_some());
    assert!(vcx.debug_bounds("watchlist-saved-59").is_none());
    // Worker concurrency is capped at MAX_POSTER_WORKERS (6) and only visible+overscan posters fetch.
    assert!((1..=MAX_POSTER_WORKERS).contains(&peak_workers));
    assert!(peak_art.load(Ordering::Acquire) <= MAX_POSTER_WORKERS);
    assert!(
        fetched_initial < 60,
        "expected only visible+overscan posters fetched, got {fetched_initial}"
    );
    // Poster arrivals coalesce cx.notify() calls instead of firing once per poster.
    assert!(
        notify_count >= 1 && notify_count < fetched_initial,
        "expected coalesced notifies ({notify_count}) < fetched posters ({fetched_initial})"
    );

    // Scroll to the bottom of the virtualized grid and verify bottom rows mount + fetch posters.
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            let max_y = v.library.scroll.max_offset().y;
            assert!(max_y > px(0.));
            v.library.scroll.set_offset(gpui::point(px(0.), -max_y));
            cx.notify();
        });
    });
    draw(vcx);
    vcx.run_until_parked();
    draw(vcx);
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.watchlist_poster_workers == 0
                && v.library.watchlist_posters.contains("m:tmdb:5059")
        })
    });
    draw(vcx);
    assert!(vcx.debug_bounds("watchlist-saved-59").is_some());
    assert!(vcx.debug_bounds("watchlist-saved-0").is_none());
    assert!(peak_art.load(Ordering::Acquire) <= MAX_POSTER_WORKERS);

    drop(_guard);
    let _ = seerr_thread.join();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn watchlist_search_refresh_and_year_filter_fetch_newly_visible_posters(cx: &mut TestAppContext) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const TINY_JPG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00,
        0x60, 0x00, 0x60, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x03, 0x02,
        0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x03, 0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04,
        0x05, 0x0a, 0x07, 0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b, 0x0a, 0x0b, 0x0b, 0x0d,
        0x0e, 0x12, 0x10, 0x0d, 0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10, 0x11, 0x13, 0x14,
        0x15, 0x15, 0x15, 0x0c, 0x0f, 0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff,
        0xdb, 0x00, 0x43, 0x01, 0x03, 0x04, 0x04, 0x05, 0x04, 0x05, 0x09, 0x05, 0x05, 0x09, 0x14,
        0x0d, 0x0b, 0x0d, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x02,
        0x00, 0x02, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00,
        0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
        0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05,
        0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
        0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08,
        0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a,
        0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37,
        0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56,
        0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
        0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93,
        0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9,
        0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6,
        0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
        0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7,
        0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02,
        0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02,
        0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22,
        0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
        0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
        0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47,
        0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66,
        0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84,
        0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a,
        0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
        0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4,
        0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea,
        0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01,
        0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf9, 0xb2, 0x8a, 0x28, 0xaf, 0xd2, 0x0f,
        0x82, 0x3f, 0xff, 0xd9,
    ];

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    let seerr_thread = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("");
            if path.contains("/imageproxy/tmdb/") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TINY_JPG.len()
                );
                let _ = stream.write_all(TINY_JPG);
            } else if path.contains("api/v1/settings/public") {
                let text = json!({"initialized": true, "cacheImages": true}).to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            } else if path.contains("api/v1/auth/local") {
                let text = json!({"id": 7, "displayName": "Tester"}).to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nSet-Cookie: connect.sid=test-sid; Path=/\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            } else if path.contains("api/v1/auth/me") {
                let text = json!({"id": 7, "permissions": 2}).to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            } else if path.contains("api/v1/movie/8000") {
                // Returns a pre-2020 release date so arriving metadata filters entry 8000 out under `from = 2020`.
                let text = json!({
                    "id": 8000,
                    "title": "Old Film",
                    "releaseDate": "1990-05-01",
                    "posterPath": "/old8000.jpg"
                })
                .to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            } else {
                let text = json!({}).to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        }
    });

    struct StopGuard(Arc<AtomicBool>, std::net::SocketAddr);
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.1);
        }
    }
    let _guard = StopGuard(stop.clone(), addr);

    let seerr =
        seerr::Seerr::login(&format!("http://{addr}"), "test@example.com", "pw", true).unwrap();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(360.), px(320.)));

    let pump_until =
        |vcx: &mut gpui::VisualTestContext,
         cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                if cond(vcx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for watchlist poster fetch"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    // 1. Search change via sync_after_data_change triggers poster fetch without waiting for probe.
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Library;
            v.library.kind = LibraryKind::Watchlist;
            v.library
                .kind_filter
                .update(cx, |k, cx| k.set_selected("watchlist", cx));
            v.library.initial_pending = false;
            v.library.query = "no-match".into();
            v.catalog.connections.push(catalog::Connection::new(
                seerr,
                "Tester".into(),
                String::new(),
            ));
            v.watchlist
                .toggle(
                    crate::watchlist::WatchlistEntry::from_tmdb(7001, false, "Alpha Film".into())
                        .with_meta(Some(2024), Some("/alpha.jpg".into())),
                )
                .unwrap();
            v.library.feed.watchlist = v.watchlist.clone();
            v.sync_after_data_change(w, cx);
            assert!(v.library.unmatched_watchlist.indices.is_empty());

            // Clearing search updates query + calls sync_after_data_change directly.
            v.library.query.clear();
            v.sync_after_data_change(w, cx);
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.watchlist_poster_workers == 0
                && v.library.watchlist_posters.contains("m:tmdb:7001")
        })
    });

    // 2. Seerr-only watchlist toggle (no Jellyfin servers -> refresh_watchlist_view_if_stale
    //    rebuilds unmatched cache without load_filtered) also fetches the new entry's poster.
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.watchlist
                .toggle(
                    crate::watchlist::WatchlistEntry::from_tmdb(7002, false, "Beta Film".into())
                        .with_meta(Some(2024), Some("/beta.jpg".into())),
                )
                .unwrap();
            v.refresh_watchlist_view_if_stale(PageId::Library, w, cx);
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.watchlist_poster_workers == 0
                && v.library.watchlist_posters.contains("m:tmdb:7002")
        })
    });

    // 3. Arriving year metadata filtering out an entry under `from = 2020` drops its poster
    //    and slides/fetches the newly uncovered trailing entry into view.
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.discovery.local_filters.from = 2020;
            v.library.last_watchlist_probe.set(None);
            v.library.latest_metrics = GridMetrics {
                grid_width: 180.0,
                viewport_height: 260.0,
                vis_top: 0.0,
                vis_bottom: 260.0,
                scroll_y: 0.0,
                max_scroll_y: 2000.0,
            };
            // Single column (`180px`) with 1 visible + 2 overscan = 3 materialized entries (indices 0..3).
            // Replace watchlist with: 8000 (unknown year -> 1990 from Seerr, filtered out on commit),
            // 8001, 8002 (in initial materialized 0..3), and 8003 (initially outside materialized at idx 3,
            // slides into idx 2 when 8000 is filtered out!).
            v.watchlist = crate::watchlist::Watchlist::default();
            v.watchlist
                .toggle(crate::watchlist::WatchlistEntry::from_tmdb(
                    8000,
                    false,
                    "Old Film".into(),
                ))
                .unwrap();
            for id in 8001..=8003u64 {
                v.watchlist
                    .toggle(
                        crate::watchlist::WatchlistEntry::from_tmdb(
                            id,
                            false,
                            format!("New Film {id}"),
                        )
                        .with_meta(Some(2024), Some(format!("/f{id}.jpg"))),
                    )
                    .unwrap();
            }
            v.library.feed.watchlist = v.watchlist.clone();
            v.sync_unmatched_watchlist_cache();
            v.sync_watchlist_window_from_library();
            assert_eq!(v.library.watchlist_window.layout.cols, 1);
            assert_eq!(v.library.watchlist_window.materialized, 0..3);
            v.fetch_watchlist_posters(cx);
            let _ = w;
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.watchlist_poster_workers == 0
                && v.library.watchlist_in_flight.is_empty()
                && v.library.watchlist_posters.contains("m:tmdb:8003")
        })
    });
    view.read_with(vcx, |v, _| {
        assert_eq!(v.library.unmatched_watchlist.indices, vec![1, 2, 3]);
        assert!(!v.library.watchlist_posters.contains("m:tmdb:8000"));
        assert!(v.library.watchlist_posters.contains("m:tmdb:8001"));
        assert!(v.library.watchlist_posters.contains("m:tmdb:8002"));
        assert!(v.library.watchlist_posters.contains("m:tmdb:8003"));
    });

    drop(_guard);
    let _ = seerr_thread.join();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn source_picker_shows_start_from_beginning_for_resumable_sources(cx: &mut TestAppContext) {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn mock_server(server_id: &str, name: &str) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_id = server_id.to_owned();
        let name = name.to_owned();
        let handle = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = if i == 0 {
                    json!({
                        "AccessToken": format!("tok-{server_id}"),
                        "ServerId": server_id,
                        "User": { "Id": "user-1", "Name": "viewer" }
                    })
                    .to_string()
                } else {
                    json!({ "Id": server_id, "ServerName": name }).to_string()
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
        });
        let server = Server::login(&format!("http://{addr}"), "viewer", "pass").unwrap();
        handle.join().unwrap();
        server
    }

    let server_a = mock_server("srv-a", "Hyp3z");
    let server_b = mock_server("srv-b", "Bones Media");

    let mut copy_a = make_movie("digger-a", Some("999"), "2026-12-20", &server_a.id);
    copy_a.title = "Digger".into();
    copy_a.sources = vec![jellyfin::Source {
        id: "src-a".into(),
        quality: "1080p · SDR · HEVC · EAC3".into(),
        bitrate: "1.9 Mbps".into(),
        bitrate_bps: Some(1_900_000),
        name: "Digger.mkv".into(),
    }];

    let mut copy_b = make_movie("digger-b", Some("999"), "2026-12-20", &server_b.id);
    copy_b.title = "Digger".into();
    copy_b.resume = 4.;
    copy_b.sources = vec![jellyfin::Source {
        id: "src-b".into(),
        quality: "1080p · SDR · HEVC · AAC".into(),
        bitrate: "2.0 Mbps".into(),
        bitrate_bps: Some(2_000_000),
        name: "Digger.mkv".into(),
    }];

    let (session, cx) = crate::tests::setup(cx);
    let draw = |cx: &mut gpui::VisualTestContext| {
        for _ in 0..2 {
            cx.update(|w, app| w.draw(app).clear(app));
            cx.run_until_parked();
        }
    };
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| {
        session.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            v.library.accounts = vec![server_a, server_b];
            v.library.titles = vec![Title {
                copies: vec![(0, copy_a), (1, copy_b)],
            }];
            v.library.selected = 0;
            v.edit_preferences(|p| p.cinema.enabled = true, cx);
            v.show_sources(0, w, cx);
        });
    });
    draw(cx);

    // Non-resumable source has only Play; resumable source has both Start from beginning and Resume.
    assert!(cx.debug_bounds("start-0-0").is_some());
    assert!(cx.debug_bounds("restart-0-0").is_none());
    let panel = cx.debug_bounds("source-picker").unwrap();
    let restart = cx.debug_bounds("restart-1-0").unwrap();
    let resume = cx.debug_bounds("start-1-0").unwrap();
    assert!(restart.left() >= panel.left() && resume.right() <= panel.right());
    assert!(restart.right() <= resume.left());

    // Compact layout keeps both buttons inside the picker without overlapping.
    cx.simulate_resize(crate::COMPACT_SIZE);
    draw(cx);
    let compact_panel = cx.debug_bounds("source-picker").unwrap();
    let compact_restart = cx.debug_bounds("restart-1-0").unwrap();
    let compact_resume = cx.debug_bounds("start-1-0").unwrap();
    assert!(compact_restart.left() >= compact_panel.left());
    assert!(compact_resume.right() <= compact_panel.right());
    assert!(
        compact_restart.right() <= compact_resume.left()
            || compact_restart.bottom() <= compact_resume.top()
    );

    // Clicking Start from beginning on a resumable movie treats resume as 0 and offers Cinema Mode.
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    let restart_center = cx.debug_bounds("restart-1-0").unwrap().center();
    cx.simulate_click(restart_center, Default::default());
    draw(cx);
    session.read_with(cx, |v, _| {
        assert!(v.library.restart_once);
        assert!(v.library.starting_from_beginning());
        assert_eq!(v.library.choice, Some((1, 0)));
    });

    // Backing out of Cinema Mode clears restart_once and restores both buttons in the source list.
    let back_center = cx.debug_bounds("other-source").unwrap().center();
    cx.simulate_click(back_center, Default::default());
    draw(cx);
    session.read_with(cx, |v, _| {
        assert!(!v.library.restart_once);
        assert!(!v.library.starting_from_beginning());
        assert_eq!(v.library.choice, None);
    });
    assert!(cx.debug_bounds("restart-1-0").is_some());
    assert!(cx.debug_bounds("start-1-0").is_some());

    // When opened already in restart_from_beginning mode, no duplicate restart button is rendered.
    cx.update(|_, app| {
        session.update(app, |v, cx| {
            v.library.restart_from_beginning = true;
            cx.notify();
        });
    });
    draw(cx);
    assert!(cx.debug_bounds("start-1-0").is_some());
    assert!(cx.debug_bounds("restart-1-0").is_none());
}

#[test]
fn poster_cache_lru_evicts_oldest_unpinned_and_refreshes_on_touch() {
    let mut cache: PosterCache<&'static str> = PosterCache::new(3);
    assert!(cache.insert_lru(0, "a", Some(0)).is_empty());
    assert!(cache.insert_lru(1, "b", Some(1)).is_empty());
    assert!(cache.insert_lru(2, "c", Some(2)).is_empty());
    assert_eq!(cache.len(), 3);

    // Touching entry 0 makes entry 1 the least recently used.
    assert!(cache.touch(0));
    assert!(!cache.touch(99));
    let evicted = cache.insert_lru(3, "d", Some(3));
    assert_eq!(evicted, vec!["b"]);
    assert_eq!(cache.get(0), Some(&"a"));
    assert_eq!(cache.get(1), None);
    assert_eq!(cache.get(2), Some(&"c"));
    assert_eq!(cache.get(3), Some(&"d"));

    // Pinning the oldest entry (2) protects it and evicts the next oldest (0).
    let evicted = cache.insert_lru(4, "e", Some(2));
    assert_eq!(evicted, vec!["a"]);
    assert_eq!(cache.get(2), Some(&"c"));
    assert_eq!(cache.get(0), None);
    assert_eq!(cache.len(), 3);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn rail_backdrops_load_lazily_respect_sidebar_visibility_and_debounce_hover(
    cx: &mut TestAppContext,
) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let image_hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));

    let stop_bg = stop.clone();
    let image_bg = image_hits.clone();
    let server_thread = std::thread::spawn(move || {
        let items: Vec<_> = ["film-0", "film-1", "film-2", "film-3"]
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                json!({
                    "Id": id,
                    "Type": "Movie",
                    "Name": format!("Title {i}"),
                    "ProductionYear": 2020 + i,
                    "DateCreated": format!("2026-12-{:02}", 20 - i),
                    "ProviderIds": { "Tmdb": format!("{}", 500 + i) },
                    "ImageTags": { "Primary": format!("p-{i}") },
                    "BackdropImageTags": [format!("bg-{i}")],
                    "RunTimeTicks": 600_000_000_000u64,
                })
            })
            .collect();

        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("");
            if path.contains("/Images/") {
                let key = path.split('?').next().unwrap_or(path).to_owned();
                *image_bg.lock().unwrap().entry(key).or_insert(0) += 1;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    TINY_JPG.len()
                );
                let _ = stream.write_all(TINY_JPG);
                continue;
            }
            let payload = if path.contains("AuthenticateByName") {
                json!({
                    "User": { "Id": "user-1" },
                    "ServerId": "srv-rail-lazy",
                    "AccessToken": "tok-test"
                })
            } else if path.contains("System/Info/Public") {
                json!({ "ServerName": "Home" })
            } else if path.contains("/UserItems/Resume") {
                json!({ "Items": [] })
            } else if path.contains("/Items?") {
                json!({ "Items": items.clone() })
            } else {
                json!({})
            };
            let text = payload.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });

    struct StopGuard(Arc<AtomicBool>, std::net::SocketAddr);
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.1);
        }
    }
    let _guard = StopGuard(stop.clone(), addr);

    let server = Server::login(&format!("http://{addr}"), "viewer", "pass").unwrap();
    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1380.), px(960.)));

    let draw = |vcx: &mut gpui::VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
    let pump_until =
        |vcx: &mut gpui::VisualTestContext,
         cond: &mut dyn FnMut(&mut gpui::VisualTestContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                if cond(vcx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for lazy rail backdrop state"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
    let hits_for = |path: &str| *image_hits.lock().unwrap().get(path).unwrap_or(&0);
    let total_backdrop_hits = || {
        image_hits
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k.contains("/Images/Backdrop"))
            .map(|(_, &v)| v)
            .sum::<usize>()
    };

    // 1. Collapsed sidebar on open fetches ZERO rail backdrops while grid posters load.
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Library, cx);
            v.library.last_rendered_epoch = v.epoch;
        });
    });
    draw(vcx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        });
    });
    draw(vcx);
    assert!(view.read_with(vcx, |v, _| v.preferences.snapshot().sidebar_collapsed));

    vcx.update(|w, app| {
        view.update(app, |v, cx| v.connected(server, w, cx));
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            !v.busy
                && !v.library.initial_pending
                && v.library.feed.grid.len() == 4
                && v.library.posters.len() == 4
        })
    });
    draw(vcx);
    assert_eq!(total_backdrop_hits(), 0);
    assert_eq!(
        view.read_with(vcx, |v, _| v.library.rail_backdrops.len()),
        0
    );

    // Highlighting another item while collapsed still fetches ZERO rail backdrops.
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.highlight(1, w, cx));
    });
    draw(vcx);
    assert_eq!(total_backdrop_hits(), 0);

    // 2. Expanding the sidebar immediately fetches ONLY the currently selected item (film-1).
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.rail_backdrops.get(1).is_some() && v.library.rail_backdrop_workers == 0
        })
    });
    draw(vcx);
    assert_eq!(hits_for("/Items/film-1/Images/Backdrop"), 1);
    assert_eq!(total_backdrop_hits(), 1);
    assert_eq!(
        view.read_with(vcx, |v, _| v.library.rail_backdrops.len()),
        1
    );

    // 3. Narrow layout autohides the sidebar (0 fetches), and opening the narrow sidebar
    // triggers a lazy fetch for the selected item (film-2).
    vcx.simulate_resize(gpui::size(px(800.), px(760.)));
    draw(vcx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.highlight(2, w, cx));
    });
    draw(vcx);
    assert_eq!(hits_for("/Items/film-2/Images/Backdrop"), 0);
    assert_eq!(total_backdrop_hits(), 1);

    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            assert!(v.dispatch_shell_action(ShellAction::Sidebar, w, cx));
        });
    });
    draw(vcx);
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.rail_backdrops.get(2).is_some() && v.library.rail_backdrop_workers == 0
        })
    });
    assert_eq!(hits_for("/Items/film-2/Images/Backdrop"), 1);
    assert_eq!(total_backdrop_hits(), 2);

    // 4. Return to wide layout and verify 120ms debounced pointer hover:
    // grazing card 0 -> moving to card 3 cancels card 0 and only fetches settled card 3.
    vcx.simulate_resize(gpui::size(px(1380.), px(960.)));
    for _ in 0..3 {
        draw(vcx);
        vcx.run_until_parked();
    }
    let card0 = vcx.debug_bounds("library-card-0").unwrap().center();
    let card3 = vcx.debug_bounds("library-card-3").unwrap().center();
    let search_box = vcx.debug_bounds("search").unwrap().center();

    // Hover card 0 briefly then leave before 120ms: must cancel without selecting or fetching.
    vcx.simulate_mouse_move(card0, None, Default::default());
    vcx.background_executor
        .advance_clock(Duration::from_millis(60));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 2);
    assert_eq!(hits_for("/Items/film-0/Images/Backdrop"), 0);

    vcx.simulate_mouse_move(search_box, None, Default::default());
    vcx.background_executor
        .advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 2);
    assert_eq!(hits_for("/Items/film-0/Images/Backdrop"), 0);

    // Graze card 0 for 60ms then settle on card 3: card 0 must be cancelled, card 3 fetched.
    vcx.simulate_mouse_move(card0, None, Default::default());
    vcx.background_executor
        .advance_clock(Duration::from_millis(60));
    vcx.run_until_parked();
    vcx.simulate_mouse_move(card3, None, Default::default());
    vcx.background_executor
        .advance_clock(Duration::from_millis(70));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 2);
    assert_eq!(hits_for("/Items/film-0/Images/Backdrop"), 0);
    assert_eq!(hits_for("/Items/film-3/Images/Backdrop"), 0);

    vcx.background_executor
        .advance_clock(Duration::from_millis(60));
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.selected == 3
                && v.library.rail_backdrops.get(3).is_some()
                && v.library.rail_backdrop_workers == 0
        })
    });
    assert_eq!(hits_for("/Items/film-0/Images/Backdrop"), 0);
    assert_eq!(hits_for("/Items/film-3/Images/Backdrop"), 1);

    // 5. Keyboard focus updates selection immediately (0ms debounce) and cancels pending hover.
    vcx.simulate_mouse_move(card0, None, Default::default());
    assert!(view.read_with(vcx, |v, _| v.library.hover_job.is_some()));
    let card0_focus = view.read_with(vcx, |v, _| {
        v.library.card_focus.get(&0).unwrap().handle.clone()
    });
    // Start a pending hover on card 2, then focus card 0 via keyboard immediately.
    let card2 = vcx.debug_bounds("library-card-2").unwrap().center();
    vcx.simulate_mouse_move(card2, None, Default::default());
    assert!(view.read_with(vcx, |v, _| v.library.hovered == Some(2)));
    vcx.update(|w, app| w.focus(&card0_focus, app));
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 0);
    assert!(view.read_with(vcx, |v, _| v.library.hover_job.is_none()));
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            v.library.rail_backdrops.get(0).is_some() && v.library.rail_backdrop_workers == 0
        })
    });
    assert_eq!(hits_for("/Items/film-0/Images/Backdrop"), 1);
    vcx.background_executor
        .advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 0);

    // 6. Revisiting a previously viewed title hits the bounded LRU cache with zero extra fetches.
    vcx.update(|w, app| {
        view.update(app, |v, cx| v.highlight(1, w, cx));
    });
    vcx.run_until_parked();
    assert_eq!(hits_for("/Items/film-1/Images/Backdrop"), 1);

    // 7. Navigating away cancels any pending hover debounce timer.
    vcx.simulate_mouse_move(card3, None, Default::default());
    assert!(view.read_with(vcx, |v, _| v.library.hover_job.is_some()));
    vcx.update(|_, app| {
        view.update(app, |v, cx| v.go(PageId::Discovery, cx));
    });
    assert!(view.read_with(vcx, |v, _| v.library.hover_job.is_none()));
    vcx.background_executor
        .advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 1);

    drop(_guard);
    let _ = server_thread.join();
}

#[cfg(debug_assertions)]
const TINY_JPG: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x60,
    0x00, 0x60, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x03, 0x02, 0x02, 0x03,
    0x03, 0x03, 0x03, 0x04, 0x03, 0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04, 0x05, 0x0a, 0x07,
    0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b, 0x0a, 0x0b, 0x0b, 0x0d, 0x0e, 0x12, 0x10, 0x0d,
    0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10, 0x11, 0x13, 0x14, 0x15, 0x15, 0x15, 0x0c, 0x0f,
    0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x03, 0x04,
    0x04, 0x05, 0x04, 0x05, 0x09, 0x05, 0x05, 0x09, 0x14, 0x0d, 0x0b, 0x0d, 0x14, 0x14, 0x14, 0x14,
    0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
    0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
    0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0xff, 0xc0,
    0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x02, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
    0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
    0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
    0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
    0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23,
    0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17,
    0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5,
    0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1,
    0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00,
    0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
    0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
    0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
    0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27,
    0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
    0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4,
    0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf9,
    0xb2, 0x8a, 0x28, 0xaf, 0xd2, 0x0f, 0x82, 0x3f, 0xff, 0xd9,
];

#[test]
fn remapping_a_shared_backdrop_respects_the_lru_limit() {
    let mut cache = PosterCache::new(2);
    cache.insert_lru(0, "series", None);
    cache.insert_lru(1, "movie", None);
    let evicted = cache.remap(2, 40, Some, |i| Some(usize::from(i == 39)), |v| *v);
    assert_eq!(cache.len(), 2);
    assert!(evicted.is_empty(), "both textures are still in use");
    assert_eq!(cache.get(0), Some(&"series"));
    assert_eq!(cache.get(39), Some(&"movie"));
}

#[gpui::test]
fn scrolling_a_hovered_card_into_overscan_cancels_its_preview(cx: &mut TestAppContext) {
    let (view, vcx) = crate::tests::setup(cx);
    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Library;
            v.library.last_rendered_epoch = v.epoch;
            v.library.feed.reset(1, None, 0);
            v.library.feed.apply_batch(
                vec![BatchOutcome {
                    server: 0,
                    result: Ok(page_of("hover", 0, 24, "srv0")),
                }],
                &mut v.library.titles,
                |copies| Title { copies },
                |title| &mut title.copies,
            );
            v.library.selected = 0;
            let initial = GridMetrics::default();
            v.sync_library_viewport(v.library.generation, initial, false, w, cx);
            v.hover_library_card(1, true, w, cx);
            assert!(v.library.hover_job.is_some());
            let scroll = v.library.window.layout.row_stride;
            let scrolled = GridMetrics {
                vis_top: scroll,
                vis_bottom: initial.vis_bottom + scroll,
                scroll_y: scroll,
                max_scroll_y: 4. * scroll,
                ..initial
            };
            v.sync_library_viewport(v.library.generation, scrolled, true, w, cx);
            assert!(v.library.window.materialized.contains(&0));
            assert!(!v.library.window.visible.contains(&0));
            assert!(v.library.hover_job.is_none());
        });
    });
    vcx.background_executor.advance_clock(HOVER_DEBOUNCE);
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.library.selected), 0);
}
