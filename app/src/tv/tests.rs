use super::*;
use crate::jellyfin::Season;
use serde_json::json;

#[allow(clippy::too_many_arguments)]
fn make_episode(
    account: &str,
    series_id: &str,
    id: &str,
    title: &str,
    season_num: Option<u32>,
    ep_num: Option<u32>,
    duration_secs: f64,
    resume_secs: f64,
    played: bool,
    last_played: &str,
) -> Movie {
    let runtime_ticks = (duration_secs * 10_000_000.0).round() as u64;
    let position_ticks = (resume_secs * 10_000_000.0).round() as u64;
    let mut ep = Movie::parse(
        &json!({
            "Id": id,
            "Name": title,
            "Type": "Episode",
            "Overview": format!("Spoiler plot for {title}"),
            "RunTimeTicks": runtime_ticks,
            "UserData": {
                "PlaybackPositionTicks": position_ticks,
                "Played": played,
                "LastPlayedDate": last_played,
            }
        }),
        account,
    )
    .expect("valid episode fixture");
    ep.series_id = Some(series_id.into());
    ep.season_number = season_num;
    ep.episode_number = ep_num;
    ep.played = played;
    ep.resume = if resume_secs > 0.0 && (duration_secs == 0.0 || resume_secs < duration_secs) {
        resume_secs
    } else {
        0.0
    };
    ep
}

fn make_series(account: &str, id: &str, title: &str) -> Movie {
    Movie::parse(
        &json!({
            "Id": id,
            "Name": title,
            "Type": "Series",
            "ProductionYear": 2024,
            "Overview": "A serialized drama."
        }),
        account,
    )
    .expect("valid series fixture")
}

#[test]
fn seasons_sort_regular_ascending_put_specials_last_and_deduplicate() {
    let raw = vec![
        Season {
            id: "s0".into(),
            name: "Specials".into(),
            number: 0,
            played: false,
            unplayed_count: None,
        },
        Season {
            id: "s3".into(),
            name: "Season 3".into(),
            number: 3,
            played: false,
            unplayed_count: None,
        },
        Season {
            id: "  ".into(),
            name: "Blank".into(),
            number: 1,
            played: false,
            unplayed_count: None,
        },
        Season {
            id: "s1".into(),
            name: "".into(),
            number: 1,
            played: true,
            unplayed_count: Some(0),
        },
        Season {
            id: "s1".into(),
            name: "Duplicate Season 1".into(),
            number: 1,
            played: false,
            unplayed_count: Some(2),
        },
        Season {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
            played: false,
            unplayed_count: Some(4),
        },
    ];
    let sorted = model::sort_seasons(raw);
    let ids: Vec<&str> = sorted.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["s1", "s2", "s3", "s0"]);
    assert!(sorted[0].played);
    assert_eq!(sorted[0].unplayed_count, Some(0));
    assert_eq!(sorted[1].unplayed_count, Some(4));
    let entries: Vec<_> = sorted.into_iter().map(SeasonEntry::from).collect();
    assert_eq!(model::season_label(&entries[0]), "Season 1");
    assert_eq!(model::season_label(&entries[3]), "Specials");
}

#[test]
fn episodes_sort_by_number_and_keep_unnumbered_trailing() {
    let raw = vec![
        make_episode(
            "srv:u1",
            "show",
            "extra",
            "Bonus",
            Some(1),
            None,
            600.,
            0.,
            false,
            "",
        ),
        make_episode(
            "srv:u1",
            "show",
            "e3",
            "Third",
            Some(1),
            Some(3),
            2400.,
            0.,
            false,
            "",
        ),
        make_episode(
            "srv:u1",
            "show",
            "e1",
            "First",
            Some(1),
            Some(1),
            2400.,
            0.,
            false,
            "",
        ),
        make_episode(
            "srv:u1",
            "show",
            "e1",
            "Duplicate First",
            Some(1),
            Some(1),
            2400.,
            0.,
            false,
            "",
        ),
        make_episode(
            "srv:u1",
            "show",
            "e2",
            "Second",
            Some(1),
            Some(2),
            2400.,
            0.,
            false,
            "",
        ),
    ];
    let sorted = model::sort_episodes(raw);
    let ids: Vec<&str> = sorted.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["e1", "e2", "e3", "extra"]);
}

#[test]
fn preferred_episode_strongly_prefers_resume_then_next_unwatched_then_first() {
    // 1. All unwatched -> E1.
    let fresh = vec![
        make_episode(
            "a",
            "s",
            "e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            0.,
            false,
            "",
        ),
        make_episode(
            "a",
            "s",
            "e2",
            "Two",
            Some(1),
            Some(2),
            2400.,
            0.,
            false,
            "",
        ),
    ];
    assert_eq!(model::pick_preferred_episode(&fresh), Some(0));

    // 2. E1 watched, E2 & E3 unwatched -> E2 (next unwatched).
    let next_up = vec![
        make_episode(
            "a",
            "s",
            "e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            0.,
            true,
            "2026-12-01",
        ),
        make_episode(
            "a",
            "s",
            "e2",
            "Two",
            Some(1),
            Some(2),
            2400.,
            0.,
            false,
            "",
        ),
        make_episode(
            "a",
            "s",
            "e3",
            "Three",
            Some(1),
            Some(3),
            2400.,
            0.,
            false,
            "",
        ),
    ];
    assert_eq!(model::pick_preferred_episode(&next_up), Some(1));

    // 3. Multiple in-progress -> prefers newest `last_played` unwatched resume.
    let multi_resume = vec![
        make_episode(
            "a",
            "s",
            "e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            400.,
            false,
            "2026-12-01",
        ),
        make_episode(
            "a",
            "s",
            "e2",
            "Two",
            Some(1),
            Some(2),
            2400.,
            900.,
            false,
            "2026-12-05",
        ),
        make_episode(
            "a",
            "s",
            "e3",
            "Three",
            Some(1),
            Some(3),
            2400.,
            300.,
            true,
            "2026-12-09",
        ),
    ];
    assert_eq!(model::pick_preferred_episode(&multi_resume), Some(1));

    // 4. All watched, but E2 has active rewatch resume -> prefers E2 resume.
    let rewatch = vec![
        make_episode(
            "a",
            "s",
            "e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            0.,
            true,
            "2026-12-01",
        ),
        make_episode(
            "a",
            "s",
            "e2",
            "Two",
            Some(1),
            Some(2),
            2400.,
            500.,
            true,
            "2026-12-08",
        ),
        make_episode(
            "a",
            "s",
            "e3",
            "Three",
            Some(1),
            Some(3),
            2400.,
            0.,
            true,
            "2026-12-02",
        ),
    ];
    assert_eq!(model::pick_preferred_episode(&rewatch), Some(1));

    // 5. All watched with no resume -> falls back to E1.
    let completed = vec![
        make_episode(
            "a",
            "s",
            "e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            0.,
            true,
            "2026-12-01",
        ),
        make_episode(
            "a",
            "s",
            "e2",
            "Two",
            Some(1),
            Some(2),
            2400.,
            0.,
            true,
            "2026-12-02",
        ),
    ];
    assert_eq!(model::pick_preferred_episode(&completed), Some(0));
}

#[test]
fn series_cta_prefers_in_progress_episode_across_loaded_seasons() {
    let seasons = vec![
        SeasonEntry {
            id: "s1".into(),
            name: "Season 1".into(),
            number: 1,
        },
        SeasonEntry {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
        },
    ];
    let mut episodes = HashMap::new();
    episodes.insert(
        "s1".into(),
        vec![make_episode(
            "a",
            "show",
            "s1e1",
            "Pilot",
            Some(1),
            Some(1),
            2400.,
            0.,
            true,
            "2026-12-01",
        )],
    );
    episodes.insert(
        "s2".into(),
        vec![make_episode(
            "a",
            "show",
            "s2e1",
            "Return",
            Some(2),
            Some(1),
            2400.,
            720.,
            false,
            "2026-12-09",
        )],
    );
    // Even if user browses back to Season 1, hero CTA still prefers active resume in Season 2.
    let cta = model::pick_series_cta(&seasons, &episodes, Some("s1")).unwrap();
    assert_eq!(cta.season_id, "s2");
    assert_eq!(cta.episode.id, "s2e1");
}

#[test]
fn next_episode_advances_within_season_across_seasons_and_enforces_account_scope() {
    let seasons = vec![
        SeasonEntry {
            id: "s1".into(),
            name: "Season 1".into(),
            number: 1,
        },
        SeasonEntry {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
        },
        SeasonEntry {
            id: "s0".into(),
            name: "Specials".into(),
            number: 0,
        },
    ];
    let mut episodes = HashMap::new();
    episodes.insert(
        "s1".into(),
        vec![
            make_episode(
                "main:owner",
                "show",
                "s1e1",
                "One",
                Some(1),
                Some(1),
                2400.,
                0.,
                true,
                "",
            ),
            make_episode(
                "main:owner",
                "show",
                "s1e2",
                "Two",
                Some(1),
                Some(2),
                2400.,
                0.,
                false,
                "",
            ),
        ],
    );
    episodes.insert(
        "s2".into(),
        vec![make_episode(
            "main:owner",
            "show",
            "s2e1",
            "Premiere",
            Some(2),
            Some(1),
            2400.,
            0.,
            false,
            "",
        )],
    );
    episodes.insert(
        "s0".into(),
        vec![make_episode(
            "main:owner",
            "show",
            "sp1",
            "Special",
            Some(0),
            Some(1),
            1200.,
            0.,
            false,
            "",
        )],
    );

    // Intra-season advance.
    let n1 = model::next_episode("main:owner", "main:owner", &seasons, &episodes, "s1e1").unwrap();
    assert_eq!(n1.id, "s1e2");

    // Cross-season advance from S1 finale to S2 premiere.
    let n2 = model::next_episode("main:owner", "main:owner", &seasons, &episodes, "s1e2").unwrap();
    assert_eq!(n2.id, "s2e1");

    // Final regular episode does NOT jump automatically into Specials.
    assert!(model::next_episode("main:owner", "main:owner", &seasons, &episodes, "s2e1").is_none());

    // Different account on same server is strictly rejected.
    assert!(model::next_episode("main:guest", "main:owner", &seasons, &episodes, "s1e1").is_none());
    assert!(model::next_episode("", "main:owner", &seasons, &episodes, "s1e1").is_none());
}

#[test]
fn next_episode_never_skips_over_an_unloaded_middle_season() {
    let seasons = vec![
        SeasonEntry {
            id: "s1".into(),
            name: "Season 1".into(),
            number: 1,
        },
        SeasonEntry {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
        },
        SeasonEntry {
            id: "s3".into(),
            name: "Season 3".into(),
            number: 3,
        },
    ];
    let mut episodes = HashMap::new();
    episodes.insert(
        "s1".into(),
        vec![make_episode(
            "srv:a",
            "show",
            "s1e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            0.,
            false,
            "",
        )],
    );
    episodes.insert(
        "s3".into(),
        vec![make_episode(
            "srv:a",
            "show",
            "s3e1",
            "Three",
            Some(3),
            Some(1),
            2400.,
            0.,
            false,
            "",
        )],
    );
    // Season 2 is not cached; must NOT jump from S1 directly to S3.
    assert!(model::next_episode("srv:a", "srv:a", &seasons, &episodes, "s1e1").is_none());
}

#[test]
fn tv_next_and_record_playback_respect_account_scoping_and_update_state() {
    let mut tv = Tv::default();
    assert!(!tv.is_open());
    assert!(tv.next("srv:me", "e1").is_none());

    let mut scene = SeriesScene::new(
        "srv:me".into(),
        "Home".into(),
        "show-1".into(),
        make_series("srv:me", "show-1", "Signal"),
        PageId::Library,
        None,
        960.,
    );
    scene.seasons = vec![SeasonEntry {
        id: "s1".into(),
        name: "Season 1".into(),
        number: 1,
    }];
    scene.selected_season = Some("s1".into());
    scene.episodes.insert(
        "s1".into(),
        vec![
            make_episode(
                "srv:me",
                "show-1",
                "e1",
                "First",
                Some(1),
                Some(1),
                2400.,
                0.,
                false,
                "",
            ),
            make_episode(
                "srv:me",
                "show-1",
                "e2",
                "Second",
                Some(1),
                Some(2),
                2400.,
                0.,
                false,
                "",
            ),
        ],
    );
    tv.active = Some(scene);

    assert!(tv.is_open());
    assert_eq!(tv.next("srv:me", "e1").unwrap().id, "e2");
    assert!(tv.next("srv:other", "e1").is_none());

    // Wrong account cannot mutate cached episode progress.
    assert!(!tv.record_playback("srv:other", "e1", 600.0, false));
    assert_eq!(tv.active.as_ref().unwrap().episodes["s1"][0].resume, 0.0);

    // Pause mid-episode updates resume without marking played.
    assert!(tv.record_playback("srv:me", "e1", 600.0, false));
    let ep1 = &tv.active.as_ref().unwrap().episodes["s1"][0];
    assert_eq!(ep1.resume, 600.0);
    assert!(!ep1.played);

    let scene = tv.active.as_ref().unwrap();
    assert_eq!(scene.played_season.as_deref(), Some("s1"));
    let mut stale = scene.episodes["s1"].clone();
    stale[0].resume = 0.;
    stale[0].local_playback = None;
    stale[1].resume = 90.;
    stale[1].last_played = "2026-02-01".into();
    model::merge_local_playback(&scene.episodes["s1"], &mut stale);
    assert_eq!(stale[0].resume, 600.);
    assert_eq!(model::pick_preferred_episode(&stale), Some(0));

    // Natural completion clears resume and marks played.
    assert!(tv.record_playback("srv:me", "e1", 2400.0, true));
    let ep1 = &tv.active.as_ref().unwrap().episodes["s1"][0];
    assert_eq!(ep1.resume, 0.0);
    assert!(ep1.played);
}

#[test]
fn spoiler_guard_hides_unwatched_until_individually_revealed_and_shows_watched() {
    let ep_unwatched = make_episode(
        "a",
        "s",
        "e1",
        "Mystery",
        Some(1),
        Some(1),
        2400.,
        0.,
        false,
        "",
    );
    let ep_in_progress = make_episode(
        "a",
        "s",
        "e2",
        "Cliffhanger",
        Some(1),
        Some(2),
        2400.,
        600.,
        false,
        "",
    );
    let ep_watched = make_episode(
        "a",
        "s",
        "e3",
        "Aftermath",
        Some(1),
        Some(3),
        2400.,
        0.,
        true,
        "",
    );

    let mut revealed = HashSet::new();
    assert!(model::is_spoiler_hidden(&ep_unwatched, &revealed));
    assert!(model::is_spoiler_hidden(&ep_in_progress, &revealed));
    assert!(!model::is_spoiler_hidden(&ep_watched, &revealed));

    // Progress is still exposed on an in-progress unwatched episode.
    assert_eq!(model::episode_progress_percent(&ep_in_progress), Some(25.0));

    // Revealing e1 unlocks ONLY e1, leaving e2 hidden.
    revealed.insert("e1".into());
    assert!(!model::is_spoiler_hidden(&ep_unwatched, &revealed));
    assert!(model::is_spoiler_hidden(&ep_in_progress, &revealed));

    // Hiding e1 re-engages the spoiler guard.
    revealed.remove("e1");
    assert!(model::is_spoiler_hidden(&ep_unwatched, &revealed));
}

#[test]
fn season_known_watched_respects_unplayed_count_played_and_specials() {
    let season = |number, played, unplayed_count| Season {
        id: format!("s{number}"),
        name: format!("Season {number}"),
        number,
        played,
        unplayed_count,
    };
    assert!(model::season_known_watched(&season(1, true, Some(0))));
    assert!(model::season_known_watched(&season(2, false, Some(0))));
    assert!(model::season_known_watched(&season(3, true, None)));
    // Non-zero UnplayedItemCount overrides stale Played=true.
    assert!(!model::season_known_watched(&season(4, true, Some(2))));
    assert!(!model::season_known_watched(&season(5, false, Some(1))));
    // Missing UserData falls back conservatively to fetching episodes.
    assert!(!model::season_known_watched(&season(6, false, None)));
    // Specials (season 0) are never auto-skipped.
    assert!(!model::season_known_watched(&season(0, true, Some(0))));
}

#[test]
fn initial_series_load_skips_watched_seasons_without_serial_episode_requests() {
    let mock_server = |replies: Vec<(u16, serde_json::Value)>| {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}/base", listener.local_addr().unwrap());
        let mut all = vec![
            (
                200,
                json!({"User":{"Id":"u1"}, "ServerId":"srv1", "AccessToken":"tok"}),
            ),
            (200, json!({"ServerName": "Mock"})),
        ];
        all.extend(replies);
        let handle = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for (code, body) in all {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut head = String::new();
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut buf = vec![0; len];
                let _ = reader.read_exact(&mut buf);
                heads.push(head);
                let text = body.to_string();
                write!(
                    stream,
                    "HTTP/1.1 {code} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
            heads
        });
        let server = Server::login(&addr, "viewer", "pw").unwrap();
        (server, handle)
    };

    // Case 1: Seasons 1..3 watched, Season 4 unwatched -> ONLY 1 episodes() HTTP call (Season 4).
    let (server, worker) = mock_server(vec![
        (
            200,
            json!({
                "Items": [
                    {"Id": "s1", "Type": "Season", "SeriesId": "show1", "IndexNumber": 1, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                    {"Id": "s2", "Type": "Season", "SeriesId": "show1", "IndexNumber": 2, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                    {"Id": "s3", "Type": "Season", "SeriesId": "show1", "IndexNumber": 3, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                    {"Id": "s4", "Type": "Season", "SeriesId": "show1", "IndexNumber": 4, "UserData": {"Played": false, "UnplayedItemCount": 5}},
                    {"Id": "s5", "Type": "Season", "SeriesId": "show1", "IndexNumber": 5, "UserData": {"Played": false, "UnplayedItemCount": 8}}
                ]
            }),
        ),
        (
            200,
            json!({
                "Items": [
                    {"Id": "s4e1", "Type": "Episode", "SeriesId": "show1", "Name": "Next Up", "ParentIndexNumber": 4, "IndexNumber": 1, "UserData": {"Played": false}}
                ]
            }),
        ),
    ]);
    let loaded = load_initial_series(&server, "show1", None, None).unwrap();
    let reqs = worker.join().unwrap();
    assert_eq!(loaded.initial_season.as_deref(), Some("s4"));
    assert_eq!(loaded.episodes.len(), 1);
    assert!(loaded.episodes.contains_key("s4"));
    // login + public info + 1 Seasons GET + 1 Episodes GET (s4 only!).
    assert_eq!(reqs.len(), 4);
    assert!(reqs[3].contains("SeasonId=s4"));

    // Case 2: All regular seasons watched -> skips all during scan and fetches ONLY Season 1 once.
    let (server, worker) = mock_server(vec![
        (
            200,
            json!({
                "Items": [
                    {"Id": "s1", "Type": "Season", "SeriesId": "show2", "IndexNumber": 1, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                    {"Id": "s2", "Type": "Season", "SeriesId": "show2", "IndexNumber": 2, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                    {"Id": "s3", "Type": "Season", "SeriesId": "show2", "IndexNumber": 3, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                    {"Id": "s0", "Type": "Season", "SeriesId": "show2", "IndexNumber": 0, "UserData": {"Played": false, "UnplayedItemCount": 2}}
                ]
            }),
        ),
        (
            200,
            json!({
                "Items": [
                    {"Id": "s1e1", "Type": "Episode", "SeriesId": "show2", "Name": "Pilot", "ParentIndexNumber": 1, "IndexNumber": 1, "UserData": {"Played": true}}
                ]
            }),
        ),
    ]);
    let loaded = load_initial_series(&server, "show2", None, None).unwrap();
    let reqs = worker.join().unwrap();
    assert_eq!(loaded.initial_season.as_deref(), Some("s1"));
    assert_eq!(loaded.episodes.len(), 1);
    assert!(loaded.episodes.contains_key("s1"));
    assert_eq!(reqs.len(), 4);
    assert!(reqs[3].contains("SeasonId=s1"));

    // Mixed metadata: a later season without a count must not displace a skipped
    // first season when its episode list also turns out to be fully watched.
    let (server, worker) = mock_server(vec![
        (
            200,
            json!({"Items": [
                {"Id":"s1","Type":"Season","SeriesId":"show3","IndexNumber":1,"UserData":{"Played":true}},
                {"Id":"s2","Type":"Season","SeriesId":"show3","IndexNumber":2}
            ]}),
        ),
        (
            200,
            json!({"Items": [
                {"Id":"s2e1","Type":"Episode","SeriesId":"show3","Name":"Finale","ParentIndexNumber":2,"IndexNumber":1,"UserData":{"Played":true}}
            ]}),
        ),
        (
            200,
            json!({"Items": [
                {"Id":"s1e1","Type":"Episode","SeriesId":"show3","Name":"Pilot","ParentIndexNumber":1,"IndexNumber":1,"UserData":{"Played":true}}
            ]}),
        ),
    ]);
    let loaded = load_initial_series(&server, "show3", None, None).unwrap();
    assert_eq!(loaded.initial_season.as_deref(), Some("s1"));
    let reqs = worker.join().unwrap();
    assert!(reqs[3].contains("SeasonId=s2"));
    assert!(reqs[4].contains("SeasonId=s1"));
}

#[test]
fn auto_advance_season_stops_on_unwatched_or_active_rewatch() {
    let finished = vec![
        make_episode("a", "s", "e1", "One", Some(1), Some(1), 2400., 0., true, ""),
        make_episode("a", "s", "e2", "Two", Some(1), Some(2), 2400., 0., true, ""),
    ];
    assert!(model::should_auto_advance_season(&finished));

    let rewatch = vec![
        make_episode(
            "a",
            "s",
            "e1",
            "One",
            Some(1),
            Some(1),
            2400.,
            300.,
            true,
            "",
        ),
        make_episode("a", "s", "e2", "Two", Some(1), Some(2), 2400., 0., true, ""),
    ];
    assert!(!model::should_auto_advance_season(&rewatch));

    let partial = vec![
        make_episode("a", "s", "e1", "One", Some(1), Some(1), 2400., 0., true, ""),
        make_episode(
            "a",
            "s",
            "e2",
            "Two",
            Some(1),
            Some(2),
            2400.,
            0.,
            false,
            "",
        ),
    ];
    assert!(!model::should_auto_advance_season(&partial));
    assert!(!model::should_auto_advance_season(&[]));
}

#[test]
fn formatting_helpers_cover_codes_specials_and_air_dates() {
    let s1 = SeasonEntry {
        id: "s1".into(),
        name: "Season 1".into(),
        number: 1,
    };
    let sp = SeasonEntry {
        id: "s0".into(),
        name: "Specials".into(),
        number: 0,
    };
    let ep = make_episode(
        "a",
        "s",
        "e4",
        "The Vault",
        Some(1),
        Some(4),
        2400.,
        0.,
        false,
        "",
    );
    let spec = make_episode(
        "a",
        "s",
        "sp2",
        "Making Of",
        Some(0),
        Some(2),
        900.,
        0.,
        false,
        "",
    );
    let ep_big = make_episode(
        "a",
        "s",
        "e105",
        "Century",
        Some(4),
        Some(105),
        1400.,
        0.,
        false,
        "",
    );

    assert_eq!(model::short_episode_badge(Some(&s1), &ep), "E04");
    assert_eq!(model::episode_code(Some(&s1), &ep), "S1 · E4");
    assert_eq!(model::short_episode_badge(Some(&sp), &spec), "SP02");
    assert_eq!(model::episode_code(Some(&sp), &spec), "Special 2");
    assert_eq!(model::short_episode_badge(None, &ep_big), "E105");
    assert_eq!(model::episode_code(None, &ep_big), "S4 · E105");

    assert_eq!(model::format_air_date("2026-12-09"), "9 Dec 2026");
    assert_eq!(model::format_air_date("2024"), "2024");
    assert_eq!(model::format_air_date(""), "");

    // Episode grid caps card width and keeps adding columns as canvas widens.
    let (c_narrow, w_narrow, _) = ui::episode_grid_layout(500., false);
    let (c_med, w_med, _) = ui::episode_grid_layout(1280., false);
    let (c_wide, w_wide, _) = ui::episode_grid_layout(1920., false);
    let (c_ultra, w_ultra, _) = ui::episode_grid_layout(2560., false);
    assert!(c_narrow < c_med && c_med < c_wide && c_wide < c_ultra);
    for w in [w_narrow, w_med, w_wide, w_ultra] {
        assert!(w <= 310.);
        assert!(w >= 180.);
    }
}

#[gpui::test]
fn long_season_picker_and_featured_resume_keep_original_episode_indices(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Series, cx);
            let mut scene = SeriesScene::new(
                "srv:me".into(),
                "Home".into(),
                "show-1".into(),
                make_series("srv:me", "show-1", "Signal"),
                PageId::Library,
                None,
                960.,
            );
            scene.loading_series = false;
            scene.seasons = (1..=42)
                .map(|n| SeasonEntry {
                    id: format!("s{n}"),
                    number: n,
                    name: format!("Season {n}"),
                })
                .collect();
            scene.selected_season = Some("s40".into());
            scene.episodes.insert(
                "s40".into(),
                (1..=4)
                    .map(|n| {
                        make_episode(
                            "srv:me",
                            "show-1",
                            &format!("e{n}"),
                            "Episode",
                            Some(40),
                            Some(n),
                            2400.,
                            if n == 3 { 20. } else { 0. },
                            false,
                            "",
                        )
                    })
                    .collect(),
            );
            v.tv.active = Some(scene);
            v.ensure_season_select(w, cx);
            v.sync_season_select(w, cx);
            cx.notify();
        })
    });
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    draw(cx);
    assert!(view.read_with(cx, |v, app| {
        v.tv.season_select
            .as_ref()
            .unwrap()
            .read(app)
            .selected()
            .unwrap()
            .value
            == "s40"
    }));
    // Cinema episode grid renders cards in chronological order with spoiler-blurred text for unwatched episodes.
    let c0 = cx.debug_bounds("episode-card-0").unwrap();
    let c1 = cx.debug_bounds("episode-card-1").unwrap();
    let c2 = cx.debug_bounds("episode-card-2").unwrap();
    assert!(c0.left() < c1.left() && c1.left() < c2.left());
    assert!(cx.debug_bounds("episode-blurred-text-0").is_some());
    assert!(cx.debug_bounds("episode-blurred-text-1").is_some());
    assert!(cx.debug_bounds("episode-play-hover-0").is_none());

    // Hovering an episode card reveals the centered play icon overlay.
    cx.update(|_, cx| HikUiState::set_reduced_motion(cx, true));
    cx.simulate_mouse_move(c0.center(), None, Default::default());
    draw(cx);
    assert!(cx.debug_bounds("episode-play-hover-0").is_some());

    // Revealing e1 unblurs e1's text while keeping e2 blurred.
    let reveal = cx.debug_bounds("ep-reveal-0-e1").unwrap();
    assert_eq!(reveal.size, gpui::size(px(24.), px(24.)));
    cx.simulate_click(reveal.center(), Default::default());
    draw(cx);
    assert!(view.read_with(cx, |v, _| v.page == PageId::Series));
    assert!(cx.debug_bounds("episode-blurred-text-0").is_none());
    assert!(cx.debug_bounds("episode-blurred-text-1").is_some());

    // Opening the episode synopsis dialog renders the modal cleanly and can be dismissed.
    let info = cx.debug_bounds("ep-info-0-e3").unwrap();
    cx.simulate_click(info.center(), Default::default());
    draw(cx);
    assert!(cx.debug_bounds("episode-synopsis-dialog").is_some());
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.shell.overlays().dismiss(w, cx);
            cx.notify();
        });
    });
    draw(cx);
    assert!(cx.debug_bounds("episode-synopsis-dialog").is_none());

    // Reveal-all toggles all unwatched episodes in the selected season together.
    cx.update(|_, app| view.update(app, |v, cx| v.toggle_reveal_all(cx)));
    draw(cx);
    assert!(cx.debug_bounds("episode-blurred-text-1").is_none());
    assert!(cx.debug_bounds("episode-blurred-text-2").is_none());
    cx.update(|_, app| view.update(app, |v, cx| v.toggle_reveal_all(cx)));
    draw(cx);
    assert!(cx.debug_bounds("episode-blurred-text-0").is_some());
    assert!(cx.debug_bounds("episode-blurred-text-1").is_some());
}

#[test]
fn blur_width_bucket_and_label_cache_handle_resize_surface_flip_and_lru_eviction() {
    use viewport::{BlurLabelSignature, BlurredLabelCache, blur_width_bucket};

    // Adjacent resize pixels within a 32px band map to the exact same width bucket.
    assert_eq!(blur_width_bucket(176.0), 192);
    assert_eq!(blur_width_bucket(190.0), 192);
    assert_eq!(blur_width_bucket(207.0), 192);
    assert_eq!(blur_width_bucket(208.0), 224);
    assert_eq!(blur_width_bucket(120.0), 128);
    assert_eq!(blur_width_bucket(310.0), 320);

    let mut cache: BlurredLabelCache<u32> = BlurredLabelCache::new(3);
    let mut next_id = 0u32;
    let mut build = || {
        next_id += 1;
        next_id
    };

    // Initial insert for ep-1 at avail_w=185 (bucket 192), dark_surface=false.
    let sig_a = BlurLabelSignature::new(185.0, false, "Pilot", "42m · ★ 8.4", 5);
    let (v1, evicted) = cache.get_or_insert_with("ep-1", sig_a, 0, &mut build);
    assert_eq!(v1, 1);
    assert!(evicted.is_empty());
    assert_eq!(cache.misses(), 1);
    assert_eq!(cache.hits(), 0);

    // Resizing within the same 32px bucket (185 -> 204) is a 100% cache hit.
    let sig_same_bucket = BlurLabelSignature::new(204.0, false, "Pilot", "42m · ★ 8.4", 5);
    let (v1_hit, evicted) = cache.get_or_insert_with("ep-1", sig_same_bucket, 0, &mut build);
    assert_eq!(v1_hit, 1);
    assert!(evicted.is_empty());
    assert_eq!(cache.hits(), 1);
    assert_eq!(cache.misses(), 1);

    // Flipping dark_surface (e.g. light-theme thumb arrival) replaces and returns old image for drop_image.
    let sig_dark = BlurLabelSignature::new(204.0, true, "Pilot", "42m · ★ 8.4", 5);
    let (v2, evicted) = cache.get_or_insert_with("ep-1", sig_dark, 0, &mut build);
    assert_eq!(v2, 2);
    assert_eq!(evicted, vec![1]);
    assert_eq!(cache.len(), 1);

    // Crossing a width bucket boundary also replaces and returns the superseded image.
    let sig_wider = BlurLabelSignature::new(225.0, true, "Pilot", "42m · ★ 8.4", 5);
    let (v3, evicted) = cache.get_or_insert_with("ep-1", sig_wider, 0, &mut build);
    assert_eq!(v3, 3);
    assert_eq!(evicted, vec![2]);
    assert_eq!(cache.len(), 1);

    // Insert ep-2, ep-3 (reaches capacity=3), touch ep-1, then insert ep-4 -> evicts LRU ep-2.
    let (v4, ev) = cache.get_or_insert_with("ep-2", sig_wider, 0, &mut build);
    assert!(ev.is_empty() && v4 == 4);
    let (v5, ev) = cache.get_or_insert_with("ep-3", sig_wider, 0, &mut build);
    assert!(ev.is_empty() && v5 == 5);
    let _ = cache.get_or_insert_with("ep-1", sig_wider, 0, &mut build); // touch ep-1
    let (v6, evicted) = cache.get_or_insert_with("ep-4", sig_wider, 0, &mut build);
    assert_eq!(v6, 6);
    assert_eq!(evicted, vec![4]);
    assert_eq!(cache.len(), 3);

    // Clear returns every remaining handle for cleanup.
    let drained = cache.clear();
    assert_eq!(drained.len(), 3);
    assert_eq!(cache.len(), 0);
}

#[test]
fn episode_viewport_window_preserves_exact_height_and_reanchors_on_resize() {
    use viewport::{
        EPISODE_GAP, EpisodeGridMetrics, compute_episode_window, reanchor_episode_metrics_on_resize,
    };

    for (width, compact, total_items) in [
        (360.0, true, 45),
        (600.0, false, 73),
        (960.0, false, 121),
        (1600.0, false, 250),
    ] {
        let initial = EpisodeGridMetrics::initial(width, 720.0);
        let top_win = compute_episode_window(total_items, compact, initial);
        let layout = top_win.layout;
        let expected_rows = total_items.div_ceil(layout.cols);
        let expected_height =
            expected_rows as f32 * layout.card_h + (expected_rows - 1) as f32 * EPISODE_GAP;
        assert_eq!(top_win.total_rows, expected_rows);
        assert!((top_win.total_height() - expected_height).abs() < 0.01);

        // Check top, middle, and bottom scroll positions: top_spacer + mounted + bottom_spacer == total_height.
        for vis_top in [
            0.0,
            expected_height * 0.45,
            (expected_height - 720.0).max(0.0),
        ] {
            let m = EpisodeGridMetrics {
                grid_width: width,
                viewport_height: 720.0,
                vis_top,
                vis_bottom: vis_top + 720.0,
                scroll_y: vis_top + 300.0,
                max_scroll_y: (expected_height + 300.0 - 720.0).max(0.0),
            };
            let win = compute_episode_window(total_items, compact, m);
            let mat_rows = win.materialized.len();
            let mounted_h = if win.materialized.end < win.total_rows {
                mat_rows as f32 * layout.row_stride
            } else {
                mat_rows as f32 * layout.card_h + mat_rows.saturating_sub(1) as f32 * EPISODE_GAP
            };
            let sum = win.top_spacer() + mounted_h + win.bottom_spacer();
            assert!(
                (sum - expected_height).abs() < 0.01,
                "spacer invariant failed at width={width}, vis_top={vis_top}: {sum} != {expected_height}"
            );
            assert!(win.materialized.start <= win.visible.start);
            assert!(win.materialized.end >= win.visible.end);
            assert!(win.art_keep.start <= win.materialized.start);
            assert!(win.art_keep.end >= win.materialized.end);
        }
    }

    // Resize re-anchoring preserves the top visible episode across column count changes.
    let wide_metrics = EpisodeGridMetrics {
        grid_width: 1280.0,
        viewport_height: 720.0,
        vis_top: 1500.0,
        vis_bottom: 2220.0,
        scroll_y: 1850.0,
        max_scroll_y: 5000.0,
    };
    let prev = compute_episode_window(120, false, wide_metrics);
    let anchor_ep = prev.visible.start * prev.layout.cols;
    let narrower = EpisodeGridMetrics {
        grid_width: 680.0,
        ..wide_metrics
    };
    let (adjusted, scroll_update) = reanchor_episode_metrics_on_resize(120, false, &prev, narrower);
    assert!(scroll_update.is_some());
    let next = compute_episode_window(120, false, adjusted);
    assert_eq!(next.visible.start, anchor_ep / next.layout.cols);
}

#[test]
fn episode_art_plan_prioritizes_visible_and_skips_unnecessary_blurs() {
    use viewport::{EpisodeGridMetrics, compute_episode_window, plan_episode_art};

    let episodes: Vec<Movie> = (1..=100)
        .map(|n| {
            let mut ep = make_episode(
                "srv:me",
                "show-1",
                &format!("e{n}"),
                &format!("Episode {n}"),
                Some(1),
                Some(n),
                2400.,
                0.,
                n % 2 == 0, // even episodes watched, odd episodes unwatched
                "",
            );
            ep.has_poster = true;
            ep
        })
        .collect();

    // Scrolled midway down the 100-episode season.
    let metrics = EpisodeGridMetrics {
        grid_width: 960.0,
        viewport_height: 600.0,
        vis_top: 1200.0,
        vis_bottom: 1800.0,
        scroll_y: 1500.0,
        max_scroll_y: 3500.0,
    };
    let window = compute_episode_window(episodes.len(), false, metrics);
    let vis_range = window.item_range(window.visible.clone(), episodes.len());
    let mat_range = window.item_range(window.materialized.clone(), episodes.len());
    let mut revealed = HashSet::new();
    revealed.insert(episodes[vis_range.start].id.clone());

    let plan = plan_episode_art(&episodes, &window, true, &revealed, None);
    // Only materialized (visible + overscan) episodes are queued, never all 100.
    assert_eq!(plan.priority_fetch.len(), mat_range.len());
    assert!(plan.priority_fetch.len() < 45);
    assert!(!plan.retain.contains("e1"));
    assert!(!plan.retain.contains("e100"));

    // Visible episodes strictly precede overscan episodes.
    for target in &plan.priority_fetch[..vis_range.len()] {
        assert!(target.pinned);
    }
    for target in &plan.priority_fetch[vis_range.len()..] {
        assert!(!target.pinned);
    }

    // Watched and revealed episodes never request blur; unwatched unrevealed do.
    for target in &plan.priority_fetch {
        let ep = episodes.iter().find(|e| e.id == target.ep_id).unwrap();
        let expected_blur = !ep.played && !revealed.contains(&ep.id);
        assert_eq!(target.make_blur, expected_blur);
    }

    // With spoilers disabled (`hide_spoilers = false`), zero episodes request blur.
    let no_spoiler_plan = plan_episode_art(&episodes, &window, false, &revealed, None);
    assert!(no_spoiler_plan.priority_fetch.iter().all(|t| !t.make_blur));
}

#[gpui::test]
fn large_viewport_keeps_visible_thumbnails_and_releases_them_after_resize(
    cx: &mut gpui::TestAppContext,
) {
    let mut scene = SeriesScene::new(
        "srv:me".into(),
        "Home".into(),
        "s".into(),
        make_series("srv:me", "s", "Show"),
        PageId::Library,
        None,
        3200.,
    );
    let episodes: Vec<_> = (1..=240)
        .map(|n| {
            let mut ep = make_episode(
                "srv:me",
                "s",
                &format!("e{n}"),
                "Episode",
                Some(1),
                Some(n),
                60.,
                0.,
                n != 2,
                "",
            );
            ep.has_poster = n != 1;
            ep
        })
        .collect();
    scene.selected_season = Some("season".to_owned());
    scene.episodes.insert("season".into(), episodes);
    // The first watched episode has no image and the second is hidden.
    assert_eq!(scene.fallback_backdrop_episode(true), Some("e3"));
    assert_eq!(scene.fallback_backdrop_episode(false), Some("e2"));
    let episodes = scene.selected_episodes().unwrap();
    let metrics = viewport::EpisodeGridMetrics::initial(3200., 1600.);
    let window = viewport::compute_episode_window(episodes.len(), false, metrics);
    let plan = viewport::plan_episode_art(episodes, &window, true, &scene.revealed, None);
    assert!(plan.pinned.len() > viewport::MAX_CACHED_EPISODE_THUMBS);
    assert_eq!(plan.priority_fetch.len(), plan.pinned.len());
    scene.art_pinned = plan.pinned;
    cx.update(|app| {
        for target in plan.priority_fetch {
            let art = artwork::Artwork {
                image: Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                    image::Frame::new(image::RgbaImage::new(1, 1))
                ])),
                accent: None,
            };
            scene.images.insert(ArtKey::EpisodeThumb(target.ep_id), art);
        }
        scene.prune_episode_thumb_cap(app);
        assert_eq!(scene.images.len(), scene.art_pinned.len());
        scene.art_pinned.retain(|id| id == "e3");
        scene.prune_episode_thumb_cap(app);
        assert_eq!(scene.images.len(), viewport::MAX_CACHED_EPISODE_THUMBS);
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("e3".into()))
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn large_season_virtualizes_rows_caches_downscaled_blurs_and_preserves_scroll(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(760.)));
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));

    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Series, cx);
            let mut scene = SeriesScene::new(
                "srv:me".into(),
                "Home".into(),
                "show-big".into(),
                make_series("srv:me", "show-big", "Long Runner"),
                PageId::Library,
                None,
                960.,
            );
            scene.loading_series = false;
            scene.seasons = vec![
                SeasonEntry {
                    id: "s1".into(),
                    number: 1,
                    name: "Season 1".into(),
                },
                SeasonEntry {
                    id: "s2".into(),
                    number: 2,
                    name: "Season 2".into(),
                },
            ];
            scene.selected_season = Some("s1".into());
            scene.episodes.insert(
                "s1".into(),
                (1..=120)
                    .map(|n| {
                        make_episode(
                            "srv:me",
                            "show-big",
                            &format!("ep-{n}"),
                            &format!("Chapter {n}: The Mystery Continues"),
                            Some(1),
                            Some(n),
                            2400.,
                            0.,
                            false,
                            "",
                        )
                    })
                    .collect(),
            );
            scene.episodes.insert(
                "s2".into(),
                (1..=4)
                    .map(|n| {
                        make_episode(
                            "srv:me",
                            "show-big",
                            &format!("s2-ep-{n}"),
                            &format!("Short {n}"),
                            Some(2),
                            Some(n),
                            2400.,
                            0.,
                            false,
                            "",
                        )
                    })
                    .collect(),
            );
            v.tv.active = Some(scene);
            v.ensure_season_select(w, cx);
            v.sync_season_select(w, cx);
            v.ensure_episode_focus(w, cx);
            cx.notify();
        });
    });

    draw(cx);
    draw(cx);

    // Only visible + overscan episodes are mounted at the top (never all 120).
    assert!(cx.debug_bounds("episode-card-0").is_some());
    assert!(cx.debug_bounds("episode-blurred-text-0").is_some());
    assert!(cx.debug_bounds("episode-card-119").is_none());
    assert!(cx.debug_bounds("series-episodes-bottom-spacer").is_some());
    assert!(cx.debug_bounds("series-episodes-top-spacer").is_none());

    let (mounted_initial, misses_initial, expected_grid_h) = view.read_with(cx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        let cache = scene.blurred_labels.borrow();
        let mounted = scene.episode_window.item_range(
            scene.episode_window.materialized.clone(),
            scene.episodes["s1"].len(),
        );
        (
            mounted.len(),
            cache.misses(),
            scene.episode_window.total_height(),
        )
    });
    assert!(
        mounted_initial < 45,
        "expected virtualized mount, got {mounted_initial}"
    );
    let grid_bounds = cx.debug_bounds("series-episode-grid").unwrap();
    assert!(
        (f32::from(grid_bounds.size.height) - expected_grid_h).abs() <= 2.0,
        "virtualized grid height {} should match exact total height {expected_grid_h}",
        f32::from(grid_bounds.size.height)
    );

    // Resizing horizontally by a few pixels inside the same 32px blur bucket produces 0 new blur rebuilds.
    cx.simulate_resize(gpui::size(px(1208.), px(760.)));
    draw(cx);
    draw(cx);
    let (misses_after_small_resize, hits_after_small_resize) = view.read_with(cx, |v, _| {
        let cache = v.tv.active.as_ref().unwrap().blurred_labels.borrow();
        (cache.misses(), cache.hits())
    });
    assert_eq!(misses_after_small_resize, misses_initial);
    assert!(hits_after_small_resize > 0);

    // Scroll midway down and perform a column-changing horizontal resize: episode_grid_probe must
    // sync scene.episode_window (not bypass via temporary fallback) and re-anchor scroll near the
    // top visible episode.
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let mid_y = v.shell.canvas_scroll().max_offset().y * 0.45;
            v.shell
                .canvas_scroll()
                .set_offset(gpui::point(px(0.), -mid_y));
            cx.notify();
        });
    });
    draw(cx);
    draw(cx);
    let (wide_cols, anchor_ep) = view.read_with(cx, |v, _| {
        let win = &v.tv.active.as_ref().unwrap().episode_window;
        (win.layout.cols, win.visible.start * win.layout.cols)
    });
    assert!(wide_cols >= 3 && anchor_ep > 0);
    cx.simulate_resize(gpui::size(px(740.), px(760.)));
    draw(cx);
    draw(cx);
    let (narrow_cols, narrow_first_vis_ep, narrow_grid_w, scene_w) = view.read_with(cx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        let win = &scene.episode_window;
        (
            win.layout.cols,
            win.visible.start * win.layout.cols,
            scene.latest_metrics.grid_width,
            scene.width,
        )
    });
    assert!(
        narrow_cols < wide_cols,
        "expected column-changing resize to update stored episode_window.layout.cols ({narrow_cols} < {wide_cols})"
    );
    assert!((narrow_grid_w - scene_w).abs() < 1.0);
    assert!(
        anchor_ep.abs_diff(narrow_first_vis_ep) <= wide_cols * 2,
        "expected scroll re-anchoring near episode {anchor_ep}, landed on {narrow_first_vis_ep}"
    );
    cx.simulate_resize(gpui::size(px(1200.), px(760.)));
    draw(cx);
    draw(cx);

    // Scroll all the way to the bottom: ep-119 mounts, ep-0 unmounts, and cache stays bounded.
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let max_y = v.shell.canvas_scroll().max_offset().y;
            assert!(max_y > px(1500.));
            v.shell
                .canvas_scroll()
                .set_offset(gpui::point(px(0.), -max_y));
            cx.notify();
        });
    });
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("episode-card-119").is_some());
    assert!(cx.debug_bounds("episode-blurred-text-119").is_some());
    assert!(cx.debug_bounds("episode-card-0").is_none());
    assert!(cx.debug_bounds("series-episodes-top-spacer").is_some());
    assert!(cx.debug_bounds("series-episodes-bottom-spacer").is_none());

    view.read_with(cx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        assert!(scene.blurred_labels.borrow().len() <= viewport::MAX_BLURRED_LABELS);
    });

    // Verify 0.5x downscaled blurred label dimensions stay well below 512px dedicated-texture threshold.
    cx.update(|w, _| {
        let img = ui::blurred_footer_image(
            w,
            "A Long Spoiler Episode Title",
            "45m · ★ 8.9",
            5,
            224.0,
            true,
        );
        let sz = img.size(0);
        assert!(
            sz.width.0 <= 160 && sz.height.0 <= 32,
            "unexpected 0.5x blur size: {sz:?}"
        );
    });

    // Light-theme thumbnail arrival flips dark_surface false -> true and replaces the cached label
    // in place without leaking stale variants.
    cx.update(|_, app| {
        HikUiState::set_theme(app, hik_gpui::tokens::ThemeId::Daylight);
    });
    draw(cx);
    let (count_light_no_thumb, misses_light_no_thumb) = view.read_with(cx, |v, _| {
        let cache = v.tv.active.as_ref().unwrap().blurred_labels.borrow();
        (cache.len(), cache.misses())
    });
    assert!(count_light_no_thumb <= viewport::MAX_BLURRED_LABELS);
    // Attach a sharp/blurred thumb for ep-120 so dark_surface flips false -> true on Daylight.
    cx.update(|_, app| {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(32, 20, image::Rgba([20, 40, 60, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let art = artwork::Artwork::decode(png, app.svg_renderer()).unwrap();
        let blurred = art.blurred().unwrap();
        view.update(app, |v, cx| {
            let scene = v.tv.active.as_mut().unwrap();
            scene
                .images
                .insert(ArtKey::EpisodeThumb("ep-120".into()), art);
            scene.blurred_thumbs.insert("ep-120".into(), blurred);
            cx.notify();
        });
    });
    draw(cx);
    let (count_light_with_thumb, misses_light_with_thumb) = view.read_with(cx, |v, _| {
        let cache = v.tv.active.as_ref().unwrap().blurred_labels.borrow();
        (cache.len(), cache.misses())
    });
    assert_eq!(count_light_with_thumb, count_light_no_thumb);
    assert_eq!(misses_light_with_thumb, misses_light_no_thumb + 1);

    // Mounted episode cards own stable focus handles preserved across return from Player.
    let ep120_focus = view.read_with(cx, |v, _| {
        v.tv.active
            .as_ref()
            .unwrap()
            .episode_focus
            .get("ep-120")
            .cloned()
            .expect("mounted ep-120 should have a focus handle")
    });
    cx.update(|w, app| {
        w.focus(&ep120_focus, app);
        view.update(app, |v, cx| {
            v.remember_series_request(w, cx);
            v.on_series_return(false, w, cx);
        });
    });
    draw(cx);
    assert!(cx.update(|w, _| ep120_focus.is_focused(w)));

    // Switching from scrolled 120-episode Season 1 to 4-episode Season 2 resets window & clears stale labels.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.shell
                .canvas_scroll()
                .set_offset(gpui::point(px(0.), px(0.)));
            v.select_season("s2", w, cx);
        });
    });
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("episode-card-0").is_some());
    assert!(cx.debug_bounds("episode-card-3").is_some());
    assert!(cx.debug_bounds("episode-card-4").is_none());
    assert!(cx.debug_bounds("series-episodes-top-spacer").is_none());
    assert!(cx.debug_bounds("series-episodes-bottom-spacer").is_none());
    view.read_with(cx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        assert_eq!(scene.blurred_labels.borrow().len(), 4);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn lazy_episode_art_fetches_only_viewport_skips_watched_blur_and_coalesces_notifies(
    cx: &mut gpui::TestAppContext,
) {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};

    let mut jpg_bytes = Vec::new();
    image::RgbImage::from_pixel(64, 40, image::Rgb([48, 92, 136]))
        .write_to(
            &mut std::io::Cursor::new(&mut jpg_bytes),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let jpg_bytes = Arc::new(jpg_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let image_hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));

    let stop_bg = stop.clone();
    let hits_bg = image_hits.clone();
    let jpg_bg = jpg_bytes.clone();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let Ok(mut stream) = incoming else { continue };
            let mut req = [0u8; 2048];
            let Ok(n) = stream.read(&mut req) else {
                continue;
            };
            let head = String::from_utf8_lossy(&req[..n]);
            let path = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            if path.contains("/Images/") {
                let clean = path.split('?').next().unwrap_or(path).to_owned();
                *hits_bg.lock().unwrap().entry(clean).or_default() += 1;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    jpg_bg.len()
                );
                let _ = stream.write_all(&jpg_bg);
                continue;
            }
            let payload = if path.contains("AuthenticateByName") {
                json!({
                    "User": { "Id": "u1" },
                    "ServerId": "srv-tv-lazy",
                    "AccessToken": "tok-tv"
                })
            } else if path.contains("System/Info/Public") {
                json!({ "ServerName": "Home" })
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
    let account_id = server.id.clone();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1200.), px(760.)));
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
                    "timed out waiting for lazy tv art"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.library.push_account_for_test(server);
            v.go(PageId::Series, cx);
            let mut series = make_series(&account_id, "show-lazy", "Lazy Show");
            series.has_poster = true;
            let mut scene = SeriesScene::new(
                account_id.clone(),
                "Home".into(),
                "show-lazy".into(),
                series,
                PageId::Library,
                None,
                960.,
            );
            scene.loading_series = false;
            scene.seasons = vec![SeasonEntry {
                id: "s1".into(),
                number: 1,
                name: "Season 1".into(),
            }];
            scene.selected_season = Some("s1".into());
            scene.episodes.insert(
                "s1".into(),
                (1..=80)
                    .map(|n| {
                        let mut ep = make_episode(
                            &account_id,
                            "show-lazy",
                            &format!("ep-{n}"),
                            &format!("Episode {n}"),
                            Some(1),
                            Some(n),
                            2400.,
                            0.,
                            n % 2 == 1, // odd watched, even unwatched
                            "",
                        );
                        ep.has_poster = true;
                        ep
                    })
                    .collect(),
            );
            v.tv.active = Some(scene);
            v.ensure_episode_focus(w, cx);
            v.load_series_art(cx);
            cx.notify();
        });
    });

    draw(vcx);
    draw(vcx);
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            let scene = v.tv.active.as_ref().unwrap();
            scene.art_queue.is_empty()
                && scene.art_in_flight.is_empty()
                && scene.art_workers == 0
                && scene
                    .images
                    .contains_key(&ArtKey::EpisodeThumb("ep-1".into()))
        })
    });

    let hits_top = image_hits.lock().unwrap().clone();
    let thumb_hits_top: usize = hits_top
        .iter()
        .filter(|(k, _)| k.starts_with("/Items/ep-"))
        .map(|(_, &v)| v)
        .sum();
    assert!(
        thumb_hits_top > 0 && thumb_hits_top < 45,
        "expected viewport-only lazy fetch (<< 80), got {thumb_hits_top}"
    );
    assert!(
        !hits_top.contains_key("/Items/ep-80/Images/Primary"),
        "offscreen ep-80 must not be fetched eagerly"
    );

    view.read_with(vcx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        // Watched ep-1 has sharp art, zero blurred thumb; unwatched ep-2 has both.
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-1".into()))
        );
        assert!(!scene.blurred_thumbs.contains_key("ep-1"));
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-2".into()))
        );
        assert!(scene.blurred_thumbs.contains_key("ep-2"));
        // Batched notifies must be strictly fewer than the number of fetched images.
        assert!(
            scene.art_notify_count > 0 && scene.art_notify_count < scene.images.len(),
            "expected coalesced notifies (< {}), got {}",
            scene.images.len(),
            scene.art_notify_count
        );
    });

    // Disabling spoilers clears blurred thumbs/labels; re-enabling regenerates blur from cached sharp art with 0 HTTP fetches.
    let hits_before_toggle = image_hits.lock().unwrap().values().sum::<usize>();
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            v.edit_preferences(|p| p.disable_episode_spoilers = true, cx);
            v.refresh_series_art(cx);
        });
    });
    view.read_with(vcx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        assert!(scene.blurred_thumbs.is_empty());
        assert_eq!(scene.blurred_labels.borrow().len(), 0);
    });

    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            v.edit_preferences(|p| p.disable_episode_spoilers = false, cx);
            v.refresh_series_art(cx);
        });
    });
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            let scene = v.tv.active.as_ref().unwrap();
            scene.art_queue.is_empty()
                && scene.art_in_flight.is_empty()
                && scene.blurred_thumbs.contains_key("ep-2")
        })
    });
    let hits_after_toggle = image_hits.lock().unwrap().values().sum::<usize>();
    assert_eq!(
        hits_after_toggle, hits_before_toggle,
        "re-enabling spoilers should blur cached sharp art without re-fetching HTTP"
    );

    // Scrolling to the bottom lazily fetches ep-80 and prunes far-offscreen ep-1.
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            let max_y = v.shell.canvas_scroll().max_offset().y;
            v.shell
                .canvas_scroll()
                .set_offset(gpui::point(px(0.), -max_y));
            cx.notify();
        });
    });
    draw(vcx);
    draw(vcx);
    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            let scene = v.tv.active.as_ref().unwrap();
            scene.art_queue.is_empty()
                && scene.art_in_flight.is_empty()
                && scene
                    .images
                    .contains_key(&ArtKey::EpisodeThumb("ep-80".into()))
        })
    });
    view.read_with(vcx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-80".into()))
        );
        assert!(scene.blurred_thumbs.contains_key("ep-80"));
        // ep-1 remains pinned as the hero backdrop fallback because the series has no backdrop,
        // while other far-offscreen top episodes (ep-2, ep-3) are pruned from GPU caches.
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-1".into()))
        );
        assert!(
            !scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-2".into()))
        );
        assert!(!scene.blurred_thumbs.contains_key("ep-2"));
        assert!(
            !scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-3".into()))
        );
        assert!(!scene.blurred_thumbs.contains_key("ep-1"));
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn series_backdrop_http_failure_triggers_offscreen_fallback_episode_fetch(
    cx: &mut gpui::TestAppContext,
) {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};

    let mut jpg_bytes = Vec::new();
    image::RgbImage::from_pixel(64, 40, image::Rgb([32, 64, 96]))
        .write_to(
            &mut std::io::Cursor::new(&mut jpg_bytes),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let jpg_bytes = Arc::new(jpg_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let jpg_bg = jpg_bytes.clone();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let Ok(mut stream) = incoming else { continue };
            let mut req = [0u8; 2048];
            let Ok(n) = stream.read(&mut req) else {
                continue;
            };
            let head = String::from_utf8_lossy(&req[..n]);
            let path = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            if path.contains("/Images/Backdrop") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            if path.contains("/Images/") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    jpg_bg.len()
                );
                let _ = stream.write_all(&jpg_bg);
                continue;
            }
            let payload = if path.contains("AuthenticateByName") {
                json!({
                    "User": { "Id": "u1" },
                    "ServerId": "srv-tv-fallback",
                    "AccessToken": "tok-tv"
                })
            } else if path.contains("System/Info/Public") {
                json!({ "ServerName": "Home" })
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
    let account_id = server.id.clone();

    let (view, vcx) = crate::tests::setup(cx);
    vcx.background_executor.allow_blocking_threads();
    vcx.simulate_resize(gpui::size(px(1200.), px(760.)));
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
                    "timed out waiting for backdrop fallback fetch"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    vcx.update(|w, app| {
        view.update(app, |v, cx| {
            v.library.push_account_for_test(server);
            v.go(PageId::Series, cx);
            let series = make_series(&account_id, "show-fb", "Fallback Show");
            let mut scene = SeriesScene::new(
                account_id.clone(),
                "Home".into(),
                "show-fb".into(),
                series,
                PageId::Library,
                None,
                960.,
            );
            scene.loading_series = false;
            scene.has_backdrop = true;
            scene.seasons = vec![SeasonEntry {
                id: "s1".into(),
                number: 1,
                name: "Season 1".into(),
            }];
            scene.selected_season = Some("s1".into());
            scene.episodes.insert(
                "s1".into(),
                (1..=80)
                    .map(|n| {
                        let mut ep = make_episode(
                            &account_id,
                            "show-fb",
                            &format!("ep-{n}"),
                            &format!("Episode {n}"),
                            Some(1),
                            Some(n),
                            2400.,
                            0.,
                            n == 1, // ep-1 is watched (spoiler-safe fallback), rest unwatched
                            "",
                        );
                        ep.has_poster = true;
                        ep
                    })
                    .collect(),
            );
            v.tv.active = Some(scene);
            v.ensure_episode_focus(w, cx);
            cx.notify();
        });
    });

    // Scroll to the bottom BEFORE loading series art so ep-1 is far offscreen when Backdrop 404s.
    draw(vcx);
    vcx.update(|_, app| {
        view.update(app, |v, cx| {
            let max_y = v.shell.canvas_scroll().max_offset().y;
            v.shell
                .canvas_scroll()
                .set_offset(gpui::point(px(0.), -max_y));
            cx.notify();
        });
    });
    draw(vcx);
    draw(vcx);
    vcx.update(|_, app| {
        view.update(app, |v, cx| v.load_series_art(cx));
    });

    pump_until(vcx, &mut |vcx| {
        view.read_with(vcx, |v, _| {
            let scene = v.tv.active.as_ref().unwrap();
            scene.art_queue.is_empty()
                && scene.art_in_flight.is_empty()
                && scene.art_workers == 0
                && scene
                    .failed_art
                    .contains(&ArtKey::SeriesBackdrop("show-fb".into(), "Backdrop"))
                && scene
                    .images
                    .contains_key(&ArtKey::EpisodeThumb("ep-1".into()))
        })
    });
    view.read_with(vcx, |v, _| {
        let scene = v.tv.active.as_ref().unwrap();
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-1".into()))
        );
        assert!(
            scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-80".into()))
        );
        assert!(
            !scene
                .images
                .contains_key(&ArtKey::EpisodeThumb("ep-2".into()))
        );
    });
}
