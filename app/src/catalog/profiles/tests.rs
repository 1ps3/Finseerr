use super::*;

#[test]
fn profile_suggestions_preserve_english_defaults_and_avoid_guessing() {
    use crate::seerr::profiles::NamedProfile;
    let english = |id| NamedProfile {
        id,
        name: "English".into(),
    };
    let mut server = ServerProfiles {
        server_id: 0,
        server_name: "Server".into(),
        default_profile_name: None,
        default_language_profile_name: None,
        english_quality_profiles: vec![english(1), english(2)],
        english_language_profiles: vec![],
    };
    let defaults = (DEFAULT_OPTION.to_string(), DEFAULT_OPTION.to_string());
    assert_eq!(suggested_profile(&server), defaults);
    server.english_language_profiles.push(english(3));
    assert_eq!(
        suggested_profile(&server),
        ("default".into(), "language:3".into())
    );
    server.default_profile_name = Some("English HD".into());
    assert_eq!(suggested_profile(&server), defaults);
    server.default_profile_name = None;
    server.english_language_profiles.push(english(4));
    assert_eq!(suggested_profile(&server), defaults);
}
use crate::seerr::profiles::{
    PERMISSION_ADMIN, PERMISSION_MANAGE_REQUESTS, PERMISSION_REQUEST_ADVANCED,
};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

struct MockServer {
    url: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Vec<(String, Value)>>>,
}

impl MockServer {
    fn start(
        permissions: u64,
        handler: impl Fn(&str, &Value) -> (u16, &'static str, Value) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/seerr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop_worker.load(Ordering::Acquire) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut reader = BufReader::new(&mut stream);
                let mut head = String::new();
                let mut closed = false;
                while !head.ends_with("\r\n\r\n") {
                    match reader.read_line(&mut head) {
                        Ok(0) | Err(_) => {
                            closed = true;
                            break;
                        }
                        Ok(_) => {}
                    }
                }
                if closed {
                    continue;
                }
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut buf = vec![0; length];
                if length > 0 && reader.read_exact(&mut buf).is_err() {
                    continue;
                }
                let body: Value = serde_json::from_slice(&buf).unwrap_or_default();
                let line = head.lines().next().unwrap_or("");
                let (code, headers, reply) =
                    if line.starts_with("GET /seerr/api/v1/settings/public ") {
                        (200, "", json!({"initialized": true}))
                    } else if line.starts_with("POST /seerr/api/v1/auth/jellyfin ") {
                        (
                            200,
                            "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                            json!({"id": 5}),
                        )
                    } else if line.starts_with("GET /seerr/api/v1/auth/me ") {
                        (200, "", json!({"id": 5, "permissions": permissions}))
                    } else {
                        handler(line, &body)
                    };
                requests.push((head, body));
                let data = reply.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} Mock\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{data}",
                    data.len()
                );
            }
            requests
        });
        Self {
            url,
            addr,
            stop,
            worker: Some(worker),
        }
    }

    fn finish(mut self) -> Vec<(String, Value)> {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        self.worker.take().unwrap().join().unwrap()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|w, app| w.draw(app).clear(app));
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let point = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("Missing {id}"))
        .center();
    cx.simulate_click(point, Default::default());
    draw(cx);
}

fn attach(view: &Entity<Session>, cx: &mut VisualTestContext, url: &str, label: &str) {
    let client = Seerr::login(url, "tester", "test", false).unwrap();
    let label = label.to_owned();
    cx.update(|_, app| {
        view.update(app, |v, _| {
            let mut conn = Connection::new(client, "tester".into(), String::new());
            conn.label = label;
            v.catalog.connections.push(conn);
        })
    });
}

fn open_request(view: &Entity<Session>, cx: &mut VisualTestContext, request: Request) {
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.go(PageId::Details, cx);
            v.review_request(request.clone(), w, cx);
        })
    });
    draw(cx);
}

fn status_banners(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    let raw = cx.update(|w, _| w.debug_a11y_tree_json().expect("accessibility active"));
    let tree: Value = serde_json::from_str(&raw).unwrap();
    tree["nodes"]
        .as_object()
        .unwrap()
        .values()
        .filter(|n| n["aria"]["role"] == "Status")
        .map(|n| {
            (
                n["aria"]["label"].as_str().unwrap_or_default().to_owned(),
                n["aria"]["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect()
}

#[gpui::test]
fn authorized_movie_request_requires_explicit_profile_choice_and_sends_scoped_override(
    cx: &mut TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    let server = MockServer::start(PERMISSION_REQUEST_ADVANCED, |line, _| {
        if line.starts_with("GET /seerr/api/v1/service/radarr ") {
            (
                200,
                "",
                json!([
                    {"id": 1, "name": "Radarr 4K", "is4k": true, "isDefault": true},
                    {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true}
                ]),
            )
        } else if line.starts_with("GET /seerr/api/v1/service/radarr/0 ") {
            (
                200,
                "",
                json!({
                    "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 1},
                    "profiles": [
                        {"id": 1, "name": "HD-1080p"},
                        {"id": 6, "name": "HD-1080p (English)"}
                    ]
                }),
            )
        } else if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            (201, "", json!({"id": 100}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &server.url, "Server 0");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);

    open_request(
        &view,
        cx,
        Request {
            title: "Film".into(),
            id: 8,
            tv: false,
        },
    );

    assert!(cx.debug_bounds("request-profile").is_some());
    assert!(cx.debug_bounds("request-language-profile").is_none());
    view.read_with(cx, |v, app| {
        assert!(v.preferences.snapshot().prefer_english_downloads);
        assert_eq!(
            v.catalog
                .profiles
                .quality
                .read(app)
                .selected()
                .unwrap()
                .value,
            "profile:6"
        );
    });
    click(cx, "request-profile");
    click(cx, "select-item-0");
    view.read_with(cx, |v, app| {
        assert_eq!(v.catalog.profiles.selected_override(0, false, 8, app), None);
    });

    click(cx, "request-profile");
    click(cx, "select-item-1");

    view.read_with(cx, |v, app| {
        assert_eq!(
            v.catalog.profiles.selected_override(0, false, 8, app),
            Some(RequestOverride {
                server_id: 0,
                profile_id: Some(6),
                language_profile_id: None,
            })
        );
        assert_eq!(
            v.catalog
                .profiles
                .confirmation_summary(0, false, 8, app)
                .as_deref(),
            Some("Radarr: HD-1080p (English)")
        );
    });

    click(cx, "request-confirm");

    let calls = server.finish();
    let posts: Vec<_> = calls
        .iter()
        .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].1,
        json!({"mediaType": "movie", "mediaId": 8, "serverId": 0, "profileId": 6})
    );
    assert!(
        calls
            .iter()
            .all(|(h, _)| !h.contains("/service/radarr/1 ") && !h.contains("/settings/radarr"))
    );
}

#[gpui::test]
fn switching_destination_resets_profile_override_and_scopes_unauthorized_fallback(
    cx: &mut TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    let first = MockServer::start(PERMISSION_REQUEST_ADVANCED, |line, _| {
        if line.starts_with("GET /seerr/api/v1/service/radarr ") {
            (
                200,
                "",
                json!([{"id": 0, "name": "Radarr", "is4k": false, "isDefault": true}]),
            )
        } else if line.starts_with("GET /seerr/api/v1/service/radarr/0 ") {
            (
                200,
                "",
                json!({
                    "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 1},
                    "profiles": [
                        {"id": 1, "name": "HD-1080p"},
                        {"id": 6, "name": "HD-1080p (English)"}
                    ]
                }),
            )
        } else {
            (404, "", json!({}))
        }
    });
    let second = MockServer::start(32, |line, _| {
        if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            (201, "", json!({"id": 200}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &first.url, "Server 0");
    attach(&view, cx, &second.url, "Server 1");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);

    open_request(
        &view,
        cx,
        Request {
            title: "Film".into(),
            id: 8,
            tv: false,
        },
    );
    click(cx, "request-profile");
    click(cx, "select-item-1");
    view.read_with(cx, |v, app| {
        assert!(
            v.catalog
                .profiles
                .selected_override(0, false, 8, app)
                .is_some()
        );
    });

    // Switch destination to the unauthorised Server 1.
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let value = Catalog::connection_value(&v.catalog.connections[1]);
            v.catalog.destination.update(cx, |select, cx| {
                select.set_by_value(&value, cx);
                cx.emit(SelectChanged(select.selected().unwrap()));
            });
        })
    });
    draw(cx);

    assert!(cx.debug_bounds("request-profile").is_none());
    assert!(cx.debug_bounds("request-language-note").is_some());
    assert!(status_banners(cx).iter().any(|(title, desc)| {
        title == "English download preference"
            && desc.contains("isn’t guaranteed")
            && desc.contains("server settings")
    }));
    view.read_with(cx, |v, app| {
        assert_eq!(v.catalog.profiles.selected_override(1, false, 8, app), None);
    });

    click(cx, "request-confirm");

    view.read_with(cx, |v, _| {
        let request = Request {
            title: "Film".into(),
            id: 8,
            tv: false,
        };
        assert!(v.catalog.requested(&request).is_some());
        assert!(!v.catalog.requested_everywhere(&request));
    });
    let first_calls = first.finish();
    let second_calls = second.finish();
    assert!(
        first_calls
            .iter()
            .all(|(h, _)| !h.starts_with("POST /seerr/api/v1/request "))
    );
    assert!(second_calls.iter().all(|(h, _)| !h.contains("/service/")));
    let posts: Vec<_> = second_calls
        .iter()
        .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1, json!({"mediaType": "movie", "mediaId": 8}));
}

#[gpui::test]
fn optional_profile_failure_does_not_block_normal_request_and_retry_recovers(
    cx: &mut TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_ref = attempts.clone();
    let flaky = MockServer::start(PERMISSION_ADMIN, move |line, _| {
        if line.starts_with("GET /seerr/api/v1/service/radarr ") {
            if attempts_ref.fetch_add(1, Ordering::SeqCst) == 0 {
                (500, "", json!({"error": "temporary outage"}))
            } else {
                (
                    200,
                    "",
                    json!([{"id": 0, "name": "Radarr", "is4k": false, "isDefault": true}]),
                )
            }
        } else if line.starts_with("GET /seerr/api/v1/service/radarr/0 ") {
            (
                200,
                "",
                json!({
                    "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 1},
                    "profiles": [
                        {"id": 1, "name": "HD-1080p"},
                        {"id": 4, "name": "1080p (English)"}
                    ]
                }),
            )
        } else {
            (404, "", json!({}))
        }
    });
    let always_down = MockServer::start(PERMISSION_ADMIN, |line, _| {
        if line.starts_with("GET /seerr/api/v1/service/radarr") {
            (500, "", json!({"error": "down"}))
        } else if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            (201, "", json!({"id": 300}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &flaky.url, "Flaky");
    attach(&view, cx, &always_down.url, "Down");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);

    open_request(
        &view,
        cx,
        Request {
            title: "Film".into(),
            id: 8,
            tv: false,
        },
    );
    view.read_with(cx, |v, _| {
        assert!(v.error.is_none());
        assert!(!v.busy);
    });
    assert!(cx.debug_bounds("request-language-note").is_some());
    assert!(cx.debug_bounds("retry-profiles").is_some());

    // Retry recovers when service comes back.
    click(cx, "retry-profiles");
    assert!(cx.debug_bounds("request-profile").is_some());

    // Switch to a server whose profile endpoint stays down; Confirm still works.
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let value = Catalog::connection_value(&v.catalog.connections[1]);
            v.catalog.destination.update(cx, |select, cx| {
                select.set_by_value(&value, cx);
                cx.emit(SelectChanged(select.selected().unwrap()));
            });
        })
    });
    draw(cx);
    assert!(cx.debug_bounds("retry-profiles").is_some());
    click(cx, "request-confirm");

    let _ = flaky.finish();
    let down_calls = always_down.finish();
    let posts: Vec<_> = down_calls
        .iter()
        .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1, json!({"mediaType": "movie", "mediaId": 8}));
}

#[gpui::test]
fn fallback_explains_server_setting_for_missing_english_or_ambiguous_server(
    cx: &mut TestAppContext,
) {
    let (view, cx) = crate::tests::setup(cx);
    let no_english = MockServer::start(PERMISSION_REQUEST_ADVANCED, |line, _| {
        if line.starts_with("GET /seerr/api/v1/service/radarr ") {
            (
                200,
                "",
                json!([{"id": 0, "name": "Radarr", "is4k": false, "isDefault": true}]),
            )
        } else if line.starts_with("GET /seerr/api/v1/service/radarr/0 ") {
            (
                200,
                "",
                json!({
                    "server": {"id": 0, "name": "Radarr", "is4k": false, "isDefault": true, "activeProfileId": 1},
                    "profiles": [{"id": 1, "name": "HD-1080p"}, {"id": 2, "name": "Any"}]
                }),
            )
        } else {
            (404, "", json!({}))
        }
    });
    let ambiguous = MockServer::start(PERMISSION_REQUEST_ADVANCED, |line, _| {
        if line.starts_with("GET /seerr/api/v1/service/radarr ") {
            (
                200,
                "",
                json!([
                    {"id": 0, "name": "Radarr A", "is4k": false, "isDefault": false},
                    {"id": 1, "name": "Radarr B", "is4k": false, "isDefault": false}
                ]),
            )
        } else if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            (201, "", json!({"id": 400}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &no_english.url, "No English");
    attach(&view, cx, &ambiguous.url, "Ambiguous");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);

    open_request(
        &view,
        cx,
        Request {
            title: "Film".into(),
            id: 8,
            tv: false,
        },
    );
    assert!(cx.debug_bounds("request-profile").is_none());
    assert!(cx.debug_bounds("request-language-note").is_some());
    assert!(status_banners(cx).iter().any(|(title, desc)| {
        title == "No English Radarr profile found" && desc.contains("won’t change server settings")
    }));

    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let value = Catalog::connection_value(&v.catalog.connections[1]);
            v.catalog.destination.update(cx, |select, cx| {
                select.set_by_value(&value, cx);
                cx.emit(SelectChanged(select.selected().unwrap()));
            });
        })
    });
    draw(cx);
    assert!(cx.debug_bounds("request-profile").is_none());
    assert!(cx.debug_bounds("request-language-note").is_some());
    assert!(status_banners(cx).iter().any(|(title, desc)| {
        title == "Using server default profile" && desc.contains("won’t pick one")
    }));

    click(cx, "request-confirm");

    let _ = no_english.finish();
    let ambiguous_calls = ambiguous.finish();
    assert!(
        ambiguous_calls
            .iter()
            .all(|(h, _)| !h.contains("/service/radarr/0") && !h.contains("/service/radarr/1"))
    );
    let posts: Vec<_> = ambiguous_calls
        .iter()
        .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1, json!({"mediaType": "movie", "mediaId": 8}));
}

#[gpui::test]
fn preference_off_skips_profile_lookup_and_hides_controls(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let server = MockServer::start(PERMISSION_ADMIN, |line, _| {
        if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            (201, "", json!({"id": 500}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &server.url, "Server 0");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.edit_preferences(|s| s.prefer_english_downloads = false, cx);
        })
    });

    open_request(
        &view,
        cx,
        Request {
            title: "Film".into(),
            id: 8,
            tv: false,
        },
    );
    assert!(cx.debug_bounds("request-profile").is_none());
    assert!(cx.debug_bounds("request-language-note").is_none());

    click(cx, "request-confirm");

    let calls = server.finish();
    assert!(calls.iter().all(|(h, _)| !h.contains("/service/")));
    let posts: Vec<_> = calls
        .iter()
        .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1, json!({"mediaType": "movie", "mediaId": 8}));
}

#[gpui::test]
fn tv_request_preserves_season_confirmation_and_supports_sonarr_profiles(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let show = json!({
        "id": 8,
        "name": "Series",
        "seasons": [
            {"seasonNumber": 1, "episodeCount": 8},
            {"seasonNumber": 2, "episodeCount": 10}
        ]
    });
    let show_reply = show.clone();
    let server = MockServer::start(PERMISSION_MANAGE_REQUESTS, move |line, _| {
        if line.starts_with("GET /seerr/api/v1/tv/8 ") {
            (200, "", show_reply.clone())
        } else if line.starts_with("GET /seerr/api/v1/service/sonarr ") {
            (
                200,
                "",
                json!([{"id": 0, "name": "Sonarr", "is4k": false, "isDefault": true}]),
            )
        } else if line.starts_with("GET /seerr/api/v1/service/sonarr/0 ") {
            (
                200,
                "",
                json!({
                    "server": {
                        "id": 0,
                        "name": "Sonarr",
                        "is4k": false,
                        "isDefault": true,
                        "activeProfileId": 1,
                        "activeLanguageProfileId": 2
                    },
                    "profiles": [
                        {"id": 1, "name": "HD-1080p"},
                        {"id": 6, "name": "HD-1080p (English)"}
                    ],
                    "languageProfiles": [
                        {"id": 1, "name": "English"},
                        {"id": 2, "name": "Any"}
                    ]
                }),
            )
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            (201, "", json!({"id": 600}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &server.url, "Sonarr Server");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);

    open_request(
        &view,
        cx,
        Request {
            title: "Series".into(),
            id: 8,
            tv: true,
        },
    );

    assert!(cx.debug_bounds("request-profile").is_some());
    assert!(cx.debug_bounds("request-language-profile").is_some());

    // Selecting profiles without selecting any season still keeps Confirm blocked.
    click(cx, "request-profile");
    click(cx, "select-item-1");
    view.read_with(cx, |v, app| {
        assert_eq!(
            v.catalog
                .profiles
                .language
                .read(app)
                .selected()
                .unwrap()
                .value,
            "language:1"
        )
    });
    click(cx, "request-confirm");
    view.read_with(cx, |v, _| {
        assert!(v.page == PageId::Request && v.catalog.sent.is_empty());
    });

    click(cx, "season-2");
    view.read_with(cx, |v, app| {
        assert_eq!(
            v.catalog
                .profiles
                .confirmation_summary(0, true, 8, app)
                .as_deref(),
            Some("Sonarr: HD-1080p (English), English language")
        );
    });
    click(cx, "request-confirm");

    assert_eq!(
        view.read_with(cx, |v, _| v.catalog.sent.get(&(0, true, 8)).cloned()),
        Some(vec![2])
    );
    let calls = server.finish();
    let posts: Vec<_> = calls
        .iter()
        .filter(|(h, _)| h.starts_with("POST /seerr/api/v1/request "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].1,
        json!({
            "mediaType": "tv",
            "mediaId": 8,
            "seasons": [2],
            "serverId": 0,
            "profileId": 6,
            "languageProfileId": 1
        })
    );
}

#[gpui::test]
fn request_dialog_keeps_details_mounted_and_dismisses_without_posting(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let server = MockServer::start(0, |line, _| {
        if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &server.url, "Server 0");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| view.update(app, |v, cx| v.open_pick(8, false, None, w, cx)));
    draw(cx);
    for close in ["escape", "backdrop", "cancel"] {
        let before = cx.debug_bounds("detail-request").expect("Request button");
        click(cx, "detail-request");
        assert!(
            view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)
                && v.displayed_page() == PageId::Details)
        );
        let card = cx.debug_bounds("review-request").unwrap();
        assert!(card.size.width <= px(528.));
        assert_eq!(cx.debug_bounds("detail-request"), Some(before));
        if close == "cancel" {
            cx.simulate_resize(COMPACT_SIZE);
            draw(cx);
            let panel = cx.debug_bounds("review-request").unwrap();
            let confirm = cx.debug_bounds("request-confirm").unwrap();
            assert!(panel.top() >= px(0.) && panel.bottom() <= COMPACT_SIZE.height);
            assert!(confirm.right() <= COMPACT_SIZE.width && confirm.bottom() <= panel.bottom());
            cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
            draw(cx);
        }
        match close {
            "escape" => cx.simulate_keystrokes("escape"),
            "backdrop" => cx.simulate_click(gpui::point(px(30.), px(96.)), Default::default()),
            _ => click(cx, "request-cancel"),
        }
        draw(cx);
        assert!(cx.debug_bounds("review-request").is_none());
        assert_eq!(cx.debug_bounds("detail-request"), Some(before));
        assert!(view.read_with(cx, |v, app| v.page == PageId::Details
            && v.catalog.pending.is_none()
            && !v.shell.overlays().has_modal(app)));
    }
    assert!(
        server
            .finish()
            .iter()
            .all(|(line, _)| !line.starts_with("POST /seerr/api/v1/request "))
    );
}

#[gpui::test]
fn request_failure_can_retry_in_place_and_success_restores_details(cx: &mut TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let failed = AtomicBool::new(false);
    let server = MockServer::start(0, move |line, _| {
        if line.starts_with("GET /seerr/api/v1/movie/8 ") {
            (200, "", json!({"id": 8, "title": "Film"}))
        } else if line.starts_with("POST /seerr/api/v1/request ") {
            if failed.swap(true, Ordering::Relaxed) {
                (201, "", json!({"id": 500}))
            } else {
                (500, "", json!({}))
            }
        } else {
            (404, "", json!({}))
        }
    });
    attach(&view, cx, &server.url, "Server 0");
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|w, app| view.update(app, |v, cx| v.open_pick(8, false, None, w, cx)));
    draw(cx);
    click(cx, "detail-request");
    click(cx, "request-confirm");
    assert!(cx.debug_bounds("request-error").is_some());
    assert!(
        view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)
            && v.catalog.sent.is_empty())
    );
    click(cx, "request-confirm");
    assert!(cx.debug_bounds("review-request").is_none());
    assert!(cx.debug_bounds("detail-status").is_some());
    assert!(view.read_with(cx, |v, app| v.page == PageId::Details
        && v.catalog.sent.contains_key(&(0, false, 8))
        && !v.shell.overlays().has_modal(app)));
    cx.update(|w, app| assert!(w.focused(app).is_some_and(|f| f.is_rendered(w))));
    server.finish();
}
