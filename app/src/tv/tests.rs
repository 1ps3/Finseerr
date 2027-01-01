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
    assert_eq!(model::season_label(&sorted[0]), "Season 1");
    assert_eq!(model::season_label(&sorted[3]), "Specials");
    assert!(sorted[0].played);
    assert_eq!(sorted[0].unplayed_count, Some(0));
    assert_eq!(sorted[1].unplayed_count, Some(4));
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
            played: true,
            unplayed_count: Some(0),
        },
        SeasonEntry {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
            played: false,
            unplayed_count: Some(1),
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
            played: false,
            unplayed_count: Some(1),
        },
        SeasonEntry {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
            played: false,
            unplayed_count: Some(1),
        },
        SeasonEntry {
            id: "s0".into(),
            name: "Specials".into(),
            number: 0,
            played: false,
            unplayed_count: None,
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
            played: false,
            unplayed_count: None,
        },
        SeasonEntry {
            id: "s2".into(),
            name: "Season 2".into(),
            number: 2,
            played: false,
            unplayed_count: None,
        },
        SeasonEntry {
            id: "s3".into(),
            name: "Season 3".into(),
            number: 3,
            played: false,
            unplayed_count: None,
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
        played: false,
        unplayed_count: Some(2),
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
    let season = |number, played, unplayed_count| SeasonEntry {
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
        played: false,
        unplayed_count: None,
    };
    let sp = SeasonEntry {
        id: "s0".into(),
        name: "Specials".into(),
        number: 0,
        played: false,
        unplayed_count: None,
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
                    played: false,
                    unplayed_count: None,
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
    cx.update(|_, app| view.update(app, |v, cx| v.toggle_reveal("e1", cx)));
    draw(cx);
    assert!(cx.debug_bounds("episode-blurred-text-0").is_none());
    assert!(cx.debug_bounds("episode-blurred-text-1").is_some());

    // Opening the episode synopsis dialog renders the modal cleanly and can be dismissed.
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.open_episode_synopsis("s40".into(), "e3".into(), 2, w, cx);
        });
    });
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
