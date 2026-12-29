//! Standalone period trailer reel for movies from an exact theatrical release year.
//! Shares the pre-show source order and progressive queue.
use super::{
    CLIP_TIMEOUT, Cut, Day, Film, MAX_CLIPS, Screening, Seerr, Sources, Trailer, resolver,
};
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

// Retain only the last reel's public TMDB IDs per year in this process so
// repeated reels favour fresh films and avoid a fixed first trailer.
static RECENT: Mutex<VecDeque<(u32, Vec<u64>)>> = Mutex::new(VecDeque::new());

/// Blocking. Builds a standalone period trailer reel from filtered Discovery movie
/// TMDB IDs matching an exact regional theatrical release year.
#[allow(clippy::too_many_arguments)]
pub(crate) fn year_reel(
    client: &Seerr,
    year: u32,
    ids: &[u64],
    region: &str,
    count: usize,
    cancel: &AtomicBool,
    sources: &Sources,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    select_reel(
        client,
        year,
        ids,
        region,
        count.min(MAX_CLIPS),
        Instant::now() + CLIP_TIMEOUT,
        cancel,
        |screening, film| resolver::prefetch(sources, screening, film, true),
        emit,
    )
}

fn supported_region(region: &str) -> bool {
    matches!(region, "AU" | "US" | "GB" | "CA" | "NZ")
}

fn year_window(year: u32) -> Result<(Day, Day), String> {
    if !(1880..=9998).contains(&year) {
        return Err("Choose a valid release year for the trailer reel.".into());
    }
    let start = Day::parse(&format!("{year:04}-01-01"))
        .ok_or("Choose a valid release year for the trailer reel.")?;
    let until = Day::parse(&format!("{year:04}-12-31"))
        .ok_or("Choose a valid release year for the trailer reel.")?;
    Ok((start.offset(-1), until))
}

fn unique_ids(ids: &[u64]) -> Vec<u64> {
    let mut seen = HashSet::with_capacity(ids.len());
    ids.iter()
        .copied()
        .filter(|&id| id > 0 && seen.insert(id))
        .collect()
}

fn order_pool(ids: &mut [u64], previous: &[u64]) {
    let last_first = previous.first().copied();
    ids.sort_by_cached_key(|id| {
        (
            previous.contains(id),
            last_first == Some(*id),
            uuid::Uuid::new_v4(),
        )
    });
}

fn is_tv(raw: &Value) -> bool {
    let non_movie = |field: &Value| {
        field
            .as_str()
            .is_some_and(|kind| !kind.is_empty() && !kind.eq_ignore_ascii_case("movie"))
    };
    non_movie(&raw["mediaType"])
        || non_movie(&raw["mediaInfo"]["mediaType"])
        || raw["firstAirDate"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        || raw["numberOfSeasons"].as_u64().is_some()
        || raw["seasons"].as_array().is_some_and(|s| !s.is_empty())
        || raw["episodeRunTime"]
            .as_array()
            .is_some_and(|e| !e.is_empty())
}

fn words(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_word(haystack: &str, needle: &str) -> bool {
    haystack.split_whitespace().any(|w| w == needle)
}

pub(super) fn reissue_cut(name: &str, film_title: &str, release_year: i32) -> bool {
    let label = words(name);
    let title = words(film_title);
    let has_phrase = |phrase: &str| label.contains(phrase) && !title.contains(phrase);
    let has_token = |token: &str| has_word(&label, token) && !has_word(&title, token);
    let explicit_original =
        label.contains("original theatrical trailer") || label.contains("original trailer");

    let always_reissue = [
        "back in cinemas",
        "back in theaters",
        "back in theatres",
        "returns to cinemas",
        "returns to theaters",
        "returns to theatres",
        "returning to cinemas",
        "returning to theaters",
        "returning to theatres",
        "return to cinemas",
        "return to theaters",
        "return to theatres",
        "in cinemas again",
        "in theaters again",
        "in theatres again",
        "4k restoration",
        "4k uhd",
        "blu ray",
        "fathom events",
        "big screen classics",
        "home video",
        "own it on",
        "now on digital",
        "available on digital",
        "director s cut",
        "directors cut",
        "extended cut",
        "special edition",
        "collector s edition",
        "collectors edition",
        "criterion collection",
    ]
    .iter()
    .any(|phrase| has_phrase(phrase))
        || ["bluray", "dvd", "uhd"]
            .iter()
            .any(|token| has_token(token));

    if always_reissue {
        return true;
    }

    if !explicit_original
        && [
            "restoration",
            "restored",
            "remaster",
            "remastered",
            "criterion",
        ]
        .iter()
        .any(|token| has_token(token))
    {
        return true;
    }

    label.split_whitespace().any(|token| {
        token.len() == 4
            && token.bytes().all(|b| b.is_ascii_digit())
            && !has_word(&title, token)
            && token
                .parse::<i32>()
                .is_ok_and(|y| y >= release_year + 2 && y <= 2100)
    })
}

pub(super) fn cut_rank(cut: &Cut, year_token: &str) -> (bool, bool, bool, bool, bool, u64) {
    let label = words(&cut.name);
    let original =
        label.contains("original theatrical trailer") || label.contains("original trailer");
    let theatrical = has_word(&label, "theatrical");
    let dated = has_word(&label, year_token);
    let official = has_word(&label, "official");
    (
        original,
        theatrical && dated,
        theatrical,
        dated,
        official,
        cut.advertised_height,
    )
}

pub(super) fn candidate(screening: &Screening<'_>, raw: &Value) -> Option<Film> {
    if is_tv(raw) {
        return None;
    }
    screening.film(raw, true)
}

#[allow(clippy::too_many_arguments)]
fn select_reel(
    client: &Seerr,
    year: u32,
    ids: &[u64],
    region: &str,
    count: usize,
    deadline: Instant,
    cancel: &AtomicBool,
    resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)> + Sync,
    emit: &mut dyn FnMut(Trailer),
) -> Result<(), String> {
    let count = count.min(MAX_CLIPS);
    if count == 0 || cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let (opening, until) = year_window(year)?;
    if !supported_region(region) {
        return Err("Select a supported cinema region for the trailer reel.".into());
    }
    let mut pool = unique_ids(ids);
    if pool.is_empty() {
        return Err(format!(
            "No matching {year} movies are available for a trailer reel."
        ));
    }
    let screening = Screening {
        verification_required: Arc::default(),
        region,
        opening,
        until,
        deadline: deadline.into(),
        cancel,
    };
    if screening.stopped() {
        return if cancel.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(format!(
                "No suitable {year} theatrical trailers were available."
            ))
        };
    }
    let previous = RECENT
        .lock()
        .ok()
        .and_then(|history| {
            history
                .iter()
                .find(|(y, _)| *y == year)
                .map(|(_, ids)| ids.clone())
        })
        .unwrap_or_default();
    order_pool(&mut pool, &previous);
    let max_lookups = (count * 4).clamp(16, 32);
    let (results, tried) = super::fill(
        client,
        &screening,
        pool.into_iter().take(max_lookups),
        count,
        true,
        resolve,
        emit,
    );
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    if results.is_empty() {
        return Err(if screening.verification_required.load(Ordering::Relaxed) {
            "YouTube asked for sign-in verification. Couldn’t load the trailer reel.".into()
        } else if tried == 0 {
            format!("No suitable {year} theatrical trailers were found for this region.")
        } else {
            format!("No suitable {year} theatrical trailers were available.")
        });
    }
    if let Ok(mut history) = RECENT.lock() {
        history.retain(|(y, _)| *y != year);
        while history.len() >= 64 {
            history.pop_front();
        }
        history.push_back((year, results));
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::trailers::{Deadline, selection};
    use std::time::Duration;

    #[allow(clippy::too_many_arguments)]
    fn select_reel(
        client: &Seerr,
        year: u32,
        ids: &[u64],
        region: &str,
        count: usize,
        deadline: Instant,
        cancel: &AtomicBool,
        resolve: impl Fn(&Screening<'_>, &Film) -> Option<((u8, u64), Trailer)> + Sync,
    ) -> Result<Vec<Trailer>, String> {
        let mut clips = Vec::new();
        super::select_reel(
            client,
            year,
            ids,
            region,
            count,
            deadline,
            cancel,
            resolve,
            &mut |clip| clips.push(clip),
        )?;
        Ok(clips)
    }
    use serde_json::json;
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        sync::Arc,
        thread,
    };

    /// Routes by path. Discovery lists every film, in ID order.
    pub(in crate::trailers) struct MockSeerr {
        pub(in crate::trailers) seerr: Seerr,
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        movie_calls: Arc<Mutex<Vec<u64>>>,
        worker: Option<thread::JoinHandle<()>>,
    }

    impl MockSeerr {
        pub(in crate::trailers) fn start(movies: HashMap<u64, Value>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let movie_calls = Arc::new(Mutex::new(Vec::new()));
            let stop_flag = stop.clone();
            let calls = movie_calls.clone();
            let worker = thread::spawn(move || {
                while !stop_flag.load(Ordering::Acquire) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    if stop_flag.load(Ordering::Acquire) {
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
                        continue;
                    }
                    drop(reader);
                    let target = head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or_default();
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
                            calls.lock().unwrap().push(id);
                            match movies.get(&id) {
                                Some(movie) => (200, "", movie.clone()),
                                None => (404, "", json!({"message": "not found"})),
                            }
                        }
                        path if path.starts_with("/seerr/api/v1/discover/movies?") => {
                            let mut ids: Vec<_> = movies.keys().collect();
                            ids.sort();
                            let items: Vec<_> = ids
                                .iter()
                                .map(|id| json!({"id": id, "title": format!("Film {id}")}))
                                .collect();
                            (
                                200,
                                "",
                                json!({"page": 1, "totalPages": 1, "results": items}),
                            )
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
                }
            });
            let address = format!("http://{addr}/seerr");
            let seerr = Seerr::login(&address, "test", "test", false).unwrap();
            Self {
                seerr,
                addr,
                stop,
                movie_calls,
                worker: Some(worker),
            }
        }

        fn movie_calls(&self) -> Vec<u64> {
            self.movie_calls.lock().unwrap().clone()
        }
    }

    impl Drop for MockSeerr {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect(self.addr);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn key_for(id: u64) -> String {
        format!("vid_{id:07}")
    }

    pub(in crate::trailers) fn movie_meta(
        id: u64,
        release_date: &str,
        regional_date: &str,
        cut_name: &str,
    ) -> Value {
        json!({
            "id": id,
            "title": format!("Film {id}"),
            "releaseDate": release_date,
            "releases": {
                "results": [
                    {
                        "iso_3166_1": "AU",
                        "release_dates": [
                            {"release_date": regional_date, "type": 3}
                        ]
                    }
                ]
            },
            "relatedVideos": [
                {
                    "site": "YouTube",
                    "type": "Trailer",
                    "name": cut_name,
                    "key": key_for(id),
                    "size": 1080
                }
            ]
        })
    }

    fn yt_payload(
        key: &str,
        title: &str,
        upload_date: &str,
        channel: &str,
        verified: bool,
    ) -> Value {
        json!({
            "id": key,
            "title": title,
            "upload_date": upload_date,
            "duration": 135,
            "channel": channel,
            "channel_is_verified": verified,
            "http_headers": {"User-Agent": "Player"},
            "width": 1280,
            "height": 720,
            "language": "en",
            "vcodec": "avc1",
            "acodec": "mp4a",
            "url": format!("https://rr1.googlevideo.com/videoplayback?id={key}")
        })
    }

    fn assert_reel_only_error(msg: &str) {
        let low = msg.to_ascii_lowercase();
        assert!(!low.contains("starting the film"), "unexpected copy: {msg}");
        assert!(
            !low.contains("starting the feature"),
            "unexpected copy: {msg}"
        );
        assert!(!low.contains("skipping trailers"), "unexpected copy: {msg}");
        assert!(!low.contains("screening"), "unexpected copy: {msg}");
    }

    #[test]
    fn year_reel_input_guards_and_reel_only_errors() {
        let mock = MockSeerr::start(HashMap::new());
        let run = |year, ids: &[u64], region: &str, count, cancel: &AtomicBool| {
            let mut clips = vec![];
            super::year_reel(
                &mock.seerr,
                year,
                ids,
                region,
                count,
                cancel,
                &Sources {
                    servers: vec![],
                    diagnostics: Default::default(),
                },
                &mut |clip| clips.push(clip),
            )
            .map(|_| clips)
        };
        let cancel = AtomicBool::new(false);

        assert!(run(1994, &[1, 2], "AU", 0, &cancel).unwrap().is_empty());
        cancel.store(true, Ordering::Relaxed);
        assert!(run(1994, &[1, 2], "AU", 3, &cancel).unwrap().is_empty());
        cancel.store(false, Ordering::Relaxed);

        for bad_year in [0, 1879, 9999] {
            let err = run(bad_year, &[1], "AU", 3, &cancel).err().unwrap();
            assert_reel_only_error(&err);
        }
        for bad_region in ["", "JP", "au"] {
            let err = run(1994, &[1], bad_region, 3, &cancel).err().unwrap();
            assert_reel_only_error(&err);
        }
        for empty in [&[][..], &[0, 0][..]] {
            let err = run(1994, empty, "AU", 3, &cancel).err().unwrap();
            assert_reel_only_error(&err);
        }
        assert!(mock.movie_calls().is_empty());
    }

    #[test]
    fn candidate_rejects_other_years_tv_reissues_and_prefers_original_theatrical_cuts() {
        let (opening, until) = year_window(1994).unwrap();
        let cancel = AtomicBool::new(false);
        let screening = Screening {
            verification_required: Arc::default(),
            region: "AU",
            opening,
            until,
            deadline: Deadline::after(Duration::from_secs(10)),
            cancel: &cancel,
        };

        // Exact year boundaries pass; adjacent years and anniversary re-releases fail.
        assert!(
            candidate(
                &screening,
                &movie_meta(1, "1994-01-01", "1994-01-01", "Official Trailer")
            )
            .is_some()
        );
        assert!(
            candidate(
                &screening,
                &movie_meta(2, "1994-12-31", "1994-12-31", "Official Trailer")
            )
            .is_some()
        );
        assert!(
            candidate(
                &screening,
                &movie_meta(3, "1993-12-31", "1993-12-31", "Official Trailer")
            )
            .is_none()
        );
        assert!(
            candidate(
                &screening,
                &movie_meta(4, "1995-01-01", "1995-01-01", "Official Trailer")
            )
            .is_none()
        );
        assert!(
            candidate(
                &screening,
                &movie_meta(5, "1964-06-01", "1994-06-01", "Official Trailer")
            )
            .is_none()
        );

        // Non-theatrical release types and wrong region are rejected.
        let mut festival_only = movie_meta(6, "1994-05-01", "1994-05-01", "Official Trailer");
        festival_only["releases"]["results"][0]["release_dates"] = json!([{"release_date": "1994-05-01", "type": 1}, {"release_date": "1994-06-01", "type": 4}]);
        assert!(candidate(&screening, &festival_only).is_none());

        // TV payloads are rejected even if they mimic movie dates and titles.
        for (field, value) in [
            ("mediaType", json!("tv")),
            ("firstAirDate", json!("1994-09-22")),
            ("numberOfSeasons", json!(10)),
            ("seasons", json!([{"seasonNumber": 1}])),
            ("episodeRunTime", json!([22])),
        ] {
            let mut tv = movie_meta(7, "1994-09-22", "1994-09-22", "Official Trailer");
            tv[field] = value;
            assert!(candidate(&screening, &tv).is_none(), "tv field {field}");
        }
        let mut tv_info = movie_meta(8, "1994-09-22", "1994-09-22", "Official Trailer");
        tv_info["mediaInfo"] = json!({"mediaType": "tv"});
        assert!(candidate(&screening, &tv_info).is_none());

        // Modern reissue cuts and unwanted variants are dropped before truncation,
        // and original theatrical material ranks ahead of higher-res generic cuts.
        let mut rich = movie_meta(9, "1994-10-14", "1994-11-24", "Official Trailer");
        rich["relatedVideos"] = json!([
            {"site": "YouTube", "type": "Trailer", "name": "4K Restoration Theatrical Trailer", "key": "reissue0001", "size": 2160},
            {"site": "YouTube", "type": "Trailer", "name": "Back in Cinemas 2024 Trailer", "key": "reissue0002", "size": 2160},
            {"site": "YouTube", "type": "Trailer", "name": "30th Anniversary Trailer", "key": "reissue0003", "size": 1080},
            {"site": "YouTube", "type": "Trailer", "name": "Director's Cut Trailer", "key": "reissue0004", "size": 1080},
            {"site": "YouTube", "type": "Trailer", "name": "Official Trailer (2024)", "key": "reissue0005", "size": 1080},
            {"site": "YouTube", "type": "Trailer", "name": "Trailer - ASL", "key": "unwanted001", "size": 1080},
            {"site": "YouTube", "type": "Trailer", "name": "Official Trailer", "key": "generic0001", "size": 1080},
            {"site": "YouTube", "type": "Trailer", "name": "1994 Theatrical Trailer", "key": "dated000001", "size": 720},
            {"site": "YouTube", "type": "Trailer", "name": "Original Theatrical Trailer (HD Remaster)", "key": "orig0000001", "size": 480}
        ]);
        let film = candidate(&screening, &rich).unwrap();
        let keys: Vec<_> = film.cuts.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["orig0000001", "dated000001"]);

        // A future year that is part of the film's own title is not misclassified as a reissue.
        let (o68, u68) = year_window(1968).unwrap();
        let screening_68 = Screening {
            verification_required: Arc::default(),
            region: "AU",
            opening: o68,
            until: u68,
            deadline: Deadline::after(Duration::from_secs(10)),
            cancel: &cancel,
        };
        let mut space = movie_meta(
            10,
            "1968-04-02",
            "1968-08-01",
            "2001: A Space Odyssey - Original Theatrical Trailer",
        );
        space["title"] = json!("2001: A Space Odyssey");
        let film68 = candidate(&screening_68, &space).unwrap();
        assert_eq!(film68.cuts.len(), 1);
    }

    #[test]
    fn newer_uploads_prefer_original_material_and_reject_unverified_or_reissues() {
        let mut movies = HashMap::new();
        movies.insert(
            10,
            movie_meta(
                10,
                "1994-06-24",
                "1994-06-24",
                "Original Theatrical Trailer",
            ),
        );
        movies.insert(
            11,
            movie_meta(
                11,
                "1994-08-12",
                "1994-08-12",
                "Original Theatrical Trailer",
            ),
        );
        movies.insert(12, movie_meta(12, "1994-09-01", "1994-09-01", "Trailer"));
        movies.insert(
            13,
            movie_meta(13, "1994-10-14", "1994-10-14", "Official Trailer"),
        );
        movies.insert(
            14,
            movie_meta(14, "1994-07-10", "1994-07-10", "Original Trailer"),
        );
        movies.insert(
            20,
            movie_meta(20, "2024-07-19", "2024-07-19", "Official Trailer"),
        );
        movies.insert(
            21,
            movie_meta(21, "2024-07-19", "2024-07-19", "Official Trailer"),
        );
        let mock = MockSeerr::start(movies);
        let cancel = AtomicBool::new(false);

        let payloads: HashMap<String, Value> = HashMap::from([
            (
                key_for(10),
                yt_payload(
                    &key_for(10),
                    "Film 10 (1994) Original Theatrical Trailer",
                    "20210510",
                    "Universal Pictures",
                    true,
                ),
            ),
            (
                key_for(11),
                yt_payload(
                    &key_for(11),
                    "Film 11 (1994) Original Theatrical Trailer",
                    "20210510",
                    "Random Fan Channel",
                    false,
                ),
            ),
            (
                key_for(12),
                yt_payload(
                    &key_for(12),
                    "Film 12 (1994) 30th Anniversary Trailer",
                    "20240901",
                    "Universal Pictures",
                    true,
                ),
            ),
            (
                key_for(13),
                yt_payload(
                    &key_for(13),
                    "Film 13 | Official Trailer",
                    "20220301",
                    "Universal Pictures",
                    true,
                ),
            ),
            (
                key_for(14),
                yt_payload(
                    &key_for(14),
                    "Film 14 (1994) Back in Cinemas Trailer",
                    "20240710",
                    "Universal Pictures",
                    true,
                ),
            ),
            (
                key_for(20),
                yt_payload(
                    &key_for(20),
                    "Film 20 | Official Trailer",
                    "20240410",
                    "Universal Pictures",
                    true,
                ),
            ),
            (
                key_for(21),
                yt_payload(
                    &key_for(21),
                    "Film 21 | Official Trailer",
                    "20240410",
                    "Unverified Uploader",
                    false,
                ),
            ),
        ]);

        let reel_94 = select_reel(
            &mock.seerr,
            1994,
            &[10, 11, 12, 13, 14],
            "AU",
            4,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            |screening, film| {
                let cut = film.cuts.first()?;
                let raw = payloads.get(&cut.key)?;
                selection::resolve(raw, film, cut, screening.opening, || None)
            },
        )
        .unwrap();
        assert_eq!(
            reel_94.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            ["Film 10"]
        );

        let reel_24 = select_reel(
            &mock.seerr,
            2024,
            &[20, 21],
            "AU",
            2,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            |screening, film| {
                let cut = film.cuts.first()?;
                let raw = payloads.get(&cut.key)?;
                selection::resolve(raw, film, cut, screening.opening, || None)
            },
        )
        .unwrap();
        assert_eq!(
            reel_24.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            ["Film 20"]
        );
    }

    #[test]
    fn samples_without_replacement_caps_count_and_avoids_fixed_first_trailer() {
        // Fresh items precede repeats and the previous opener moves to the back.
        let mut small = [1, 2, 3];
        order_pool(&mut small, &[2, 3, 1]);
        assert_eq!(small[2], 2);
        assert_ne!(small[0], 2);

        let mut pair = [10, 20];
        order_pool(&mut pair, &[10, 20]);
        assert_eq!(pair, [20, 10]);

        let mut firsts = HashSet::new();
        for _ in 0..40 {
            let mut fresh = [1, 2, 3, 4, 5, 6];
            order_pool(&mut fresh, &[]);
            firsts.insert(fresh[0]);
        }
        assert!(firsts.len() > 1, "first trailer should vary randomly");

        // End-to-end: deduplicates IDs, deduplicates shared YouTube keys, avoids repeating
        // the opening trailer across runs, and caps count at 8.
        let mut movies = HashMap::new();
        for id in 101..=112 {
            movies.insert(
                id,
                movie_meta(
                    id,
                    "1997-07-04",
                    "1997-07-04",
                    "Original Theatrical Trailer",
                ),
            );
        }
        // Film 199 shares the same YouTube trailer key as Film 101.
        let mut dup_key = movie_meta(
            199,
            "1997-07-04",
            "1997-07-04",
            "Original Theatrical Trailer",
        );
        dup_key["relatedVideos"][0]["key"] = json!(key_for(101));
        movies.insert(199, dup_key);

        let mock = MockSeerr::start(movies);
        let cancel = AtomicBool::new(false);
        let fake_resolve = |_: &Screening<'_>, film: &Film| {
            film.cuts.first()?;
            Some(((3, 1080), Trailer::fixture(&film.title)))
        };

        let first_run = select_reel(
            &mock.seerr,
            1997,
            &[0, 101, 101, 102, 102, 0],
            "AU",
            2,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            fake_resolve,
        )
        .unwrap();
        assert_eq!(first_run.len(), 2);
        assert_ne!(first_run[0].title, first_run[1].title);

        let second_run = select_reel(
            &mock.seerr,
            1997,
            &[101, 102],
            "AU",
            2,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            fake_resolve,
        )
        .unwrap();
        assert_eq!(second_run.len(), 2);
        assert_ne!(second_run[0].title, first_run[0].title);

        let capped = select_reel(
            &mock.seerr,
            1997,
            &(101..=112).collect::<Vec<_>>(),
            "AU",
            12,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            fake_resolve,
        )
        .unwrap();
        assert_eq!(capped.len(), MAX_CLIPS);
        let titles: HashSet<_> = capped.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles.len(), MAX_CLIPS);

        let deduped_key = select_reel(
            &mock.seerr,
            1997,
            &[101, 199],
            "AU",
            2,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            fake_resolve,
        )
        .unwrap();
        assert_eq!(deduped_key.len(), 1);
    }

    #[test]
    fn cancellation_deadline_and_verification_challenge_stop_safely() {
        let mut movies = HashMap::new();
        for id in 201..=206 {
            movies.insert(
                id,
                movie_meta(
                    id,
                    "1989-06-23",
                    "1989-06-23",
                    "Original Theatrical Trailer",
                ),
            );
        }
        movies.insert(
            299,
            movie_meta(299, "1990-01-05", "1990-01-05", "Official Trailer"),
        );
        let mock = MockSeerr::start(movies);
        let cancel = AtomicBool::new(false);

        // A YouTube challenge still permits local and other public providers.
        let err = select_reel(
            &mock.seerr,
            1989,
            &[201, 202, 203, 204, 205, 206],
            "AU",
            3,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            |screening, _| {
                screening
                    .verification_required
                    .store(true, Ordering::Relaxed);
                None
            },
        )
        .err()
        .unwrap();
        assert!(err.contains("sign-in verification"));
        assert_reel_only_error(&err);
        assert_eq!(mock.movie_calls().len(), 6);

        // Cancellation mid-run returns an empty Ok without error.
        let cancelled = select_reel(
            &mock.seerr,
            1989,
            &[201, 202],
            "AU",
            2,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            |screening, _| {
                screening.cancel.store(true, Ordering::Relaxed);
                None
            },
        )
        .unwrap();
        assert!(cancelled.is_empty());
        cancel.store(false, Ordering::Relaxed);

        // Expired deadline returns a safe reel-only error without extra Seerr calls.
        let before = mock.movie_calls().len();
        let timed_out = select_reel(
            &mock.seerr,
            1989,
            &[201, 202],
            "AU",
            2,
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            &cancel,
            |_, _| unreachable!("expired deadline must not probe"),
        )
        .err()
        .unwrap();
        assert_reel_only_error(&timed_out);
        assert_eq!(mock.movie_calls().len(), before);

        // When no IDs match the selected year, return a safe reel-only error.
        let no_match = select_reel(
            &mock.seerr,
            1989,
            &[299, 999],
            "AU",
            2,
            Instant::now() + Duration::from_secs(10),
            &cancel,
            |_, _| unreachable!("wrong-year and missing IDs must not reach resolver"),
        )
        .err()
        .unwrap();
        assert!(no_match.contains("1989"));
        assert_reel_only_error(&no_match);
    }
}
