use super::*;
use crate::seerr::Seerr;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
#[cfg(debug_assertions)]
use std::{
    net::{SocketAddr, TcpStream},
    sync::{
        Arc as StdArc, Mutex,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
};

fn seed(id: u64, year: u64, rating: f64) -> Movie {
    Movie::parse(&json!({"Id":id.to_string(),"Name":format!("Film {id}"),"ProductionYear":year,"CommunityRating":rating,"ProviderIds":{"Tmdb":id.to_string()} }),"a").unwrap()
}

fn mock_jellyfin(replies: Vec<(u16, Value)>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/base", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for (code, reply) in replies {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut connection);
            let mut length = 0usize;
            let mut head = String::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            requests.push((head, serde_json::from_slice(&body).unwrap_or_default()));
            let text = reply.to_string();
            write!(
                connection,
                "HTTP/1.1 {code} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
        requests
    });
    (address, worker)
}

fn connect_jellyfin(
    server_id: &str,
    server_name: &str,
    extra_replies: Vec<(u16, Value)>,
) -> (Server, thread::JoinHandle<Vec<(String, Value)>>) {
    let mut replies = vec![
        (
            200,
            json!({
                "User": {"Id": format!("u-{server_id}"), "Name": "Alex"},
                "ServerId": server_id,
                "AccessToken": format!("tok-{server_id}"),
            }),
        ),
        (200, json!({"Id": server_id, "ServerName": server_name})),
    ];
    replies.extend(extra_replies);
    let (address, worker) = mock_jellyfin(replies);
    let server = Server::login(&address, "Alex", "pw").unwrap();
    (server, worker)
}

fn connect_offline_jellyfin(server_id: &str, server_name: &str) -> Server {
    let (server, worker) = connect_jellyfin(server_id, server_name, vec![]);
    // Join the worker so its listener closes and subsequent checks fail with connection refused.
    worker.join().unwrap();
    server
}

fn connect_seerr(
    title: &str,
    extra_replies: Vec<(u16, &'static str, Value)>,
) -> (Seerr, thread::JoinHandle<Vec<(String, Value)>>) {
    let mut replies = vec![
        (
            200,
            "",
            json!({"initialized": true, "applicationTitle": title}),
        ),
        (
            200,
            "Set-Cookie: connect.sid=test; HttpOnly\r\n",
            json!({"id": 5}),
        ),
        (200, "", json!({"id": 5})),
    ];
    replies.extend(extra_replies);
    let (url, worker) = crate::seerr::tests::mock(replies);
    let client = Seerr::login(&url, "tester", "test", false).unwrap();
    (client, worker)
}

#[cfg(debug_assertions)]
struct RoutedSeerr {
    addr: SocketAddr,
    stop: StdArc<AtomicBool>,
    requests: StdArc<Mutex<Vec<(String, Value)>>>,
    worker: Option<thread::JoinHandle<()>>,
}

#[cfg(debug_assertions)]
impl RoutedSeerr {
    fn start(
        title: &'static str,
        movie_reply: Value,
        series_reply: Option<Value>,
    ) -> (Seerr, Self) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/seerr");
        let stop = StdArc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let requests = StdArc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let worker = thread::spawn(move || {
            while let Ok((mut conn, _)) = listener.accept() {
                if stop_worker.load(AtomicOrdering::SeqCst) {
                    break;
                }
                let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
                let mut reader = BufReader::new(&mut conn);
                let mut head = String::new();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    head.push_str(&line);
                }
                if head.is_empty() {
                    continue;
                }
                let mut body = vec![0u8; length];
                if length > 0 && reader.read_exact(&mut body).is_err() {
                    continue;
                }
                let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
                let first_line = head.lines().next().unwrap_or_default().to_owned();
                recorded.lock().unwrap().push((first_line.clone(), parsed));
                let (code, headers, payload) =
                    if first_line.starts_with("GET /seerr/api/v1/settings/public ") {
                        (
                            200,
                            "",
                            json!({"initialized": true, "applicationTitle": title}),
                        )
                    } else if first_line.starts_with("POST /seerr/api/v1/auth/jellyfin ") {
                        (
                            200,
                            "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                            json!({"id": 5}),
                        )
                    } else if first_line.starts_with("GET /seerr/api/v1/auth/me ") {
                        (200, "", json!({"id": 5}))
                    } else if first_line.contains("/ratingscombined ") {
                        (200, "", json!({}))
                    } else if first_line.starts_with("GET /seerr/api/v1/movie/") {
                        (200, "", movie_reply.clone())
                    } else if first_line.starts_with("GET /seerr/api/v1/tv/") {
                        (200, "", series_reply.clone().unwrap_or_else(|| json!({})))
                    } else if first_line.starts_with("POST /seerr/api/v1/request ") {
                        (201, "", json!({"id": 77}))
                    } else {
                        (404, "", json!({"message": "not found"}))
                    };
                let text = payload.to_string();
                let _ = write!(
                    conn,
                    "HTTP/1.1 {code} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        let client = Seerr::login(&url, "tester", "test", false).unwrap();
        (
            client,
            Self {
                addr,
                stop,
                requests,
                worker: Some(worker),
            },
        )
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.requests.lock().unwrap().clone()
    }
}

#[cfg(debug_assertions)]
impl Drop for RoutedSeerr {
    fn drop(&mut self) {
        self.stop.store(true, AtomicOrdering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn unchecked_libraries_note_formats_single_multiple_duplicates_and_blank_names() {
    assert_eq!(data::unchecked_libraries_note(&[]), None);
    assert_eq!(
        data::unchecked_libraries_note(&["Reggie"]).as_deref(),
        Some("Couldn’t check Reggie for this title. Refresh to check again.")
    );
    assert_eq!(
        data::unchecked_libraries_note(&["Home", "Reggie"]).as_deref(),
        Some("Couldn’t check Home and Reggie for this title. Refresh to check again.")
    );
    assert_eq!(
        data::unchecked_libraries_note(&["Home", "Reggie", "Studio"]).as_deref(),
        Some("Couldn’t check Home, Reggie and Studio for this title. Refresh to check again.")
    );
    assert_eq!(
        data::unchecked_libraries_note(&["Home", "Home", "  Home\n\t "]).as_deref(),
        Some("Couldn’t check Home for this title. Refresh to check again.")
    );
    assert_eq!(
        data::unchecked_libraries_note(&["   ", "\t\n"]).as_deref(),
        Some("Couldn’t check one or more libraries for this title. Refresh to check again.")
    );
}

#[test]
fn offline_jellyfin_library_still_allows_requesting_movie_and_names_unchecked_server() {
    let (online, online_worker) = connect_jellyfin(
        "srv-home",
        "Home",
        vec![(200, json!({"Items": [], "TotalRecordCount": 0}))],
    );
    let offline = connect_offline_jellyfin("srv-reggie", "Reggie");
    let (seerr, seerr_worker) = connect_seerr(
        "Home Seerr",
        vec![(
            200,
            "",
            json!({
                "id": 550,
                "title": "Fight Club",
                "releaseDate": "1999-10-15",
                "runtime": 139,
                "overview": "An insomniac office worker forms a club."
            }),
        )],
    );

    let view = Target::Title(550, false)
        .load(&[online, offline], Some(&seerr))
        .unwrap();
    match &view.action {
        Action::Request(req) => {
            assert_eq!(req.id, 550);
            assert!(!req.tv);
            assert_eq!(req.title, "Fight Club");
        }
        _ => panic!("Expected Action::Request when one Jellyfin library is offline"),
    }
    assert_eq!(
        view.note.as_deref(),
        Some("Couldn’t check Reggie for this title. Refresh to check again.")
    );

    online_worker.join().unwrap();
    seerr_worker.join().unwrap();
}

#[test]
fn multiple_failing_jellyfin_libraries_still_allow_requesting_and_list_all_names() {
    let (first, first_worker) = connect_jellyfin("srv-home", "Home", vec![(503, json!({}))]);
    let (second, second_worker) = connect_jellyfin("srv-reggie", "Reggie", vec![(503, json!({}))]);
    let (seerr, seerr_worker) = connect_seerr(
        "Home Seerr",
        vec![(
            200,
            "",
            json!({
                "id": 603,
                "title": "The Matrix",
                "releaseDate": "1999-03-31",
                "runtime": 136
            }),
        )],
    );

    let view = Target::Title(603, false)
        .load(&[first, second], Some(&seerr))
        .unwrap();
    assert!(matches!(
        view.action,
        Action::Request(ref req) if req.id == 603 && !req.tv
    ));
    assert_eq!(
        view.note.as_deref(),
        Some("Couldn’t check Home and Reggie for this title. Refresh to check again.")
    );

    first_worker.join().unwrap();
    second_worker.join().unwrap();
    seerr_worker.join().unwrap();
}

#[test]
fn offline_jellyfin_library_preserves_seerr_status_and_online_playable_copy() {
    // Active Seerr blocking status still wins over Request, while noting the unchecked server.
    let (failing, failing_worker) =
        connect_jellyfin("srv-reggie", "Reggie", vec![(503, json!({}))]);
    let (seerr, seerr_worker) = connect_seerr(
        "Home Seerr",
        vec![(
            200,
            "",
            json!({
                "id": 550,
                "title": "Fight Club",
                "mediaInfo": {"status": 5}
            }),
        )],
    );
    let view = Target::Title(550, false)
        .load(&[failing], Some(&seerr))
        .unwrap();
    assert!(matches!(
        view.action,
        Action::Status(ref status) if status == "Available on Seerr"
    ));
    assert_eq!(
        view.note.as_deref(),
        Some("Couldn’t check Reggie for this title. Refresh to check again.")
    );
    failing_worker.join().unwrap();
    seerr_worker.join().unwrap();

    // A playable copy on a subsequent online server still resolves to Play even if an earlier server failed.
    let (failing, failing_worker) =
        connect_jellyfin("srv-reggie", "Reggie", vec![(503, json!({}))]);
    let movie_item = json!({
        "Id": "m-550",
        "Type": "Movie",
        "Name": "Fight Club",
        "ProductionYear": 1999,
        "ProviderIds": {"Tmdb": "550"}
    });
    let (online, online_worker) = connect_jellyfin(
        "srv-home",
        "Home",
        vec![
            (
                200,
                json!({"Items": [movie_item.clone()], "TotalRecordCount": 1}),
            ),
            (200, movie_item),
            (200, json!({"Items": []})),
        ],
    );
    let (seerr, seerr_worker) = connect_seerr(
        "Home Seerr",
        vec![(
            200,
            "",
            json!({
                "id": 550,
                "title": "Fight Club"
            }),
        )],
    );
    let view = Target::Title(550, false)
        .load(&[failing, online], Some(&seerr))
        .unwrap();
    assert!(matches!(view.action, Action::Play(1, ref movie) if movie.id == "m-550"));
    failing_worker.join().unwrap();
    online_worker.join().unwrap();
    seerr_worker.join().unwrap();
}

#[test]
fn offline_jellyfin_library_still_allows_tv_season_requests_and_respects_complete_library_series() {
    // Partially available series with an offline Jellyfin server still allows choosing seasons.
    let (failing, failing_worker) =
        connect_jellyfin("srv-reggie", "Reggie", vec![(503, json!({}))]);
    let (online, online_worker) = connect_jellyfin(
        "srv-home",
        "Home",
        vec![(200, json!({"Items": [], "TotalRecordCount": 0}))],
    );
    let (seerr, seerr_worker) = connect_seerr(
        "Home Seerr",
        vec![(
            200,
            "",
            json!({
                "id": 1396,
                "name": "Breaking Bad",
                "seasons": [
                    {"seasonNumber": 1, "episodeCount": 7},
                    {"seasonNumber": 2, "episodeCount": 13}
                ],
                "mediaInfo": {
                    "status": 4,
                    "seasons": [{"seasonNumber": 1, "status": 5}]
                }
            }),
        )],
    );
    let view = Target::Title(1396, true)
        .load(&[failing, online], Some(&seerr))
        .unwrap();
    assert!(matches!(
        view.action,
        Action::Request(ref req) if req.id == 1396 && req.tv
    ));
    assert_eq!(
        view.note.as_deref(),
        Some("Couldn’t check Reggie for this title. Refresh to check again.")
    );
    failing_worker.join().unwrap();
    online_worker.join().unwrap();
    seerr_worker.join().unwrap();

    // Complete series present on an online Jellyfin server stays In your Jellyfin library.
    let (failing, failing_worker) =
        connect_jellyfin("srv-reggie", "Reggie", vec![(503, json!({}))]);
    let (online, online_worker) = connect_jellyfin(
        "srv-home",
        "Home",
        vec![(
            200,
            json!({
                "Items": [{"Id": "s-1396", "Type": "Series", "ProviderIds": {"Tmdb": "1396"}}],
                "TotalRecordCount": 1
            }),
        )],
    );
    let (seerr, seerr_worker) = connect_seerr(
        "Home Seerr",
        vec![(
            200,
            "",
            json!({
                "id": 1396,
                "name": "Breaking Bad",
                "seasons": [{"seasonNumber": 1, "episodeCount": 7}],
                "mediaInfo": {
                    "status": 5,
                    "seasons": [{"seasonNumber": 1, "status": 5}]
                }
            }),
        )],
    );
    let view = Target::Title(1396, true)
        .load(&[failing, online], Some(&seerr))
        .unwrap();
    assert!(matches!(
        view.action,
        Action::Status(ref status) if status == "In your Jellyfin library"
    ));
    assert_eq!(
        view.note.as_deref(),
        Some("Couldn’t check Reggie for this title. Refresh to check again.")
    );
    failing_worker.join().unwrap();
    online_worker.join().unwrap();
    seerr_worker.join().unwrap();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn offline_library_details_keeps_request_cta_and_submits_to_chosen_seerr(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    let (online_jf, online_jf_worker) = connect_jellyfin(
        "srv-home",
        "Home",
        vec![(200, json!({"Items": [], "TotalRecordCount": 0}))],
    );
    let offline_jf = connect_offline_jellyfin("srv-reggie", "Reggie");

    let movie_payload = json!({
        "id": 550,
        "title": "Fight Club",
        "releaseDate": "1999-10-15",
        "runtime": 139,
        "overview": "An insomniac office worker forms a club."
    });
    let (home_seerr, home_mock) = RoutedSeerr::start("Home Seerr", movie_payload.clone(), None);
    let (other_seerr, other_mock) = RoutedSeerr::start("Other Seerr", movie_payload, None);

    cx.update(|_, app| {
        view.update(app, |v, _| {
            v.library.push_account_for_test(online_jf);
            v.library.push_account_for_test(offline_jf);
            v.catalog.connections.push(crate::catalog::Connection::new(
                home_seerr,
                "alex".into(),
                "Home Seerr".into(),
            ));
            v.catalog.connections.push(crate::catalog::Connection::new(
                other_seerr,
                "alex".into(),
                "Other Seerr".into(),
            ));
            v.catalog.active = 0;
        });
    });

    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|w, app| w.draw(app).clear(app));
    };
    let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        let point = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .center();
        cx.simulate_click(point, Default::default());
        draw(cx);
    };

    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.open_target(Target::Title(550, false), w, cx);
        });
    });
    draw(cx);
    draw(cx);

    assert!(view.read_with(cx, |v, _| v.page == PageId::Details
        && v.details.has_loaded_view()));
    assert!(cx.debug_bounds("detail-request").is_some());
    assert!(cx.debug_bounds("detail-status").is_none());
    assert!(cx.debug_bounds("detail-note").is_some());
    assert!(cx.debug_bounds("refresh-detail").is_some());
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        assert!(tree.contains("Couldn’t check Reggie for this title. Refresh to check again."));
        assert!(tree.contains("Request"));
        assert!(!tree.contains("Couldn’t check all libraries"));
    });

    // Open Review Request, pick the second Seerr destination, and submit.
    click(cx, "detail-request");
    assert!(view.read_with(cx, |v, _| v.page == PageId::Request));
    assert!(cx.debug_bounds("review-request").is_some());
    click(cx, "request-server");
    click(cx, "select-item-1");
    click(cx, "request-confirm");
    draw(cx);

    view.read_with(cx, |v, _| {
        assert!(v.page == PageId::Details, "{:?}", v.error);
        assert!(v.error.is_none());
        let requested = v
            .catalog
            .requested(&crate::catalog::Request {
                title: "Fight Club".into(),
                id: 550,
                tv: false,
            })
            .expect("Expected request recorded on second Seerr");
        assert!(requested.contains("Other Seerr"), "{requested}");
    });
    // Still offers Request for the remaining destination alongside the requested status pill.
    assert!(cx.debug_bounds("detail-request").is_some());
    assert!(cx.debug_bounds("detail-status").is_some());

    online_jf_worker.join().unwrap();
    let home_posts: Vec<_> = home_mock
        .requests()
        .into_iter()
        .filter(|(head, _)| head.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert!(home_posts.is_empty());
    let other_posts: Vec<_> = other_mock
        .requests()
        .into_iter()
        .filter(|(head, _)| head.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(other_posts.len(), 1);
    assert_eq!(
        other_posts[0].1,
        json!({"mediaType": "movie", "mediaId": 550})
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn offline_library_tv_details_keeps_choose_seasons_and_opens_picker(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let (failing_jf, failing_jf_worker) = connect_jellyfin(
        "srv-reggie",
        "Reggie",
        vec![
            (503, json!({})),
            (200, json!({"Items": [], "TotalRecordCount": 0})),
        ],
    );

    let series_payload = json!({
        "id": 1396,
        "name": "Breaking Bad",
        "firstAirDate": "2008-01-20",
        "seasons": [
            {"seasonNumber": 1, "episodeCount": 7},
            {"seasonNumber": 2, "episodeCount": 13}
        ]
    });
    let (home_seerr, _home_mock) =
        RoutedSeerr::start("Home Seerr", json!({}), Some(series_payload));

    cx.update(|_, app| {
        view.update(app, |v, _| {
            v.library.push_account_for_test(failing_jf);
            v.catalog.connections.push(crate::catalog::Connection::new(
                home_seerr,
                "alex".into(),
                "Home Seerr".into(),
            ));
            v.catalog.active = 0;
        });
    });

    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|w, app| w.draw(app).clear(app));
    };
    let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        let point = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .center();
        cx.simulate_click(point, Default::default());
        draw(cx);
    };

    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.open_target(Target::Title(1396, true), w, cx);
        });
    });
    draw(cx);
    draw(cx);

    assert!(view.read_with(cx, |v, _| v.page == PageId::Details
        && v.details.has_loaded_view()));
    assert!(cx.debug_bounds("detail-request").is_some());
    assert!(cx.debug_bounds("detail-note").is_some());
    assert!(cx.debug_bounds("refresh-detail").is_some());
    cx.update(|w, _| {
        let tree = w.debug_a11y_tree_json().unwrap();
        assert!(tree.contains("Choose seasons"));
        assert!(tree.contains("Couldn’t check Reggie for this title. Refresh to check again."));
        assert!(!tree.contains("Couldn’t check all libraries"));
    });

    // Clicking Refresh once the server recovers clears the unchecked-library note.
    click(cx, "refresh-detail");
    draw(cx);
    assert!(cx.debug_bounds("detail-note").is_none());
    assert!(cx.debug_bounds("detail-request").is_some());

    click(cx, "detail-request");
    assert!(view.read_with(cx, |v, _| v.page == PageId::Request));
    assert!(cx.debug_bounds("season-1").is_some());
    assert!(cx.debug_bounds("season-2").is_some());
    failing_jf_worker.join().unwrap();
}
#[test]
fn verified_movie_and_series_with_the_same_number_are_distinct() {
    let movie = seed(1, 2020, 7.);
    let credit = seerr::Credit {
        tmdb: 1,
        tv: false,
        title: "Film".into(),
        date: "2020-10-15".into(),
        score: Some(7.2),
        acting: true,
        crew: true,
        role: "Sam".into(),
        crew_role: "Producer".into(),
        poster: String::new(),
        overview: String::new(),
    };
    let mut tv = credit.clone();
    tv.tv = true;
    let tiles = data::merge_credits(vec![(0, movie.clone()), (1, movie)], vec![credit, tv]);
    assert_eq!(tiles.len(), 2);
    assert!(tiles[0].owned() && tiles[1].tv() && !tiles[1].owned());
    assert_eq!(tiles[0].acting.as_deref(), Some("Sam"));
    assert_eq!(tiles[0].crew.as_deref(), Some("Producer"));
}

#[test]
fn sorting_keeps_missing_years_and_scores_last() {
    let mut tiles = data::merge_credits(
        vec![
            (0, seed(1, 2000, 9.)),
            (0, seed(2, 2020, 7.)),
            (0, seed(3, 2010, 8.)),
        ],
        vec![],
    );
    tiles[2].date.clear();
    tiles[2].score = None;
    for (sort, expected) in [("new", "Film 2"), ("old", "Film 1"), ("score", "Film 1")] {
        tiles.sort_by(|a, b| compare(a, b, &a.name.to_lowercase(), &b.name.to_lowercase(), sort));
        assert_eq!(tiles[0].name, expected);
        assert_eq!(tiles[2].name, "Film 3");
    }
}

#[cfg(windows)]
impl Session {
    pub(crate) fn review_details(
        &mut self,
        stage: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
        out: &std::path::Path,
    ) {
        let capture = |name: &str| {
            if std::env::var_os("FINSEERR_REVIEW_IMAGES").is_none() {
                return;
            }
            crate::tests::save_review_image(w, out.join(format!("{name}.png")))
        };
        let page = || self.details.pages.last().unwrap();
        let loaded = || {
            page()
                .view
                .as_ref()
                .unwrap_or_else(|| panic!("No page at stage {stage}: {:?}", self.error))
        };
        match stage {
            22 => self.inspect_movie(0, 0, w, cx),
            23 => {
                assert_eq!(loaded().title, "The Last Tram");
                assert!(loaded().cast.len() >= 6);
                assert!(!loaded().tiles.is_empty());
            }
            24 => {
                capture("movie-details");
                w.focus(&page().cards[&(true, 0)], cx);
                self.open_target(loaded().cast[0].to.clone(), w, cx);
            }
            25 => {
                assert_eq!(loaded().title, "Elena Park");
                assert_eq!(page().ordered().len(), 3);
            }
            26 => {
                capture("profile-library");
                self.connection_settings(w, cx);
            }
            27 => {
                capture("seerr-connect");
                for (field, value) in [
                    (&self.catalog.address, "http://127.0.0.1:18954/seerr"),
                    (&self.catalog.user, "test"),
                ] {
                    field.update(cx, |f, cx| f.set_text(value, cx));
                }
                self.catalog
                    .password
                    .update(cx, |f, cx| f.set_text("test", cx));
                self.connect_seerr(w, cx);
                assert!(self.catalog.password.read(cx).text().is_empty());
            }
            28 => {
                assert!(self.page == PageId::Details, "{:?}", self.error);
                assert!(loaded().note.is_none(), "{:?}", loaded().note);
                assert_eq!(page().ordered().len(), 6, "{:?}", loaded().note);
            }
            29 => {
                capture("actor-profile");
                self.details.filters[0].update(cx, |s, cx| s.set_by_value("crew", cx));
                self.filter_credits(cx);
            }
            30 => {
                assert_eq!(page().ordered().len(), 1);
                self.details.filters[0].update(cx, |s, cx| s.set_by_value("cast", cx));
                self.details.filters[2].update(cx, |s, cx| s.set_by_value("owned", cx));
                self.filter_credits(cx);
            }
            31 => {
                assert_eq!(page().ordered().len(), 3);
                self.details.filters[2].update(cx, |s, cx| s.set_by_value("any", cx));
                self.details.filters[3].update(cx, |s, cx| s.set_by_value("score", cx));
                self.filter_credits(cx);
            }
            32 => {
                let entry = loaded()
                    .tiles
                    .iter()
                    .find(|t| matches!(t.to, Target::Title(99000031, false)))
                    .unwrap();
                self.open_target(entry.to.clone(), w, cx);
            }
            33 => {
                assert!(
                    matches!(loaded().action, Action::Request(_)),
                    "{:?}",
                    loaded().note
                );
            }
            34 => {
                let scores = self.ratings.details(page().rating_id(), &loaded().rating);
                assert!(
                    scores.contains("★ 7.6") && scores.contains("🍅 91%"),
                    "{scores}"
                );
                capture("outside-library");
                let Action::Request(r) = &loaded().action else {
                    unreachable!()
                };
                self.review_request(r.clone(), w, cx);
            }
            35 => {
                capture("review-request");
                self.detail_back(w, cx);
            }
            36 => {
                let Action::Request(r) = &loaded().action else {
                    unreachable!()
                };
                assert!(self.catalog.requested(r).is_none());
                self.review_request(r.clone(), w, cx);
            }
            37 => self.send_request(w, cx),
            38 => {
                assert!(self.page == PageId::Details, "{:?}", self.error);
                let Action::Request(r) = &loaded().action else {
                    unreachable!()
                };
                assert!(self.catalog.requested(r).is_some());
                self.detail_back(w, cx);
            }
            39 => {
                assert_eq!(page().filters[3], "score");
                let tv = loaded().tiles.iter().find(|tile| tile.tv()).unwrap();
                self.open_target(tv.to.clone(), w, cx);
            }
            40 => {
                let Action::Request(r) = &loaded().action else {
                    panic!("A partially available series should offer missing seasons")
                };
                assert!(r.tv);
                self.review_request(r.clone(), w, cx);
            }
            41 => {
                assert!(self.page == PageId::Request && !self.catalog.needs_seasons());
                self.send_request(w, cx);
                assert!(!self.busy, "No submission without an explicit selection");
                self.detail_back(w, cx);
            }
            42 => {
                assert_eq!(loaded().title, "After Midnight");
                self.detail_back(w, cx);
            }
            43 => {
                assert_eq!(page().filters[3], "score");
                self.detail_back(w, cx);
            }
            44 => {
                assert_eq!(loaded().title, "The Last Tram");
                assert!(page().cards[&(true, 0)].is_focused(w));
                w.resize(WindowSpec::DESKTOP_MIN_SIZE);
            }
            45 => {
                capture("details-narrow");
                let Action::Play(i, m) = &loaded().action else {
                    unreachable!()
                };
                self.play_detail(*i, (**m).clone(), None, w, cx);
            }
            46 => {
                assert!(
                    self.sources_open()
                        && self.displayed_page() == PageId::Details
                        && self.library.source(0, 0).is_some()
                );
                self.detail_back(w, cx);
            }
            47 => {
                assert!(self.page == PageId::Details);
                self.open_target(loaded().tiles[0].to.clone(), w, cx);
            }
            48 => {
                assert_ne!(loaded().title, "The Last Tram");
                // This related title has a Jellyfin poster but no local backdrop.
                // The connected Seerr fixture supplies the missing landscape art.
                assert!(loaded().photo.is_some());
                assert!(matches!(
                    &loaded().background,
                    Some(Art::Seerr(path, _)) if path == "/backdrop.jpg"
                ));
            }
            49 => {
                capture("related-title");
                self.detail_back(w, cx);
            }
            50 => {
                assert_eq!(loaded().title, "The Last Tram");
                self.detail_back(w, cx);
                assert!(self.page == PageId::Library);
            }
            _ => unreachable!(),
        }
    }
}
