use super::*;
use serde_json::json;

// Explicit opt-in only. Neither stdout nor failures print signed CDN URLs.
#[test]
#[ignore = "requires FINSEERR_LIVE_TRAILER and the portable helpers"]
fn live_preview_stream() {
    if std::env::var_os("FINSEERR_LIVE_TRAILER").is_none() {
        return;
    }
    let cancel = AtomicBool::new(false);
    let job = Screening {
        verification_required: Arc::default(),
        opening: day("2026-01-01"),
        until: day("2026-05-01"),
        region: "AU",
        deadline: Deadline::after(Duration::from_secs(30)),
        cancel: &cancel,
    };
    let key = "YoHD9XEInc0";
    let cut = Cut {
        site: Site::Youtube,
        key: key.into(),
        name: "Official trailer".into(),
        advertised_height: 1080,
    };
    let film = Film {
        tmdb: 27205,
        release: day("2010-07-22"),
        title: "Inception".into(),
        poster: None,
        cuts: vec![cut],
    };
    let (_, video) =
        resolver::resolve(&Sources::empty(), &job, &film, false).expect("no playable upload");
    check_playback(video);
}

#[test]
#[ignore = "requires FINSEERR_LIVE_TRAILER, public trailer services and libmpv"]
fn live_trailer_with_youtube_blocked() {
    if std::env::var_os("FINSEERR_LIVE_TRAILER").is_none() {
        return;
    }
    let job = Screening {
        verification_required: Arc::new(AtomicBool::new(true)),
        opening: day("1998-12-31"),
        until: day("1999-12-31"),
        region: "AU",
        deadline: Deadline::after(Duration::from_secs(30)),
        cancel: &AtomicBool::new(false),
    };
    let mut raw = meta(603, "1999-04-08");
    raw["title"] = json!("The Matrix");
    raw["releases"]["results"][1]["release_dates"] =
        json!([{"type":3,"release_date":"1999-04-08"}]);
    let film = reel::candidate(&job, &raw).expect("regional film");
    let (_, video) =
        resolver::resolve(&Sources::empty(), &job, &film, true).expect("no non-YouTube source");
    check_playback(video);
}

#[test]
#[ignore = "requires FINSEERR_LIVE_TRAILER, public trailer services and libmpv"]
fn live_pre_show_after_youtube_challenge() {
    if std::env::var_os("FINSEERR_LIVE_TRAILER").is_none() {
        return;
    }
    let mut matrix = meta(603, "1999-04-08");
    matrix["title"] = json!("The Matrix");
    let (address, worker) = crate::seerr::tests::mock(vec![
        (200, "", json!({"initialized":true})),
        (
            200,
            "Set-Cookie: connect.sid=disposable; HttpOnly\r\n",
            json!({"id":1}),
        ),
        (200, "", json!({"id":1})),
        (200, "", meta(500, "1999-02-01")),
        (
            200,
            "",
            json!({"results":[{"id":603,"title":"The Matrix"}]}),
        ),
        (200, "", matrix),
    ]);
    let seerr = Seerr::login(&address, "test", "test", false).unwrap();
    let sources = Sources::empty();
    let mut clips = vec![];
    select(
        &seerr,
        500,
        "AU",
        1,
        None,
        &AtomicBool::new(false),
        |screen, film| {
            screen.verification_required.store(true, Ordering::Release);
            resolver::resolve(&sources, screen, film, false)
        },
        &mut |clip| clips.push(clip),
    )
    .unwrap();
    assert_eq!(worker.join().unwrap().len(), 6);
    check_playback(clips.pop().expect("missing pre-show trailer"));
}

fn check_playback(video: Trailer) {
    let player = crate::player::Player::trailer(video);
    player.volume(0.);
    let now = Instant::now();
    loop {
        let state = player.poll();
        assert!(
            state.error.is_none() && now.elapsed() < Duration::from_secs(25),
            "Preview playback failed at {} seconds {:?}",
            state.position,
            state.error
        );
        if state.frame.is_some() && state.position >= 0.2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn day(text: &str) -> Day {
    Day::parse(text).unwrap()
}

fn meta(id: u64, date: &str) -> Value {
    json!({"id":id,"title":format!("Film {id}"),"releaseDate":date,
        "releases":{"results":[{"iso_3166_1":"US","release_dates":[{"release_date":"2024-01-05","type":3}]},
            {"iso_3166_1":"AU","release_dates":[{"release_date":"2024-01-01","type":1},
            {"release_date":"2024-01-02","type":4},{"release_date":"2024-12-31","type":3},
            {"release_date":date,"type":2}]}]},
        "relatedVideos":[{"site":"YouTube","type":"Trailer","name":"Official Trailer","key":"abC0123_4-5","size":1080}]})
}

fn sample() -> Value {
    json!({"id":"abC0123_4-5","title":"Film 2 | Official Trailer","upload_date":"20240214",
           "duration":123,"channel":"Universal Pictures","channel_is_verified":true,
           "http_headers":{"User-Agent":"Player","Authorization":"never forward"},
           "width":1280,"height":720,"language":"en","vcodec":"avc1","acodec":"mp4a",
           "url":"https://rr1.googlevideo.com/videoplayback?id=public"})
}

#[test]
fn region_and_days_are_verified_across_boundaries() {
    assert_eq!(day("2000-02-28").offset(1).iso(), "2000-02-29");
    assert_eq!(day("20250101").offset(-2).iso(), "2024-12-30");
    assert!(Day::parse("1900-02-29").is_none());
    assert!(Day::parse("2025-13-01").is_none());
    let mut film = meta(2, "2024-05-14T00:00:00.000Z");
    assert_eq!(dates::theatrical(&film, "AU"), Some(day("20240514")));
    assert_eq!(dates::theatrical(&film, "US"), Some(day("20240105")));
    assert_eq!(dates::theatrical(&film, "NZ"), None);
    film["releaseDate"] = json!("1984-05-14");
    assert_eq!(dates::theatrical(&film, "AU"), None);
}

#[test]
fn candidate_checks_dates_key_and_cut_before_probing() {
    let screening = Screening {
        verification_required: Arc::default(),
        region: "AU",
        opening: day("20240215"),
        until: day("20240615"),
        deadline: Deadline::after(Duration::from_secs(4)),
        cancel: &AtomicBool::new(false),
    };
    for bad in ["2024-02-15", "2024-02-10", "2024-06-16"] {
        assert!(screening.candidate(&meta(2, bad)).is_none());
    }
    let mut good = meta(2, "2024-02-29");
    let video = good["relatedVideos"][0].clone();
    let items = good["relatedVideos"].as_array_mut().unwrap();
    items.push(video);
    items.push(
        json!({"site":"YouTube","type":"Trailer","key":"x-yHjKL0987","name":"Trailer – Auslan"}),
    );
    items.push(json!({"site":"YouTube","type":"Trailer","key":"../../file1"}));
    items.push(json!({"site":"YouTube","type":"Teaser","key":"12345678901"}));
    assert_eq!(screening.candidate(&good).unwrap().cuts.len(), 1);
    for title in [
        "Trailer ASL",
        "BSL trailer",
        "Fan-made trailer",
        "Reaction",
        "Audio-Described trailer",
        "Trailer [AD]",
        "Anniversary trailer",
    ] {
        assert!(selection::unwanted(title, ""));
    }
    assert!(selection::unwanted(
        "Trailer",
        "with American sign-language interpretation"
    ));
    assert!(!selection::unwanted(
        "Ad Astra – Trailer",
        "CC and subtitles available"
    ));
}

#[test]
fn resolver_checks_upload_source_audio_and_rejects_late_recuts() {
    let cut = Cut {
        site: Site::Youtube,
        key: "abC0123_4-5".into(),
        name: "Official Trailer".into(),
        advertised_height: 1080,
    };
    let film = Film {
        tmdb: 2,
        title: "Film 2".into(),
        release: day("20240331"),
        poster: Some("/film2.jpg".into()),
        cuts: vec![],
    };
    let check = |raw: &Value| selection::resolve(raw, &film, &cut, day("20240215"), || None);
    let (quality, trailer) = check(&sample()).unwrap();
    assert_eq!(
        (trailer.tmdb, trailer.year, trailer.poster.as_deref()),
        (Some(2), Some(2024), Some("/film2.jpg"))
    );
    let Media::Public { audio, headers, .. } = trailer.media else {
        panic!()
    };
    assert_eq!(headers, [("user-agent".into(), "Player".into())]);
    assert!(audio.is_none());
    assert_eq!(quality, (3, 720));
    for (key, value) in [
        ("description", json!("Auslan version")),
        ("title", json!("Wrong film | Official Trailer")),
        ("format_note", json!("English (Audio Description)")),
        ("width", json!(440)),
        ("language", json!("it")),
        ("acodec", json!("none")),
        (
            "url",
            json!("https://rr1.googlevideo.com.invalid/videoplayback"),
        ),
        ("url", json!("http://rr1.googlevideo.com/videoplayback")),
        (
            "url",
            json!("https://token@rr1.googlevideo.com/videoplayback"),
        ),
        ("id", json!("12345678901")),
        ("duration", json!(420)),
        ("upload_date", json!("20240515")),
    ] {
        let mut bad = sample();
        bad[key] = value;
        assert!(check(&bad).is_none(), "{key}");
    }
    let mut later = sample();
    later["upload_date"] = json!("20260511");
    later["title"] = json!("Film 2 – 2024 Original theatrical trailer");
    later["requested_formats"] = json!([
        {"width":1920,"height":1080,"vcodec":"avc1","acodec":"none","url":"https://video.googlevideo.com/videoplayback"},
        {"acodec":"aac","vcodec":"none","url":"https://audio.googlevideo.com/videoplayback"}
    ]);
    let (rank, split) = check(&later).unwrap();
    assert!(rank > quality);
    let Media::Public { audio, .. } = split.media else {
        panic!()
    };
    assert_eq!(
        audio.as_deref(),
        Some("https://audio.googlevideo.com/videoplayback")
    );
    later["channel"] = json!("Unverified");
    later["channel_is_verified"] = json!(false);
    assert!(check(&later).is_none());
}

struct ConcurrentSeerr {
    seerr: Seerr,
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<String>>>,
    peak_movie_inflight: Arc<std::sync::atomic::AtomicUsize>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl ConcurrentSeerr {
    fn start(
        movies: std::collections::HashMap<u64, Value>,
        discover_pages: std::collections::HashMap<u32, Value>,
        movie_delay: impl Fn(u64) -> Duration + Send + Sync + 'static,
    ) -> Self {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            sync::atomic::AtomicUsize,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let inflight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let movies = Arc::new(movies);
        let discover_pages = Arc::new(discover_pages);
        let delay = Arc::new(movie_delay);
        let stop_flag = stop.clone();
        let calls_ref = calls.clone();
        let inflight_ref = inflight.clone();
        let peak_ref = peak.clone();
        let worker = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            while !stop_flag.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let movies = movies.clone();
                let discover_pages = discover_pages.clone();
                let calls = calls_ref.clone();
                let inflight = inflight_ref.clone();
                let peak = peak_ref.clone();
                let delay = delay.clone();
                handlers.push(std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let mut reader = BufReader::new(&mut stream);
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        match reader.read_line(&mut head) {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {}
                        }
                    }
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    let mut body = vec![0; length];
                    if length > 0 && reader.read_exact(&mut body).is_err() {
                        return;
                    }
                    drop(reader);
                    let first_line = head.lines().next().unwrap_or_default().to_owned();
                    calls.lock().unwrap().push(first_line.clone());
                    let target = first_line.split_whitespace().nth(1).unwrap_or_default();
                    let (code, extra_headers, payload) = match target {
                        "/seerr/api/v1/settings/public" => (200, "", json!({"initialized": true})),
                        "/seerr/api/v1/auth/jellyfin" => (
                            200,
                            "Set-Cookie: connect.sid=disposable; HttpOnly\r\n",
                            json!({"id": 1}),
                        ),
                        "/seerr/api/v1/auth/me" => (200, "", json!({"id": 1})),
                        path if path.starts_with("/seerr/api/v1/movie/") => {
                            let id = path
                                .trim_start_matches("/seerr/api/v1/movie/")
                                .parse::<u64>()
                                .unwrap_or(0);
                            let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
                            peak.fetch_max(now, Ordering::SeqCst);
                            let wait = delay(id);
                            if !wait.is_zero() {
                                std::thread::sleep(wait);
                            }
                            inflight.fetch_sub(1, Ordering::SeqCst);
                            match movies.get(&id) {
                                Some(movie) => (200, "", movie.clone()),
                                None => (404, "", json!({"message": "not found"})),
                            }
                        }
                        path if path.starts_with("/seerr/api/v1/discover/movies?") => {
                            let page = path
                                .split_once('?')
                                .and_then(|(_, q)| {
                                    q.split('&').find_map(|kv| {
                                        kv.strip_prefix("page=")
                                            .and_then(|v| v.parse::<u32>().ok())
                                    })
                                })
                                .unwrap_or(1);
                            match discover_pages.get(&page) {
                                Some(reply) => (200, "", reply.clone()),
                                None => (404, "", json!({"message": "no page"})),
                            }
                        }
                        _ => (404, "", json!({"message": "unknown"})),
                    };
                    let data = payload.to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {code} Mock\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{data}",
                        data.len()
                    );
                    let _ = stream.flush();
                }));
            }
            for handle in handlers {
                let _ = handle.join();
            }
        });
        let address = format!("http://{addr}/seerr");
        let seerr = Seerr::login(&address, "test", "test", false).unwrap();
        Self {
            seerr,
            addr,
            stop,
            calls,
            peak_movie_inflight: peak,
            worker: Some(worker),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn movie_calls(&self) -> Vec<u64> {
        self.calls()
            .into_iter()
            .filter_map(|line| {
                let path = line.split_whitespace().nth(1)?;
                path.strip_prefix("/seerr/api/v1/movie/")?.parse().ok()
            })
            .collect()
    }

    fn peak_movie_inflight(&self) -> usize {
        self.peak_movie_inflight.load(Ordering::SeqCst)
    }
}

impl Drop for ConcurrentSeerr {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn only_regional_candidates_reach_the_resolver() {
    use std::collections::HashMap;
    RECENT.lock().unwrap().push_front((1, vec![3]));
    let mock = ConcurrentSeerr::start(
        HashMap::from([
            (1, meta(1, "2024-02-15")),
            (2, meta(2, "2024-03-31")),
            (3, meta(3, "2024-01-14")),
        ]),
        HashMap::from([(
            1,
            json!({"results":[{"id":1,"title":"Feature"},{"id":2,"title":"Film 2"},{"id":3,"title":"Already screened"}]}),
        )]),
        |_| Duration::ZERO,
    );
    let cancel = AtomicBool::new(false);
    let mut result = vec![];
    select(
        &mock.seerr,
        1,
        "AU",
        3,
        None,
        &cancel,
        |screen, film| selection::resolve(&sample(), film, &film.cuts[0], screen.opening, || None),
        &mut |clip| result.push(clip),
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].title, "Film 2");
    let calls = mock.calls();
    let discover = calls
        .iter()
        .find(|line| line.contains("/discover/movies?"))
        .unwrap();
    assert!(discover.contains("primaryReleaseDateGte=2023-12-17"));
    assert!(discover.contains("primaryReleaseDateLte=2024-06-14"));
    let mut movie_ids = mock.movie_calls();
    movie_ids.sort();
    assert_eq!(movie_ids, [1, 2, 3]);
    let movie = Movie::parse(
        &json!({"Name":"Feature","Id":"demo","ProviderIds":{"Tmdb":"1"}}),
        "test",
    )
    .unwrap();
    let sources = Sources::empty();
    programme(
        &mock.seerr,
        &movie,
        "AU",
        0,
        &cancel,
        &sources,
        &mut |_| panic!(),
    )
    .unwrap();
    cancel.store(true, Ordering::Relaxed);
    programme(
        &mock.seerr,
        &movie,
        "AU",
        8,
        &cancel,
        &sources,
        &mut |_| panic!(),
    )
    .unwrap();
}

#[test]
fn fresh_films_precede_repeats_even_with_a_small_pool() {
    let mut ids = [1, 2, 3, 4, 5];
    rotate(&mut ids, &[1, 3, 5], None);
    assert!(ids[..2].iter().all(|id| [2, 4].contains(id)));
    ids.sort();
    assert_eq!(ids, [1, 2, 3, 4, 5]);
}

#[test]
fn verification_on_one_candidate_still_plays_the_next_trailer() {
    use std::collections::HashMap;
    // Mark 42 as recently played so 41 is ordered before 42.
    RECENT.lock().unwrap().push_front((40, vec![42]));
    let mock = ConcurrentSeerr::start(
        HashMap::from([
            (40, meta(40, "2024-02-15")),
            (41, meta(41, "2024-03-10")),
            (42, meta(42, "2024-03-14")),
        ]),
        HashMap::from([(
            1,
            json!({"results":[{"id":41,"title":"First"},{"id":42,"title":"Next"}]}),
        )]),
        |_| Duration::ZERO,
    );
    let mut clips = vec![];
    select(
        &mock.seerr,
        40,
        "AU",
        1,
        None,
        &AtomicBool::new(false),
        |screen, film| {
            if !screen.verification_required.swap(true, Ordering::Relaxed) {
                assert_eq!(film.tmdb, 41);
                return None;
            }
            assert_eq!(film.tmdb, 42);
            assert!(film.cuts.is_empty(), "shared upload must stay deduplicated");
            assert!(!screen.stopped());
            Some(((2, 0), Trailer::fixture(&film.title)))
        },
        &mut |clip| clips.push(clip),
    )
    .unwrap();
    assert_eq!(clips[0].title, "Film 42");
    assert_eq!(mock.calls().len(), 7);
}

#[test]
fn vimeo_precedes_youtube_and_local_files_do_not_require_a_remote_cdn() {
    let job = Screening {
        verification_required: Arc::default(),
        region: "AU",
        opening: day("20240215"),
        until: day("20240615"),
        deadline: Deadline::after(Duration::from_secs(5)),
        cancel: &AtomicBool::new(false),
    };
    let mut raw = meta(2, "2024-02-29");
    let items = raw["relatedVideos"].as_array_mut().unwrap();
    for key in ["12/34", "https://host/clip", "12345678"] {
        items.push(json!({"site":"Vimeo","type":"Trailer","name":"Trailer","key":key}));
    }
    let film = job.candidate(&raw).unwrap();
    assert_eq!(film.cuts.len(), 2);
    let cut = &film.cuts[0];
    assert!(cut.site == Site::Vimeo);
    let mut data = sample();
    data["id"] = json!("12345678");
    data["url"] = json!("https://vod.vimeocdn.com/clip.mp4");
    data["http_headers"] = json!({
        "User-Agent":"Player","Accept":"*/*","Referer":"https://vimeo.com/",
        "Authorization":"private", "Cookie":"private", "X-Emby-Token":"private",
        "Origin":"invalid\r\nX-Leak: private"
    });
    let resolve = |data: &Value, local| selection::resolve(data, &film, cut, job.opening, || local);
    let (_, video) = resolve(&data, None).unwrap();
    let Media::Public { headers, .. } = video.media else {
        panic!()
    };
    assert_eq!(headers.len(), 3);
    assert!(headers.iter().all(|(_, value)| !value.contains("private")));
    data["url"] = json!("https://untrusted.invalid/clip.mp4");
    assert!(resolve(&data, None).is_none());
    let files = Media::Files {
        video: "local.mp4".into(),
        audio: None,
    };
    assert!(resolve(&data, Some(files.clone())).is_some());
    data["title"] = json!("Wrong movie trailer");
    assert!(resolve(&data, Some(files)).is_none());
}

#[test]
fn blocked_youtube_allows_late_alternatives_without_expanding_normal_budget() {
    use std::collections::HashMap;
    for blocked in [false, true] {
        let mut movies = HashMap::new();
        for id in 1..=6u64 {
            let mut info = meta(id, "2024-03-14");
            info["relatedVideos"][0]["key"] = json!(format!("{id:011}"));
            movies.insert(id, info);
        }
        let mock = ConcurrentSeerr::start(movies, HashMap::new(), |_| Duration::ZERO);
        let attempts = if blocked { 5 } else { 4 };
        let screen = Screening {
            verification_required: Arc::default(),
            opening: day("2024-02-01"),
            until: day("2024-06-01"),
            region: "AU",
            deadline: Deadline::after(Duration::from_secs(10)),
            cancel: &AtomicBool::new(false),
        };
        let (results, tried) = fill(
            &mock.seerr,
            &screen,
            1..=6,
            1,
            false,
            |screen, film| {
                if film.tmdb == 1 && blocked {
                    screen.verification_required.store(true, Ordering::Release);
                }
                assert_eq!(
                    screen.verification_required.load(Ordering::Acquire),
                    blocked
                );
                (film.tmdb == 5).then(|| ((3, 0), Trailer::fixture(&film.title)))
            },
            &mut |_| {},
        );
        assert_eq!(tried, attempts as usize);
        assert_eq!(results, if blocked { vec![5] } else { vec![] });
    }
}

#[test]
fn select_scans_multiple_discover_pages_to_fill_requested_trailer_count() {
    use std::collections::HashMap;
    RECENT.lock().unwrap().push_front((100, vec![102, 104]));
    let mut movies = HashMap::from([(100, meta(100, "2024-02-15"))]);
    let mut discover_pages = HashMap::new();
    let pages: &[(u32, &[u64])] = &[(1, &[101, 102]), (2, &[103, 104]), (3, &[105])];
    for &(page_num, ids) in pages {
        let items: Vec<_> = ids
            .iter()
            .map(|id| json!({"id": id, "title": format!("Film {id}")}))
            .collect();
        discover_pages.insert(
            page_num,
            json!({"page": page_num, "totalPages": 3, "results": items}),
        );
        for &id in ids {
            let mut info = meta(id, "2024-03-20");
            info["relatedVideos"][0]["key"] = json!(format!("{id:011}"));
            movies.insert(id, info);
        }
    }
    let mock = ConcurrentSeerr::start(movies, discover_pages, |_| Duration::ZERO);
    let mut clips = vec![];
    select(
        &mock.seerr,
        100,
        "AU",
        5,
        None,
        &AtomicBool::new(false),
        |_screen, film| Some(((3, 1080), Trailer::fixture(&film.title))),
        &mut |clip| clips.push(clip),
    )
    .unwrap();
    assert_eq!(clips.len(), 5);
    assert_eq!(
        clips.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
        ["Film 101", "Film 102", "Film 103", "Film 104", "Film 105"]
    );
    let discover_calls: Vec<_> = mock
        .calls()
        .into_iter()
        .filter(|req| req.contains("/discover/movies?"))
        .collect();
    assert_eq!(discover_calls.len(), 3);
}

#[test]
fn movie_trailer_cancels_cleanly_and_rejects_blank_title() {
    let sources = Sources::empty();
    let cancel = AtomicBool::new(true);
    let mut emitted = 0;
    movie_trailer(
        None,
        Some(603),
        "The Matrix",
        Some(1999),
        "AU",
        &cancel,
        &sources,
        &mut |_| emitted += 1,
    )
    .unwrap();
    assert_eq!(emitted, 0);

    let active = AtomicBool::new(false);
    let err = movie_trailer(
        None,
        None,
        "   ",
        None,
        "AU",
        &active,
        &sources,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(err.contains("No trailer details"));
}

fn festival(feature: u64, films: std::ops::RangeInclusive<u64>) -> reel::tests::MockSeerr {
    use reel::tests::{MockSeerr, movie_meta};
    let mut movies = std::collections::HashMap::from([(
        feature,
        movie_meta(feature, "2024-02-15", "2024-02-15", "Official Trailer"),
    )]);
    for id in films {
        movies.insert(
            id,
            movie_meta(id, "2024-03-20", "2024-03-20", "Official Trailer"),
        );
    }
    MockSeerr::start(movies)
}

fn clip(film: &Film) -> Option<((u8, u64), Trailer)> {
    let media = Trailer::fixture("").media;
    Some(((3, 1080), film.trailer(media)))
}

#[test]
fn seeded_programmes_match_and_ignore_personal_history() {
    let mock = festival(900, 901..=912);
    let run = |seed, offset: u64| {
        let mut ids = vec![];
        select(
            &mock.seerr,
            900,
            "AU",
            5,
            Some(seed),
            &AtomicBool::new(false),
            // Finish in a different order for each viewer.
            |_, film| {
                std::thread::sleep(Duration::from_millis((film.tmdb * offset) % 13));
                clip(film)
            },
            &mut |clip| {
                assert_eq!(clip.year, Some(2024));
                ids.push(clip.tmdb.unwrap());
            },
        )
        .unwrap();
        ids
    };
    let history = |ids: Vec<u64>| {
        let mut recent = RECENT.lock().unwrap();
        recent.retain(|(feature, _)| *feature != 900);
        recent.push_back((900, ids));
    };
    let first = run(7, 5);
    assert_eq!(first.len(), 5);
    assert!(!RECENT.lock().unwrap().iter().any(|(id, _)| *id == 900));
    history(first.clone());
    assert_eq!(run(7, 11), first);
    let (_, kept) = RECENT
        .lock()
        .unwrap()
        .iter()
        .find(|(id, _)| *id == 900)
        .cloned()
        .unwrap();
    assert_eq!(kept, first);
    assert_ne!(run(8, 5), first);
}

#[test]
fn seeded_order_is_fixed_across_versions_and_input_order() {
    // SplitMix64 published reference: the first output for seed zero.
    assert_eq!(shuffle_key(0, 1), 0xe220_a839_7b1d_cdaf);
    let mut a = [1, 2, 3, 4, 5, 6];
    let mut b = [6, 4, 2, 5, 3, 1];
    rotate(&mut a, &[1, 2], Some(42));
    rotate(&mut b, &[5], Some(42));
    assert_eq!(a, b);
    rotate(&mut b, &[], Some(43));
    assert_ne!(a, b);
}

#[test]
fn clips_resolve_in_parallel_but_play_in_candidate_order() {
    use std::sync::atomic::AtomicUsize;
    let mock = festival(920, 921..=930);
    let screen = Screening {
        verification_required: Arc::default(),
        region: "AU",
        opening: day("2024-02-15"),
        until: day("2024-06-14"),
        deadline: Deadline::after(Duration::from_secs(20)),
        cancel: &AtomicBool::new(false),
    };
    let (running, peak, second) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicBool::new(false),
    );
    let mut order = vec![];
    let (results, tried) = fill(
        &mock.seerr,
        &screen,
        921..=930,
        5,
        false,
        |screen, film| {
            peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            // The first cannot finish until the second already has.
            while film.tmdb == 921 && !second.load(Ordering::SeqCst) {
                assert!(!screen.stopped(), "the second film never started");
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(20));
            running.fetch_sub(1, Ordering::SeqCst);
            second.fetch_or(film.tmdb == 922, Ordering::SeqCst);
            (film.tmdb != 923).then(|| clip(film)).flatten()
        },
        &mut |clip| order.push(clip.tmdb.unwrap()),
    );
    assert_eq!(order, [921, 922, 924, 925, 926]);
    assert_eq!(results, order);
    // Nothing beyond the requested trailers is downloaded.
    assert_eq!(tried, 6);
    assert!((2..=MAX_WORKERS).contains(&peak.load(Ordering::SeqCst)));
}

#[test]
fn cancelling_stops_every_worker_and_emits_nothing_more() {
    use std::sync::atomic::AtomicUsize;
    let mock = festival(940, 941..=950);
    let cancel = AtomicBool::new(false);
    let (started, stopped) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let begun = Instant::now();
    select(
        &mock.seerr,
        940,
        "AU",
        8,
        Some(1),
        &cancel,
        |screen, film| {
            if started.fetch_add(1, Ordering::SeqCst) + 1 == MAX_WORKERS {
                screen.cancel.store(true, Ordering::Release);
            }
            while !screen.stopped() {
                std::thread::sleep(Duration::from_millis(2));
            }
            stopped.fetch_add(1, Ordering::SeqCst);
            clip(film)
        },
        &mut |_| panic!("emitted after cancellation"),
    )
    .unwrap();
    assert_eq!(started.load(Ordering::SeqCst), MAX_WORKERS);
    assert_eq!(stopped.load(Ordering::SeqCst), MAX_WORKERS);
    assert!(begun.elapsed() < Duration::from_secs(10));
}

#[test]
fn fill_fetches_candidate_metadata_in_bounded_parallel_batches_preserving_order() {
    use std::collections::HashMap;
    // 20 candidates across 3 batches (8, 8, 4).
    // Batch 1 (1..=8): only 2, 5, 8 are valid regional matches (5 misses).
    // Batch 2 (9..=16): 10 and 12 are valid matches.
    // Batch 3 (17..=20): valid matches that must NEVER be fetched once count=4 is met.
    let valid: HashSet<u64> = [2, 5, 8, 10, 12, 17, 18, 19, 20].into_iter().collect();
    let mut movies = HashMap::new();
    for id in 1..=20u64 {
        let date = if valid.contains(&id) {
            "2024-03-20"
        } else {
            "2024-01-10"
        };
        let mut info = meta(id, date);
        info["relatedVideos"][0]["key"] = json!(format!("bat_{id:07}"));
        movies.insert(id, info);
    }
    // Reverse latency within each batch so later IDs finish first, proving
    // candidate order is preserved regardless of response completion order.
    let mock = ConcurrentSeerr::start(movies, HashMap::new(), |id| {
        let pos = (id - 1) % (META_BATCH_SIZE as u64);
        Duration::from_millis(((META_BATCH_SIZE as u64) - pos) * 15)
    });
    let screen = Screening {
        verification_required: Arc::default(),
        region: "AU",
        opening: day("2024-02-15"),
        until: day("2024-06-14"),
        deadline: Deadline::after(Duration::from_secs(20)),
        cancel: &AtomicBool::new(false),
    };
    let mut emitted = Vec::new();
    let (results, tried) = fill(
        &mock.seerr,
        &screen,
        1..=20,
        4,
        false,
        |_screen, film| clip(film),
        &mut |clip| emitted.push(clip.tmdb.unwrap()),
    );
    assert_eq!(emitted, [2, 5, 8, 10]);
    assert_eq!(results, emitted);
    assert_eq!(tried, 4);
    let peak = mock.peak_movie_inflight();
    assert!(
        (2..=META_BATCH_SIZE).contains(&peak),
        "expected bounded parallel metadata fetches in 2..={META_BATCH_SIZE}, got peak {peak}"
    );
    let fetched = mock.movie_calls();
    assert_eq!(
        fetched.len(),
        META_BATCH_SIZE * 2,
        "third batch must not be fetched after count is reached"
    );
    assert!(fetched.iter().all(|&id| id <= 16));
}

#[test]
fn discovery_index_skips_unowned_local_trailers_uses_direct_item_id_and_falls_back_on_failure() {
    use crate::jellyfin::DiscoveryIndex;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn mock_jellyfin(replies: Vec<(u16, Value)>) -> (Server, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}/base", listener.local_addr().unwrap());
        let mut all = vec![
            (
                200,
                json!({"User":{"Id":"me","Name":"Alex"}, "ServerId":"srv", "AccessToken":"tok"}),
            ),
            (200, json!({"Id":"srv", "ServerName":"Home"})),
        ];
        all.extend(replies);
        let worker = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for (code, body) in all {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).unwrap(), 0);
                }
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap_or(0))
                    })
                    .unwrap_or(0);
                let mut req_body = vec![0; length];
                if length > 0 {
                    use std::io::Read;
                    reader.read_exact(&mut req_body).unwrap();
                }
                drop(reader);
                let first = head.lines().next().unwrap_or_default().to_owned();
                paths.push(first);
                let data = body.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                    data.len()
                );
            }
            paths
        });
        let server = Server::login(&addr, "Alex", "pw").unwrap();
        (server, worker)
    }

    // 1. Ready index: unowned film makes 0 HTTP calls; owned film goes straight to /LocalTrailers (1 call, skipping /Items search).
    let (server, worker) = mock_jellyfin(vec![
        (
            200,
            json!({
                "TotalRecordCount": 1,
                "Items": [{"Id": "owned-id", "Type": "Movie", "ProviderIds": {"Tmdb": "42"}}]
            }),
        ),
        (
            200,
            json!([{"Id": "clip-42", "Type": "Trailer", "Name": "Official Trailer"}]),
        ),
    ]);
    let index = Arc::new(DiscoveryIndex::default());
    server.warm_discovery_index(&index).unwrap();

    // Unowned film (tmdb 999) and tmdb 0 both skip HTTP calls completely.
    assert!(
        server
            .local_trailer_indexed(Some(&index), 999, "Missing")
            .is_none()
    );
    assert!(
        server
            .local_trailer_indexed(Some(&index), 0, "Zero")
            .is_none()
    );

    // Owned film (tmdb 42) skips /Items search and calls /Users/me/Items/owned-id/LocalTrailers directly.
    let clip = server
        .local_trailer_indexed(Some(&index), 42, "Owned Film")
        .unwrap();
    assert!(clip.url.ends_with("/Videos/clip-42/stream?Static=true"));

    let paths = worker.join().unwrap();
    // 2 login calls + 1 discovery_ids call + 1 direct LocalTrailers call (0 search calls).
    assert_eq!(paths.len(), 4);
    assert!(paths[3].starts_with("GET /base/Users/me/Items/owned-id/LocalTrailers "));

    // 2. Failed index safely falls back to local_trailer(tmdb, title).
    let (server, worker) = mock_jellyfin(vec![
        (500, json!({})),
        (
            200,
            json!({"Items": [{"Id": "fallback-id", "Type": "Movie", "ProviderIds": {"Tmdb": "77"}}]}),
        ),
        (
            200,
            json!([{"Id": "clip-77", "Type": "Trailer", "Name": "Official Trailer"}]),
        ),
    ]);
    let failed_index = Arc::new(DiscoveryIndex::default());
    assert!(server.warm_discovery_index(&failed_index).is_err());
    let clip = server
        .local_trailer_indexed(Some(&failed_index), 77, "Fallback Film")
        .unwrap();
    assert!(clip.url.ends_with("/Videos/clip-77/stream?Static=true"));
    let paths = worker.join().unwrap();
    assert_eq!(paths.len(), 5);
    assert!(paths[4].starts_with("GET /base/Users/me/Items/fallback-id/LocalTrailers "));

    // 3. Pending index in Sources::warm_pending_indexes warms once and eliminates per-film /Items searches.
    let (server, worker) = mock_jellyfin(vec![
        (
            200,
            json!({
                "TotalRecordCount": 1,
                "Items": [{"Id": "m-55", "Type": "Movie", "ProviderIds": {"Tmdb": "55"}}]
            }),
        ),
        (
            200,
            json!([{"Id": "clip-55", "Type": "Trailer", "Name": "Official Trailer"}]),
        ),
    ]);
    let pending_index = Arc::new(DiscoveryIndex::default());
    let sources = Sources::new(
        vec![(server, Some(pending_index.clone()))],
        Diagnostics::default(),
    );
    let cancel = AtomicBool::new(false);
    sources.warm_pending_indexes(&cancel);
    sources.warm_pending_indexes(&cancel); // Once: second call is a no-op.
    assert_eq!(
        pending_index.movie_id_if_ready(55),
        Some(Some("m-55".into()))
    );
    assert_eq!(pending_index.movie_id_if_ready(888), Some(None));
    let screen = Screening {
        verification_required: Arc::default(),
        region: "AU",
        opening: day("2024-02-15"),
        until: day("2024-06-14"),
        deadline: Deadline::after(Duration::from_secs(10)),
        cancel: &cancel,
    };
    let film = Film {
        tmdb: 55,
        title: "Owned".into(),
        release: day("2024-03-01"),
        poster: None,
        cuts: vec![],
    };
    let (_, resolved) = resolver::resolve(&sources, &screen, &film, false).unwrap();
    assert!(
        matches!(resolved.media, Media::Jellyfin(ref s) if s.url.ends_with("/Videos/clip-55/stream?Static=true"))
    );
    let paths = worker.join().unwrap();
    assert_eq!(paths.len(), 4);
}
