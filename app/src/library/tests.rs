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
            let added = format!("2026-{:02}-{:02}", 12 - (n / 28).min(11), 28 - (n % 28));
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

    let mut older = make_movie("s0-25", Some("10025"), "2026-12-03", "srv0");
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
        make_movie("s0-24", Some("10024"), "2026-12-04", "srv0"),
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

    // Server 0 ignores StartIndex and returns the exact same 24 items again.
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
        let outer_ratio = layout.poster_height / layout.card_width;
        assert!(
            (1.38..=1.48).contains(&outer_ratio),
            "outer aspect ratio out of range at width={width}: {outer_ratio}"
        );
        let inner_ratio = layout.poster_height / (layout.card_width - 14.0);
        assert!(
            (1.48..=1.65).contains(&inner_ratio),
            "inner 2:3 artwork ratio out of range at width={width}: {inner_ratio}"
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
#[gpui::test]
fn library_cards_fill_each_row_and_scroll_under_a_fixed_toolbar(cx: &mut TestAppContext) {
    let (session, cx) = crate::tests::setup(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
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
        let added = format!("2026-12-{:02}", 28 - n);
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
    let s0_b1 = vec![make_movie("s0-last", Some("50999"), "2026-11-01", "srv0")];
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
