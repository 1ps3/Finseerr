use super::*;
use std::collections::HashSet;

const DISCOVERY_FIELDS: &str = "ProviderIds,Overview,DateCreated";
const LAST_WATCHED_LIMIT: usize = 8;
const DISCOVERY_MOVIES_LIMIT: usize = 20;
const DISCOVERY_MOVIES_FETCH: usize = 24;
type ProviderMap = std::collections::HashMap<(u64, bool), Vec<String>>;

#[derive(Default)]
enum IndexState {
    #[default]
    Pending,
    Loading,
    Failed(String),
    Ready(ProviderMap),
}

#[derive(Default)]
pub(crate) struct DiscoveryIndex {
    state: std::sync::Mutex<IndexState>,
    ready: std::sync::Condvar,
}

// Own the single in-flight request without holding the index lock during I/O.
// Dropping an unfinished load (e.g. cancellation or panic) lets a waiter retry.
struct IndexLoad<'a> {
    index: &'a DiscoveryIndex,
    complete: bool,
}

impl DiscoveryIndex {
    fn begin<'a>(&'a self, mut state: std::sync::MutexGuard<'a, IndexState>) -> IndexLoad<'a> {
        *state = IndexState::Loading;
        IndexLoad {
            index: self,
            complete: false,
        }
    }
}

impl IndexLoad<'_> {
    fn finish(mut self, result: Result<ProviderMap, String>) -> Result<(), String> {
        let mut state = self.index.state.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = match result {
            Ok(items) => {
                *state = IndexState::Ready(items);
                Ok(())
            }
            Err(err) => {
                *state = IndexState::Failed(err.clone());
                Err(err)
            }
        };
        self.index.ready.notify_all();
        self.complete = true;
        outcome
    }
}

impl Drop for IndexLoad<'_> {
    fn drop(&mut self) {
        if self.complete {
            return;
        }
        let mut state = self.index.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, IndexState::Loading) {
            *state = IndexState::Pending;
        }
        self.index.ready.notify_all();
    }
}

impl Server {
    fn discovery_items(&self, params: &[(&str, &str)]) -> Result<Value, String> {
        let request = self.api.request(Method::GET, "Items").query(&[
            ("UserId", self.user.as_str()),
            ("Recursive", "true"),
            ("CollapseBoxSetItems", "false"),
            ("HasTmdbId", "true"),
            ("Fields", DISCOVERY_FIELDS),
            ("EnableUserData", "true"),
            ("EnableImages", "true"),
            ("EnableImageTypes", "Primary,Backdrop,Thumb"),
            ("ImageTypeLimit", "1"),
        ]);
        data(request.query(params))
    }

    // Jellyfin's Items controller can ignore AnyProviderIdEquals. Read only IDs
    // once per account for Discovery so absence is never inferred from a truncated page.
    fn discovery_ids(&self) -> Result<ProviderMap, String> {
        self.discovery_ids_with_timeout(None)
    }

    fn discovery_ids_with_timeout(&self, timeout: Option<Duration>) -> Result<ProviderMap, String> {
        let started = std::time::Instant::now();
        let mut map = ProviderMap::new();
        let mut seen = HashSet::new();
        let mut offset = 0;
        for _ in 0..512 {
            let mut request = self.api.request(Method::GET, "Items").query(&[
                ("UserId", self.user.as_str()),
                ("IncludeItemTypes", "Movie,Series"),
                ("Fields", "ProviderIds"),
                ("Recursive", "true"),
                ("CollapseBoxSetItems", "false"),
                ("HasTmdbId", "true"),
                ("EnableImages", "false"),
                ("EnableUserData", "false"),
                ("EnableTotalRecordCount", "true"),
                ("SortBy", "SortName"),
                ("StartIndex", &offset.to_string()),
                ("Limit", "1000"),
            ]);
            if let Some(timeout) = timeout {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err("Library index prefetch timed out.".into());
                }
                request = request.timeout(remaining);
            }
            let raw = data(request)?;
            let items = raw["Items"].as_array().ok_or(INVALID)?;
            let total = raw["TotalRecordCount"].as_u64().ok_or(INVALID)?;
            if items.len() > 1000 || (items.is_empty() && offset < total) {
                return Err(INVALID.into());
            }
            let before = seen.len();
            for item in items {
                let tv = match field(item, "Type") {
                    "Movie" => false,
                    "Series" => true,
                    _ => continue,
                };
                let id = field(item, "Id");
                if !valid_id(id) {
                    return Err(INVALID.into());
                }
                if seen.insert(id.to_string())
                    && let Some(tmdb) = provider_tmdb(item)
                {
                    map.entry((tmdb, tv)).or_default().push(id.to_string());
                }
            }
            offset += items.len() as u64;
            if !items.is_empty() && before == seen.len() {
                return Err(INVALID.into());
            }
            if offset >= total {
                return Ok(map);
            }
        }
        Err("Jellyfin could not verify the full list of library IDs.".into())
    }

    fn ensure_discovery_index(&self, index: &DiscoveryIndex) -> Result<(), String> {
        let mut state = index.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut waited = false;
        while matches!(*state, IndexState::Loading) {
            waited = true;
            state = index.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        match &*state {
            IndexState::Ready(_) => return Ok(()),
            IndexState::Failed(err) if waited => return Err(err.clone()),
            _ => {}
        }
        let load = index.begin(state);
        load.finish(self.discovery_ids())
    }

    pub fn warm_discovery_index(&self, index: &DiscoveryIndex) -> Result<(), String> {
        self.ensure_discovery_index(index)
    }

    /// Resolves `(tmdb, tv)` pairs to all matching Jellyfin item IDs on this server
    /// in O(1) per lookup using the single-flight `DiscoveryIndex`.
    pub fn discovery_item_ids(
        &self,
        index: &DiscoveryIndex,
        ids: &[(u64, bool)],
    ) -> Result<Vec<String>, String> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_discovery_index(index)?;
        let guard = index.state.lock().unwrap_or_else(|e| e.into_inner());
        let IndexState::Ready(map) = &*guard else {
            return Err(INVALID.to_owned());
        };
        let mut resolved = Vec::new();
        let mut seen = HashSet::new();
        for &(tmdb, tv) in ids {
            if let Some(item_ids) = map.get(&(tmdb, tv)) {
                for id in item_ids {
                    if seen.insert(id.as_str()) {
                        resolved.push(id.clone());
                    }
                }
            }
        }
        Ok(resolved)
    }

    pub fn discovery_matches_if_ready(
        &self,
        index: &DiscoveryIndex,
        ids: &[(u64, bool)],
    ) -> Option<Result<Vec<Movie>, String>> {
        let guard = index.state.lock().unwrap_or_else(|e| e.into_inner());
        let map = match &*guard {
            IndexState::Pending | IndexState::Loading => return None,
            IndexState::Failed(_) => return Some(Err("Library index unavailable.".into())),
            IndexState::Ready(map) => map,
        };
        Some(
            ids.iter()
                .filter_map(|&(tmdb, tv)| {
                    let id = map.get(&(tmdb, tv))?.first()?;
                    Some(Movie::parse(
                        &json!({"Id":id,"Type":if tv{"Series"}else{"Movie"},"ProviderIds":{"Tmdb":tmdb.to_string()}}),
                        &self.id,
                    ))
                })
                .collect(),
        )
    }

    pub fn discovery_matches(
        &self,
        index: &DiscoveryIndex,
        ids: &[(u64, bool)],
    ) -> Result<Vec<Movie>, String> {
        self.ensure_discovery_index(index)?;
        let guard = index.state.lock().unwrap_or_else(|e| e.into_inner());
        let IndexState::Ready(map) = &*guard else {
            return Err(INVALID.to_owned());
        };
        ids.iter()
            .filter_map(|&(tmdb, tv)| {
                let id = map.get(&(tmdb, tv))?.first()?;
                Some(Movie::parse(
                    &json!({"Id":id,"Type":if tv{"Series"}else{"Movie"},"ProviderIds":{"Tmdb":tmdb.to_string()}}),
                    &self.id,
                ))
            })
            .collect()
    }

    pub fn last_watched_movie(&self) -> Result<Option<Movie>, String> {
        let limit_text = LAST_WATCHED_LIMIT.to_string();
        let reply = self.discovery_items(&[
            ("IncludeItemTypes", "Movie"),
            ("IsPlayed", "true"),
            ("SortBy", "DatePlayed,SortName"),
            ("SortOrder", "Descending,Ascending"),
            ("EnableTotalRecordCount", "false"),
            ("Limit", limit_text.as_str()),
        ])?;
        let items = reply["Items"].as_array().ok_or(INVALID)?;
        let mut latest: Option<Movie> = None;
        for item in items.iter().take(LAST_WATCHED_LIMIT) {
            if field(item, "Type") != "Movie"
                || item["UserData"]["Played"] != true
                || provider_tmdb(item).is_none()
            {
                continue;
            }
            let Ok(movie) = self.parse_movie(item) else {
                continue;
            };
            let newer = latest
                .as_ref()
                .is_none_or(|current| movie.last_played > current.last_played);
            if newer {
                latest = Some(movie);
            }
        }
        Ok(latest)
    }

    pub fn discovery_movies(&self) -> Result<Vec<Movie>, String> {
        let limit_text = DISCOVERY_MOVIES_FETCH.to_string();
        let reply = self.discovery_items(&[
            ("IncludeItemTypes", "Movie"),
            ("SortBy", "DateCreated,SortName"),
            ("SortOrder", "Descending,Ascending"),
            ("EnableTotalRecordCount", "false"),
            ("Limit", limit_text.as_str()),
        ])?;
        let items = reply["Items"].as_array().ok_or(INVALID)?;
        let mut seen = HashSet::new();
        let mut movies = Vec::new();
        for item in items.iter().take(DISCOVERY_MOVIES_FETCH) {
            if field(item, "Type") != "Movie" {
                continue;
            }
            let Some(tmdb) = provider_tmdb(item) else {
                continue;
            };
            let Ok(movie) = self.parse_movie(item) else {
                continue;
            };
            if !seen.insert(tmdb) {
                continue;
            }
            movies.push(movie);
            if movies.len() >= DISCOVERY_MOVIES_LIMIT {
                break;
            }
        }
        Ok(movies)
    }
}

impl DiscoveryIndex {
    /// Returns `Some(Some(item_id))` when the index is ready and contains this
    /// movie, `Some(None)` when the index is ready and the movie is absent, or
    /// `None` when the index is pending/failed or `tmdb == 0`.
    pub(crate) fn movie_id_if_ready(&self, tmdb: u64) -> Option<Option<String>> {
        if tmdb == 0 {
            return None;
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            IndexState::Ready(map) => {
                Some(map.get(&(tmdb, false)).and_then(|ids| ids.first()).cloned())
            }
            IndexState::Pending | IndexState::Loading | IndexState::Failed(_) => None,
        }
    }

    pub(crate) fn is_pending(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        matches!(*guard, IndexState::Pending)
    }
}

impl Server {
    /// Trailer prefetch must not wait behind a foreground library scan or mark
    /// the shared index as failed when its shorter time budget runs out.
    pub(crate) fn warm_discovery_index_if_pending(
        &self,
        index: &DiscoveryIndex,
        timeout: Duration,
    ) -> Result<(), String> {
        let state = index.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            IndexState::Ready(_) | IndexState::Loading => return Ok(()),
            IndexState::Failed(err) => return Err(err.clone()),
            IndexState::Pending => {}
        }
        let load = index.begin(state);
        let items = self.discovery_ids_with_timeout(Some(timeout))?;
        load.finish(Ok(items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    type Traffic = std::thread::JoinHandle<Vec<(String, Value)>>;

    fn connect(replies: Vec<(u16, Value)>) -> (Server, Traffic) {
        let mut all = vec![
            (200, crate::jellyfin::tests::credentials()),
            (200, json!({"ServerName": "Home"})),
        ];
        all.extend(replies);
        let (address, worker) = crate::jellyfin::tests::mock(all);
        let server = Server::login(&address, "me", "secret").unwrap();
        (server, worker)
    }

    fn request_query(head: &str) -> (String, HashMap<String, String>) {
        let first = head.lines().next().unwrap();
        let target = first.split_whitespace().nth(1).unwrap();
        let url = Url::parse(&format!("http://localhost{target}")).unwrap();
        let params = url.query_pairs().into_owned().collect();
        (url.path().to_owned(), params)
    }

    fn param<'a>(params: &'a HashMap<String, String>, key: &str) -> &'a str {
        params.get(key).map_or("", String::as_str)
    }

    #[test]
    fn trailer_timeout_leaves_index_available_for_discovery() {
        let (server, worker) = connect(vec![(
            200,
            json!({"TotalRecordCount":1,"Items":[{"Id":"m","Type":"Movie","ProviderIds":{"Tmdb":"8"}}]}),
        )]);
        let index = DiscoveryIndex::default();
        assert!(
            server
                .warm_discovery_index_if_pending(&index, Duration::ZERO)
                .is_err()
        );
        assert!(index.is_pending());
        assert_eq!(index.movie_id_if_ready(8), None);
        server.warm_discovery_index(&index).unwrap();
        assert_eq!(index.movie_id_if_ready(8), Some(Some("m".into())));
        assert_eq!(worker.join().unwrap().len(), 3);
    }

    #[test]
    fn index_is_paged_scoped_and_reused_across_feeds() {
        let (server, worker) = connect(vec![
            (
                200,
                json!({"TotalRecordCount":2,"Items":[{"Id":"m","Type":"Movie","ProviderIds":{"Tmdb":"8"}}]}),
            ),
            (
                200,
                json!({"TotalRecordCount":2,"Items":[{"Id":"t","Type":"Series","ProviderIds":{"Tmdb":"8"}}]}),
            ),
        ]);
        let index = DiscoveryIndex::default();
        assert_eq!(
            server
                .discovery_matches(&index, &[(8, false), (9, true)])
                .unwrap()[0]
                .id,
            "m"
        );
        assert_eq!(
            server.discovery_matches(&index, &[(8, true)]).unwrap()[0].id,
            "t"
        );
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 4);
        let (_, query) = request_query(&requests[3].0);
        assert_eq!(param(&query, "StartIndex"), "1");
        assert_eq!(param(&query, "EnableImages"), "false");
        assert_eq!(param(&query, "Fields"), "ProviderIds");
    }

    #[test]
    fn incomplete_index_does_not_report_missing() {
        let (server, worker) = connect(vec![(200, json!({"TotalRecordCount":20,"Items":[]}))]);
        assert!(
            server
                .discovery_matches(&DiscoveryIndex::default(), &[(1, false)])
                .is_err()
        );
        worker.join().unwrap();
    }

    #[test]
    fn last_watched_movie_picks_most_recent_completed_movie_with_tmdb() {
        let (server, worker) = connect(vec![
            (
                200,
                json!({
                    "Items": [
                        {
                            "Id": "ep",
                            "Type": "Episode",
                            "ProviderIds": {"Tmdb": "10"},
                            "UserData": {"Played": true, "LastPlayedDate": "2026-12-16T00:00:00Z"}
                        },
                        {
                            "Id": "wip",
                            "Type": "Movie",
                            "Name": "Halfway",
                            "ProviderIds": {"Tmdb": "11"},
                            "UserData": {
                                "Played": false,
                                "PlaybackPositionTicks": 50000000,
                                "LastPlayedDate": "2026-12-16T00:00:00Z"
                            }
                        },
                        {
                            "Id": "no-tmdb",
                            "Type": "Movie",
                            "Name": "Home Video",
                            "ProviderIds": {"Tmdb": "0"},
                            "UserData": {"Played": true, "LastPlayedDate": "2026-12-15T00:00:00Z"}
                        },
                        {
                            "Id": "older",
                            "Type": "Movie",
                            "Name": "Older",
                            "ProviderIds": {"Tmdb": "12"},
                            "UserData": {"Played": true, "LastPlayedDate": "2026-12-10T00:00:00Z"}
                        },
                        {
                            "Id": "newest",
                            "Type": "Movie",
                            "Name": "Arrival",
                            "Overview": "Linguist",
                            "ProviderIds": {"Tmdb": "329865"},
                            "UserData": {"Played": true, "LastPlayedDate": "2026-12-14T20:00:00Z"},
                            "ImageTags": {"Primary": "art"}
                        }
                    ]
                }),
            ),
            (
                200,
                json!({
                    "Items": [
                        {
                            "Id": "wip",
                            "Type": "Movie",
                            "ProviderIds": {"Tmdb": "11"},
                            "UserData": {"Played": false}
                        }
                    ]
                }),
            ),
        ]);
        let movie = server.last_watched_movie().unwrap().unwrap();
        assert_eq!(movie.id, "newest");
        assert_eq!(movie.title, "Arrival");
        assert_eq!(movie.overview, "Linguist");
        assert_eq!(movie.tmdb(), Some(329865));
        assert_eq!(movie.last_played, "2026-12-14T20:00:00Z");
        assert!(movie.has_poster);
        assert!(server.last_watched_movie().unwrap().is_none());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 4);
        let (path, params) = request_query(&requests[2].0);
        assert_eq!(path, "/base/Items");
        assert_eq!(param(&params, "UserId"), "me");
        assert_eq!(param(&params, "IncludeItemTypes"), "Movie");
        assert_eq!(param(&params, "Recursive"), "true");
        assert_eq!(param(&params, "CollapseBoxSetItems"), "false");
        assert_eq!(param(&params, "IsPlayed"), "true");
        assert_eq!(param(&params, "HasTmdbId"), "true");
        assert_eq!(param(&params, "SortBy"), "DatePlayed,SortName");
        assert_eq!(param(&params, "SortOrder"), "Descending,Ascending");
        assert_eq!(param(&params, "EnableUserData"), "true");
        assert_eq!(param(&params, "EnableTotalRecordCount"), "false");
        assert_eq!(param(&params, "Limit"), "8");
    }

    #[test]
    fn discovery_movies_returns_recent_tmdb_movies_capped_at_twenty() {
        let many: Vec<Value> = (1..=22)
            .map(|n| {
                json!({
                    "Id": format!("m-{n}"),
                    "Type": "Movie",
                    "Name": format!("Film {n}"),
                    "ProviderIds": {"Tmdb": n.to_string()}
                })
            })
            .collect();
        let (server, worker) = connect(vec![
            (
                200,
                json!({
                    "Items": [
                        {"Id": "show", "Type": "Series", "ProviderIds": {"Tmdb": "1"}},
                        {"Id": "untagged", "Type": "Movie", "Name": "No TMDB"},
                        {"Id": "../bad", "Type": "Movie", "ProviderIds": {"Tmdb": "100"}},
                        {
                            "Id": "m100",
                            "Type": "Movie",
                            "Name": "Film 100",
                            "ProductionYear": 2025,
                            "CommunityRating": 8.4,
                            "Overview": "Synopsis",
                            "DateCreated": "2026-12-15T00:00:00Z",
                            "ProviderIds": {"Tmdb": "100"},
                            "UserData": {"LastPlayedDate": "2026-12-15T01:00:00Z"},
                            "ImageTags": {"Primary": "poster"}
                        },
                        {"Id": "m100-4k", "Type": "Movie", "ProviderIds": {"Tmdb": "100"}}
                    ]
                }),
            ),
            (200, json!({"Items": many})),
        ]);
        let filtered = server.discovery_movies().unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "m100");
        assert_eq!(filtered[0].title, "Film 100");
        assert_eq!(filtered[0].year, "2025");
        assert_eq!(filtered[0].score(), Some(8.4));
        assert_eq!(filtered[0].overview, "Synopsis");
        assert_eq!(filtered[0].added, "2026-12-15T00:00:00Z");
        assert_eq!(filtered[0].tmdb(), Some(100));
        assert_eq!(filtered[0].last_played, "2026-12-15T01:00:00Z");
        assert!(filtered[0].has_poster);

        let recent = server.discovery_movies().unwrap();
        assert_eq!(recent.len(), DISCOVERY_MOVIES_LIMIT);
        assert_eq!(recent[0].tmdb(), Some(1));
        assert_eq!(recent[DISCOVERY_MOVIES_LIMIT - 1].tmdb(), Some(20));

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 4);
        let (path, params) = request_query(&requests[2].0);
        assert_eq!(path, "/base/Items");
        assert_eq!(param(&params, "UserId"), "me");
        assert_eq!(param(&params, "IncludeItemTypes"), "Movie");
        assert_eq!(param(&params, "Recursive"), "true");
        assert_eq!(param(&params, "CollapseBoxSetItems"), "false");
        assert_eq!(param(&params, "HasTmdbId"), "true");
        assert_eq!(param(&params, "SortBy"), "DateCreated,SortName");
        assert_eq!(param(&params, "SortOrder"), "Descending,Ascending");
        assert_eq!(param(&params, "Fields"), DISCOVERY_FIELDS);
        assert_eq!(param(&params, "EnableUserData"), "true");
        assert_eq!(param(&params, "EnableImages"), "true");
        assert_eq!(param(&params, "EnableImageTypes"), "Primary,Backdrop,Thumb");
        assert_eq!(param(&params, "ImageTypeLimit"), "1");
        assert_eq!(param(&params, "EnableTotalRecordCount"), "false");
        assert_eq!(param(&params, "Limit"), "24");
    }

    #[test]
    fn discovery_index_distinguishes_failed_from_pending_and_retries() {
        let (server, worker) = connect(vec![
            (500, json!({})),
            (
                200,
                json!({
                    "Items": [{"Id": "m99", "Type": "Movie", "ProviderIds": {"Tmdb": "99"}}],
                    "TotalRecordCount": 1
                }),
            ),
        ]);
        let index = DiscoveryIndex::default();

        // Pending before any warm attempt.
        assert!(
            server
                .discovery_matches_if_ready(&index, &[(99, false)])
                .is_none()
        );

        // Failed warm marks the index Failed (Some(Err)) instead of staying Pending (None).
        assert!(server.warm_discovery_index(&index).is_err());
        assert!(matches!(
            server.discovery_matches_if_ready(&index, &[(99, false)]),
            Some(Err(_))
        ));

        // Subsequent warm retries the failed server and transitions to Ready.
        server.warm_discovery_index(&index).unwrap();
        let matches = server
            .discovery_matches_if_ready(&index, &[(99, false)])
            .unwrap()
            .unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id, "m99");
        worker.join().unwrap();
    }

    #[test]
    fn discovery_index_is_single_flight_and_resolves_multi_copy_and_series_ids() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let index_requests = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let index_seen = Arc::new((Mutex::new(false), Condvar::new()));

        let req_count = index_requests.clone();
        let release_bg = release.clone();
        let seen_bg = index_seen.clone();
        let server_thread = std::thread::spawn(move || {
            for step in 0..3 {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&conn);
                let mut length = 0usize;
                let mut head = String::new();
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
                if length > 0 {
                    let mut body = vec![0u8; length];
                    let _ = std::io::Read::read_exact(&mut reader, &mut body);
                }
                let payload = match step {
                    0 => crate::jellyfin::tests::credentials(),
                    1 => json!({"ServerName": "Home"}),
                    _ => {
                        req_count.fetch_add(1, Ordering::AcqRel);
                        {
                            let (lock, cvar) = &*seen_bg;
                            *lock.lock().unwrap() = true;
                            cvar.notify_all();
                        }
                        {
                            let (lock, cvar) = &*release_bg;
                            let mut open = lock.lock().unwrap();
                            while !*open {
                                open = cvar.wait(open).unwrap();
                            }
                        }
                        json!({
                            "TotalRecordCount": 3,
                            "Items": [
                                {"Id": "m-1080", "Type": "Movie", "ProviderIds": {"Tmdb": "603"}},
                                {"Id": "m-4k", "Type": "Movie", "ProviderIds": {"Tmdb": "603"}},
                                {"Id": "s-bb", "Type": "Series", "ProviderIds": {"Tmdb": "1396"}}
                            ]
                        })
                    }
                };
                let text = payload.to_string();
                write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
        });

        let server = Server::login(&address, "me", "secret").unwrap();
        let index = Arc::new(DiscoveryIndex::default());

        let mut handles = Vec::new();
        for _ in 0..4 {
            let s = server.clone();
            let idx = index.clone();
            handles.push(std::thread::spawn(move || {
                s.discovery_item_ids(&idx, &[(603, false), (1396, true), (99999, false)])
            }));
        }

        // Wait until the single in-flight request reaches the mock server,
        // give the other 3 threads a moment to park on the condvar, then release.
        {
            let (lock, cvar) = &*index_seen;
            let mut seen = lock.lock().unwrap();
            while !*seen {
                seen = cvar.wait(seen).unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(index_requests.load(Ordering::Acquire), 1);
        assert!(
            server
                .discovery_matches_if_ready(&index, &[(603, false)])
                .is_none()
        );
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }

        for handle in handles {
            let ids = handle.join().unwrap().unwrap();
            assert_eq!(ids, vec!["m-1080", "m-4k", "s-bb"]);
        }
        assert_eq!(index_requests.load(Ordering::Acquire), 1);
        // discovery_matches keeps returning one canonical entry per (tmdb, tv).
        let matches = server
            .discovery_matches(&index, &[(603, false), (1396, true)])
            .unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].id, "m-1080");
        assert_eq!(matches[1].id, "s-bb");
        assert!(matches[1].is_series());
        server_thread.join().unwrap();
    }
}
