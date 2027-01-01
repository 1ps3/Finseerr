//! Jellyfin TV series seasons, episodes, episode display names, and Media Segments.
//! All I/O here is blocking and belongs on a worker. Never include URLs, tokens or
//! raw server bodies in UI errors.
use super::{INVALID, MOVIE_FIELDS, Method, Movie, Server, TICKS, bytes, data, field, valid_id};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;

const SEGMENTS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SEGMENTS_BYTES: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Season {
    pub id: String,
    pub name: String,
    pub number: u32,
    pub played: bool,
    pub unplayed_count: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub credits: bool,
    pub start: f64,
    pub end: f64,
}

fn id_matches(left: &str, right: &str) -> bool {
    if left.eq_ignore_ascii_case(right) {
        return true;
    }
    match (Uuid::parse_str(left), Uuid::parse_str(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub(super) fn episode_display_name(v: &Value, episode: &Movie) -> String {
    let series_name = field(v, "SeriesName");
    let episode_name = field(v, "Name");
    let code = match (episode.season_number, episode.episode_number) {
        (Some(season), Some(number)) => format!("S{season:02}E{number:02}"),
        (None, Some(number)) => format!("E{number:02}"),
        (Some(season), None) => format!("S{season:02}"),
        (None, None) => String::new(),
    };
    let mut parts = Vec::with_capacity(3);
    if !series_name.is_empty() {
        parts.push(series_name);
    }
    if !code.is_empty() {
        parts.push(code.as_str());
    }
    if !episode_name.is_empty() {
        parts.push(episode_name);
    }
    if parts.is_empty() {
        "Untitled".into()
    } else {
        parts.join(" · ")
    }
}

impl Movie {
    pub(crate) fn merge_series_details(&mut self, details: Movie) {
        // A sparse item response should not replace useful library metadata.
        self.has_poster |= details.has_poster;
        self.has_backdrop |= details.has_backdrop;
        self.has_thumb |= details.has_thumb;
        if details.poster_tag.is_some() {
            self.poster_tag = details.poster_tag;
        }
        if details.backdrop_tag.is_some() {
            self.backdrop_tag = details.backdrop_tag;
        }
        if details.parent_backdrop_id.is_some() {
            self.parent_backdrop_id = details.parent_backdrop_id;
            self.parent_backdrop_tag = details.parent_backdrop_tag;
        }
        if details.thumb_tag.is_some() {
            self.thumb_tag = details.thumb_tag;
        }
        if details.series_poster_tag.is_some() {
            self.series_poster_tag = details.series_poster_tag;
        }
        self.score = details.score.or(self.score);
        self.critic_score = details.critic_score.or(self.critic_score);
        if !details.year.is_empty() {
            self.year = details.year;
        }
        if !details.overview.trim().is_empty() {
            self.overview = details.overview;
        }
    }
}

fn episode_belongs(item: &Value, series_id: &str) -> bool {
    let parent = field(item, "SeriesId");
    matches!(field(item, "Type"), "" | "Episode")
        && !field(item, "LocationType").eq_ignore_ascii_case("Virtual")
        && item["IsVirtualItem"] != true
        && item["IsMissing"] != true
        && (parent.is_empty() || id_matches(parent, series_id))
}

impl Server {
    pub fn seasons(&self, series_id: &str) -> Result<Vec<Season>, String> {
        if !valid_id(series_id) {
            return Err(INVALID.into());
        }
        let reply = data(
            self.api
                .request(Method::GET, &format!("Shows/{series_id}/Seasons"))
                .query(&[
                    ("UserId", self.user.as_str()),
                    ("EnableUserData", "true"),
                    ("EnableImages", "false"),
                ]),
        )?;
        let items = reply["Items"].as_array().ok_or(INVALID)?;
        let mut seen = HashSet::new();
        let mut seen_numbers = HashSet::new();
        let mut seasons = Vec::new();
        let mut skipped_virtual_with_media = false;
        for item in items {
            let kind = field(item, "Type");
            if !kind.is_empty() && kind != "Season" {
                continue;
            }
            if field(item, "LocationType").eq_ignore_ascii_case("Virtual")
                || item["IsVirtualItem"] == true
            {
                let has_media = item["ChildCount"].as_u64().is_some_and(|n| n > 0)
                    || item["RecursiveItemCount"].as_u64().is_some_and(|n| n > 0)
                    || item["UserData"]["UnplayedItemCount"]
                        .as_u64()
                        .is_some_and(|n| n > 0)
                    || item["UserData"]["Played"] == true;
                if has_media {
                    skipped_virtual_with_media = true;
                }
                continue;
            }
            let dto_series = field(item, "SeriesId");
            if !dto_series.is_empty() && !id_matches(dto_series, series_id) {
                continue;
            }
            let id = field(item, "Id");
            if !valid_id(id) || !seen.insert(id.to_owned()) {
                continue;
            }
            let number = item["IndexNumber"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            seen_numbers.insert(number);
            let raw_name = field(item, "Name");
            let name = if !raw_name.is_empty() {
                raw_name.to_owned()
            } else if number == 0 {
                "Specials".to_owned()
            } else {
                format!("Season {number}")
            };
            let played = item["UserData"]["Played"].as_bool().unwrap_or(false);
            let unplayed_count = item["UserData"]["UnplayedItemCount"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok());
            seasons.push(Season {
                id: id.to_owned(),
                name,
                number,
                played,
                unplayed_count,
            });
        }
        // A series can have playable files even when some or all season containers
        // are virtual. Recover missing seasons from the user's real episodes.
        if seasons.is_empty() || skipped_virtual_with_media {
            let fallback = data(
                self.api
                    .request(Method::GET, &format!("Shows/{series_id}/Episodes"))
                    .query(&[
                        ("UserId", self.user.as_str()),
                        ("IsMissing", "false"),
                        ("EnableImages", "false"),
                        ("EnableUserData", "false"),
                    ]),
            );
            let reply = match fallback {
                Ok(reply) => reply,
                Err(err) if seasons.is_empty() => return Err(err),
                Err(_) => Value::Null,
            };
            let mut numbers = seen_numbers;
            for item in reply["Items"].as_array().into_iter().flatten() {
                if !episode_belongs(item, series_id) || !valid_id(field(item, "Id")) {
                    continue;
                }
                let season_id = field(item, "SeasonId");
                let number = item["ParentIndexNumber"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok());
                if number.is_none() && !valid_id(season_id) {
                    continue;
                }
                let n = number.unwrap_or_default();
                if number.is_some() && !numbers.insert(n) {
                    continue;
                }
                // ':' is outside the Jellyfin ID alphabet. Never send a local key as a server ID.
                let id = if valid_id(season_id) {
                    season_id.to_owned()
                } else {
                    format!("number:{n}")
                };
                if !seen.insert(id.clone()) {
                    continue;
                }
                let name = match field(item, "SeasonName") {
                    "" if n == 0 => "Specials".into(),
                    "" => format!("Season {n}"),
                    label => label.to_owned(),
                };
                seasons.push(Season {
                    id,
                    number: n,
                    name,
                    played: false,
                    unplayed_count: None,
                });
            }
        }
        // Keep regular seasons (1, 2, ...) ahead of Specials (0) while preserving
        // server order within equal season numbers.
        seasons.sort_by_key(|season| (season.number == 0, season.number));
        Ok(seasons)
    }

    pub fn episodes(&self, series_id: &str, season_id: &str) -> Result<Vec<Movie>, String> {
        let number = season_id
            .strip_prefix("number:")
            .and_then(|n| n.parse::<u32>().ok());
        if !valid_id(series_id) || (!valid_id(season_id) && number.is_none()) {
            return Err(INVALID.into());
        }
        let filter = if let Some(n) = number {
            ("Season", n.to_string())
        } else {
            ("SeasonId", season_id.to_owned())
        };
        let reply = data(
            self.api
                .request(Method::GET, &format!("Shows/{series_id}/Episodes"))
                .query(&[
                    ("UserId", self.user.as_str()),
                    (filter.0, filter.1.as_str()),
                    ("Fields", MOVIE_FIELDS),
                    ("EnableUserData", "true"),
                    ("IsMissing", "false"),
                ]),
        )?;
        let items = reply["Items"].as_array().ok_or(INVALID)?;
        let mut seen = HashSet::new();
        let mut episodes = Vec::new();
        for item in items {
            if !episode_belongs(item, series_id)
                || number.is_some_and(|n| item["ParentIndexNumber"].as_u64() != Some(n as u64))
            {
                continue;
            }
            let Ok(episode) = self.parse_episode(item, Some(series_id)) else {
                continue;
            };
            if !seen.insert(episode.id.clone()) {
                continue;
            }
            episodes.push(episode);
        }
        Ok(episodes)
    }

    pub fn segments(&self, item_id: &str) -> Result<Vec<Segment>, String> {
        if !valid_id(item_id) {
            return Err(INVALID.into());
        }
        let resp = self
            .api
            .request(Method::GET, &format!("MediaSegments/{item_id}"))
            .timeout(SEGMENTS_TIMEOUT)
            .query(&[
                ("includeSegmentTypes", "Intro"),
                ("includeSegmentTypes", "Outro"),
            ])
            .send()
            .map_err(|e| {
                if e.is_timeout() {
                    "Jellyfin took too long to respond. Try again."
                } else {
                    "Couldn’t reach Jellyfin. Check the address, network and certificate."
                }
            })?;
        match resp.status().as_u16() {
            200..=299 => {}
            // Pre-10.10 servers or items without Media Segments return 404/405/501.
            404 | 405 | 501 => return Ok(Vec::new()),
            300..=399 => {
                return Err(
                    "Jellyfin redirected the request. Enter the final server address.".into(),
                );
            }
            401 => {
                return Err(
                    "Jellyfin rejected the sign-in. Check your username and password or reconnect."
                        .into(),
                );
            }
            403 => {
                return Err("Jellyfin denied access. Check your permissions or reconnect.".into());
            }
            code => return Err(format!("Jellyfin returned HTTP {code}. Try again.")),
        }
        let reply: Value =
            serde_json::from_slice(&bytes(resp, MAX_SEGMENTS_BYTES)?).map_err(|_| INVALID)?;
        let items = reply["Items"].as_array().ok_or(INVALID)?;
        let mut segments = Vec::new();
        for item in items {
            let seg_item = field(item, "ItemId");
            if !seg_item.is_empty() && !id_matches(seg_item, item_id) {
                continue;
            }
            let credits = match field(item, "Type").to_ascii_lowercase().as_str() {
                "intro" => false,
                "outro" => true,
                _ => continue,
            };
            let Some(start_ticks) = item["StartTicks"].as_u64() else {
                continue;
            };
            let Some(end_ticks) = item["EndTicks"].as_u64() else {
                continue;
            };
            if end_ticks <= start_ticks {
                continue;
            }
            let start = start_ticks as f64 / TICKS;
            let end = end_ticks as f64 / TICKS;
            if !start.is_finite() || !end.is_finite() || end <= start {
                continue;
            }
            segments.push(Segment {
                credits,
                start,
                end,
            });
        }
        segments.sort_by(|a, b| {
            a.start
                .total_cmp(&b.start)
                .then_with(|| a.end.total_cmp(&b.end))
                .then_with(|| a.credits.cmp(&b.credits))
        });
        segments.dedup();
        Ok(segments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::{
        LIST_FIELDS, PAGE_SIZE, QualityMode, StreamOffer, StreamRequest,
        tests::{credentials, mock},
    };
    use reqwest::Url;
    use serde_json::json;

    type Traffic = std::thread::JoinHandle<Vec<(String, Value)>>;

    fn connect(replies: Vec<(u16, Value)>) -> (Server, Traffic) {
        let mut all = vec![(200, credentials()), (200, json!({"ServerName": "Home"}))];
        all.extend(replies);
        let (address, worker) = mock(all);
        let server = Server::login(&address, "me", "secret").unwrap();
        (server, worker)
    }

    fn request_parts(head: &str) -> (String, Vec<(String, String)>) {
        let first = head.lines().next().unwrap();
        let target = first.split_whitespace().nth(1).unwrap();
        let url = Url::parse(&format!("http://localhost{target}")).unwrap();
        let params = url.query_pairs().into_owned().collect();
        (url.path().to_owned(), params)
    }

    fn param<'a>(params: &'a [(String, String)], key: &str) -> &'a str {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v.as_str())
    }

    #[test]
    fn library_titles_filters_all_movies_and_tv_with_genres_and_search() {
        let (server, worker) = connect(vec![
            (
                200,
                json!({
                    "Items": [
                        {
                            "Id": "film-1",
                            "Type": "Movie",
                            "Name": "Arrival",
                            "Genres": ["Sci-Fi", "Drama"],
                            "ProviderIds": {"Tmdb": "42"},
                            "UserData": {"Played": true}
                        },
                        {
                            "Id": "show-1",
                            "Type": "Series",
                            "Name": "Severance",
                            "Genres": ["Drama", "Mystery"],
                            "ProviderIds": {"Tmdb": "42"},
                            "UserData": {"Played": false}
                        },
                        {
                            "Id": "ep-stray",
                            "Type": "Episode",
                            "Name": "Pilot"
                        }
                    ]
                }),
            ),
            (
                200,
                json!({
                    "Items": [
                        {"Id": "film-stray", "Type": "Movie", "Name": "Film"},
                        {"Id": "show-1", "Type": "Series", "Name": "Severance", "Genres": ["Thriller"]}
                    ]
                }),
            ),
            (
                200,
                json!({
                    "Items": [
                        {"Id": "film-1", "Type": "Movie", "Name": "Arrival"},
                        {"Id": "show-stray", "Type": "Series", "Name": "Severance"}
                    ]
                }),
            ),
            (
                200,
                json!({
                    "Items": [
                        {"Id": "film-legacy", "Name": "Legacy Film"}
                    ]
                }),
            ),
        ]);

        let all = server.library_titles(0, "", "all").unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "film-1");
        assert!(!all[0].is_series());
        assert!(!all[0].is_episode());
        assert!(all[0].played);
        assert_eq!(all[0].genres, vec!["Sci-Fi", "Drama"]);
        assert_eq!(all[0].tmdb(), Some(42));
        assert_eq!(all[1].id, "show-1");
        assert!(all[1].is_series());
        assert!(!all[1].is_episode());
        assert!(!all[1].played);
        assert_eq!(all[1].genres, vec!["Drama", "Mystery"]);
        assert_eq!(all[1].tmdb(), Some(42));
        assert_ne!(all[0].key, all[1].key);

        let tv = server.library_titles(24, "Severance", "tv").unwrap();
        assert_eq!(tv.len(), 1);
        assert_eq!(tv[0].id, "show-1");
        assert!(tv[0].is_series());
        assert_eq!(tv[0].genres, vec!["Thriller"]);

        let only_movies = server.library_titles(0, "", "movies").unwrap();
        assert_eq!(only_movies.len(), 1);
        assert_eq!(only_movies[0].id, "film-1");
        assert!(!only_movies[0].is_series());

        let compat = server.movies(0, "Film").unwrap();
        assert_eq!(compat.len(), 1);
        assert_eq!(compat[0].id, "film-legacy");

        for bad in ["", "episodes", "../bad"] {
            assert!(server.library_titles(0, "", bad).is_err());
        }

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 6);

        let (path, params) = request_parts(&requests[2].0);
        assert_eq!(path, "/base/Items");
        assert_eq!(param(&params, "UserId"), "me");
        assert_eq!(param(&params, "IncludeItemTypes"), "Movie,Series");
        assert_eq!(param(&params, "Fields"), LIST_FIELDS);
        assert_eq!(param(&params, "StartIndex"), "0");
        assert_eq!(param(&params, "Limit"), PAGE_SIZE.to_string().as_str());
        assert_eq!(param(&params, "SearchTerm"), "");

        let (_, tv_params) = request_parts(&requests[3].0);
        assert_eq!(param(&tv_params, "IncludeItemTypes"), "Series");
        assert_eq!(param(&tv_params, "SearchTerm"), "Severance");
        assert_eq!(param(&tv_params, "StartIndex"), "24");
        assert_eq!(param(&tv_params, "Fields"), LIST_FIELDS);

        let (_, movie_params) = request_parts(&requests[4].0);
        assert_eq!(param(&movie_params, "IncludeItemTypes"), "Movie");
        assert_eq!(param(&movie_params, "Fields"), LIST_FIELDS);

        let (_, compat_params) = request_parts(&requests[5].0);
        assert_eq!(param(&compat_params, "IncludeItemTypes"), "Movie");
        assert_eq!(param(&compat_params, "SearchTerm"), "Film");
        assert_eq!(param(&compat_params, "Fields"), MOVIE_FIELDS);
    }

    #[test]
    fn resume_movies_formats_episode_display_names_with_fallbacks() {
        let (server, worker) = connect(vec![(
            200,
            json!({
                "Items": [
                    {
                        "Id": "ep-full",
                        "Type": "Episode",
                        "Name": "In Perpetuity",
                        "SeriesId": "show-1",
                        "SeriesName": "Severance",
                        "ParentIndexNumber": 1,
                        "IndexNumber": 3,
                        "ProviderIds": {"Tmdb": "999"},
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 600_000_000_u64, "Played": false}
                    },
                    {
                        "Id": "ep-special",
                        "Type": "Episode",
                        "Name": "The Christmas Invasion",
                        "SeriesId": "show-2",
                        "SeriesName": "Doctor Who",
                        "ParentIndexNumber": 0,
                        "IndexNumber": 1,
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 100_000_000_u64}
                    },
                    {
                        "Id": "ep-no-name",
                        "Type": "Episode",
                        "SeriesName": "Severance",
                        "ParentIndexNumber": 2,
                        "IndexNumber": 4,
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 100_000_000_u64}
                    },
                    {
                        "Id": "ep-no-nums",
                        "Type": "Episode",
                        "SeriesName": "Severance",
                        "Name": "Pilot",
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 100_000_000_u64}
                    },
                    {
                        "Id": "ep-no-series",
                        "Type": "Episode",
                        "ParentIndexNumber": 1,
                        "IndexNumber": 2,
                        "Name": "Pilot",
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 100_000_000_u64}
                    },
                    {
                        "Id": "ep-name-only",
                        "Type": "Episode",
                        "Name": "Solo",
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 100_000_000_u64}
                    },
                    {
                        "Id": "ep-empty",
                        "Type": "Episode",
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 100_000_000_u64}
                    },
                    {
                        "Id": "film-1",
                        "Type": "Movie",
                        "Name": "Arrival",
                        "ProviderIds": {"Tmdb": "999"},
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 200_000_000_u64}
                    },
                    {
                        "Id": "ep-finished",
                        "Type": "Episode",
                        "Name": "Done",
                        "RunTimeTicks": 3_000_000_000_u64,
                        "UserData": {"PlaybackPositionTicks": 3_000_000_000_u64, "Played": true}
                    }
                ]
            }),
        )]);

        let items = server.resume_movies().unwrap();
        assert_eq!(items.len(), 8);
        assert_eq!(items[0].title, "Severance · S01E03 · In Perpetuity");
        assert!(items[0].is_episode());
        assert!(!items[0].is_series());
        assert_eq!(items[0].series_id.as_deref(), Some("show-1"));
        assert_eq!(items[0].season_number, Some(1));
        assert_eq!(items[0].episode_number, Some(3));
        assert_eq!(items[0].tmdb(), None);
        assert_eq!(items[0].key, "episode:tmdb:999");

        assert_eq!(
            items[1].title,
            "Doctor Who · S00E01 · The Christmas Invasion"
        );
        assert_eq!(items[1].season_number, Some(0));
        assert_eq!(items[1].episode_number, Some(1));

        assert_eq!(items[2].title, "Severance · S02E04");
        assert_eq!(items[3].title, "Severance · Pilot");
        assert_eq!(items[4].title, "S01E02 · Pilot");
        assert_eq!(items[5].title, "Solo");
        assert_eq!(items[6].title, "Untitled");

        assert_eq!(items[7].title, "Arrival");
        assert!(!items[7].is_episode());
        assert_eq!(items[7].tmdb(), Some(999));
        assert_ne!(items[0].key, items[7].key);

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 3);
        let (path, params) = request_parts(&requests[2].0);
        assert_eq!(path, "/base/UserItems/Resume");
        assert_eq!(param(&params, "IncludeItemTypes"), "Movie,Episode");
    }

    #[test]
    fn virtual_season_containers_recover_from_real_episodes_only() {
        let episodes = json!({"Items":[
            {"Id":"e3","SeriesId":"show","ParentIndexNumber":2,"SeasonId":"s2"},
            {"Id":"e1","SeriesId":"show","ParentIndexNumber":1,"Name":"Pilot"},
            {"Id":"e2","SeriesId":"show","ParentIndexNumber":1},
            {"Id":"missing","ParentIndexNumber":3,"IsMissing":true},
            {"Id":"virtual","ParentIndexNumber":4,"LocationType":"Virtual"},
            {"Id":"wrong","SeriesId":"other","ParentIndexNumber":5}
        ]});
        let (server, worker) = connect(vec![
            (
                200,
                json!({"Items":[{"Id":"s1","IndexNumber":1,"LocationType":"Virtual"}]}),
            ),
            (200, episodes.clone()),
            (200, episodes),
        ]);
        let seasons = server.seasons("show").unwrap();
        assert_eq!(seasons.len(), 2);
        assert_eq!(seasons[0].name, "Season 1");
        assert_eq!(seasons[1].id, "s2");
        let eps = server.episodes("show", &seasons[0].id).unwrap();
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0].title, "Pilot");
        let requests = worker.join().unwrap();
        let (_, params) = request_parts(&requests[4].0);
        assert_eq!(param(&params, "Season"), "1");
    }

    #[test]
    fn seasons_and_episodes_validate_ids_sort_specials_last_and_negotiate_episode_playback() {
        let series_id = "0123456789abcdef0123456789abcdef";
        let series_uuid = "01234567-89ab-cdef-0123-456789abcdef";
        let (server, worker) = connect(vec![
            (
                200,
                json!({
                    "Items": [
                        {"Id": "s2", "Type": "Season", "SeriesId": series_uuid, "IndexNumber": 2, "UserData": {"Played": false, "UnplayedItemCount": 3}},
                        {"Id": "s0", "Type": "Season", "SeriesId": series_id, "IndexNumber": 0},
                        {"Id": "s1", "Type": "Season", "SeriesId": series_id, "Name": "Season 1", "IndexNumber": 1, "UserData": {"Played": true, "UnplayedItemCount": 0}},
                        {"Id": "s1", "Type": "Season", "SeriesId": series_id, "Name": "Duplicate", "IndexNumber": 1},
                        {"Id": "s3-virt", "Type": "Season", "SeriesId": series_id, "IndexNumber": 3, "LocationType": "Virtual"},
                        {"Id": "not-season", "Type": "Movie", "Name": "Stray"},
                        {"Id": "wrong-series", "Type": "Season", "SeriesId": "other-show", "IndexNumber": 4},
                        {"Id": "../bad", "Type": "Season", "IndexNumber": 5}
                    ]
                }),
            ),
            (
                200,
                json!({
                    "Items": [
                        {
                            "Id": "ep1",
                            "Type": "Episode",
                            "Name": "Good News About Hell",
                            "SeriesId": series_uuid,
                            "ParentIndexNumber": 1,
                            "IndexNumber": 1,
                            "Overview": "Mark leads a team.",
                            "RunTimeTicks": 3_420_000_000_u64,
                            "UserData": {
                                "PlaybackPositionTicks": 650_000_000_u64,
                                "Played": false,
                                "LastPlayedDate": "2026-12-15T21:00:00Z"
                            },
                            "Chapters": [{"StartPositionTicks": 0, "Name": "Opening"}],
                            "MediaSources": [{
                                "Id": "ep1-src",
                                "Bitrate": 8_000_000,
                                "MediaStreams": [{"Type": "Video", "Height": 1080, "Codec": "h264"}]
                            }]
                        },
                        {
                            "Id": "ep2",
                            "Name": "Half Loop",
                            "ParentIndexNumber": 1,
                            "IndexNumber": 2,
                            "RunTimeTicks": 3_300_000_000_u64,
                            "UserData": {"PlaybackPositionTicks": 0, "Played": true}
                        },
                        {"Id": "ep1", "Type": "Episode", "Name": "Duplicate"},
                        {"Id": "ep3-virt", "Type": "Episode", "Name": "Unaired", "LocationType": "Virtual"},
                        {"Id": "ep-other", "Type": "Episode", "SeriesId": "other-show", "Name": "Wrong Show"},
                        {"Id": "season-row", "Type": "Season", "Name": "Season 1"},
                        {"Id": "../escape", "Type": "Episode", "Name": "Bad"}
                    ]
                }),
            ),
            (
                200,
                json!({
                    "PlaySessionId": "ep-session",
                    "MediaSources": [{
                        "Id": "ep1-src",
                        "Bitrate": 8_000_000,
                        "SupportsDirectPlay": true
                    }]
                }),
            ),
        ]);

        assert!(server.seasons("").is_err());
        assert!(server.seasons("../bad").is_err());
        assert!(server.episodes(series_id, "").is_err());
        assert!(server.episodes(series_id, "../bad").is_err());
        assert!(server.episodes("../bad", "s1").is_err());

        let seasons = server.seasons(series_id).unwrap();
        assert_eq!(
            seasons,
            vec![
                Season {
                    id: "s1".into(),
                    name: "Season 1".into(),
                    number: 1,
                    played: true,
                    unplayed_count: Some(0),
                },
                Season {
                    id: "s2".into(),
                    name: "Season 2".into(),
                    number: 2,
                    played: false,
                    unplayed_count: Some(3),
                },
                Season {
                    id: "s0".into(),
                    name: "Specials".into(),
                    number: 0,
                    played: false,
                    unplayed_count: None,
                },
            ]
        );

        let episodes = server.episodes(series_id, &seasons[0].id).unwrap();
        assert_eq!(episodes.len(), 2);

        let ep1 = &episodes[0];
        assert_eq!(ep1.id, "ep1");
        assert_eq!(ep1.title, "Good News About Hell");
        assert!(ep1.is_episode());
        assert!(!ep1.is_series());
        assert_eq!(ep1.series_id.as_deref(), Some(series_uuid));
        assert_eq!(ep1.season_number, Some(1));
        assert_eq!(ep1.episode_number, Some(1));
        assert!(!ep1.played);
        assert_eq!(ep1.resume, 65.0);
        assert_eq!(ep1.duration, 342.0);
        assert_eq!(ep1.sources.len(), 1);
        assert_eq!(ep1.chapters, vec![(0.0, "Opening".to_string())]);

        let ep2 = &episodes[1];
        assert_eq!(ep2.id, "ep2");
        assert_eq!(ep2.title, "Half Loop");
        assert!(ep2.is_episode());
        assert!(!ep2.is_series());
        assert_eq!(ep2.series_id.as_deref(), Some(series_id));
        assert_eq!(ep2.season_number, Some(1));
        assert_eq!(ep2.episode_number, Some(2));
        assert!(ep2.played);
        assert_eq!(ep2.resume, 0.0);

        let mut series_item = Movie::parse(
            &json!({"Id": series_id, "Type": "Series", "Name": "Severance"}),
            &server.id,
        )
        .unwrap();
        series_item.sources = ep1.sources.clone();
        assert!(
            server
                .negotiate_stream(
                    &series_item,
                    &ep1.sources[0],
                    StreamRequest {
                        mode: QualityMode::Auto,
                        max_bitrate_bps: None,
                        allow_conversion: false,
                    },
                )
                .is_err()
        );

        let offer = server
            .negotiate_stream(
                ep1,
                &ep1.sources[0],
                StreamRequest {
                    mode: QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: false,
                },
            )
            .unwrap();
        match offer {
            StreamOffer::Ready(stream) => {
                assert_eq!(stream.method, "DirectPlay");
                assert!(stream.url.contains("/base/Videos/ep1/stream?Static=true"));
                assert!(stream.url.contains("MediaSourceId=ep1-src"));
                assert!(stream.url.contains("PlaySessionId=ep-session"));
            }
            StreamOffer::ConversionRequired { .. } => panic!("DirectPlay episode should be ready"),
        }

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 5);

        let (seasons_path, seasons_params) = request_parts(&requests[2].0);
        assert_eq!(seasons_path, format!("/base/Shows/{series_id}/Seasons"));
        assert_eq!(param(&seasons_params, "UserId"), "me");
        assert_eq!(param(&seasons_params, "EnableUserData"), "true");

        let (ep_path, ep_params) = request_parts(&requests[3].0);
        assert_eq!(ep_path, format!("/base/Shows/{series_id}/Episodes"));
        assert_eq!(param(&ep_params, "UserId"), "me");
        assert_eq!(param(&ep_params, "SeasonId"), "s1");
        assert_eq!(param(&ep_params, "Fields"), MOVIE_FIELDS);
        assert_eq!(param(&ep_params, "EnableUserData"), "true");
        assert_eq!(param(&ep_params, "IsMissing"), "false");

        assert!(
            requests[4]
                .0
                .starts_with("POST /base/Items/ep1/PlaybackInfo ")
        );
        assert_eq!(requests[4].1["MediaSourceId"], "ep1-src");
        assert_eq!(requests[4].1["StartTimeTicks"], 650_000_000);
    }

    #[test]
    fn segments_parses_intro_and_outro_in_seconds_and_treats_404_as_empty() {
        let item_id = "82274b14afb449b69bc05b23d9def73f";
        let item_uuid = "82274b14-afb4-49b6-9bc0-5b23d9def73f";
        let (server, worker) = connect(vec![
            (
                200,
                json!({
                    "Items": [
                        {
                            "Id": "seg-outro",
                            "ItemId": item_uuid,
                            "Type": "Outro",
                            "StartTicks": 24_000_000_000_u64,
                            "EndTicks": 25_202_500_000_u64
                        },
                        {
                            "Id": "seg-intro",
                            "ItemId": item_uuid,
                            "Type": "Intro",
                            "StartTicks": 0,
                            "EndTicks": 455_000_000_u64
                        },
                        {
                            "Id": "seg-intro-dup",
                            "ItemId": item_id,
                            "Type": "Intro",
                            "StartTicks": 0,
                            "EndTicks": 455_000_000_u64
                        },
                        {
                            "Id": "seg-recap",
                            "ItemId": item_uuid,
                            "Type": "Recap",
                            "StartTicks": 0,
                            "EndTicks": 200_000_000_u64
                        },
                        {
                            "Id": "seg-commercial",
                            "ItemId": item_uuid,
                            "Type": "Commercial",
                            "StartTicks": 5_000_000_000_u64,
                            "EndTicks": 6_000_000_000_u64
                        },
                        {
                            "Id": "seg-preview",
                            "ItemId": item_uuid,
                            "Type": "Preview",
                            "StartTicks": 25_300_000_000_u64,
                            "EndTicks": 25_900_000_000_u64
                        },
                        {
                            "Id": "seg-wrong-item",
                            "ItemId": "00000000-0000-0000-0000-000000000001",
                            "Type": "Intro",
                            "StartTicks": 10_000_000,
                            "EndTicks": 20_000_000
                        },
                        {
                            "Id": "seg-neg",
                            "ItemId": item_uuid,
                            "Type": "Intro",
                            "StartTicks": -1,
                            "EndTicks": 100_000_000
                        },
                        {
                            "Id": "seg-zero",
                            "ItemId": item_uuid,
                            "Type": "Intro",
                            "StartTicks": 100_000_000,
                            "EndTicks": 100_000_000
                        },
                        {
                            "Id": "seg-reversed",
                            "ItemId": item_uuid,
                            "Type": "Outro",
                            "StartTicks": 200_000_000,
                            "EndTicks": 100_000_000
                        }
                    ],
                    "TotalRecordCount": 10
                }),
            ),
            (404, json!({})),
            (500, json!({"detail": "secret-stack-trace"})),
            (401, json!({})),
        ]);

        assert!(server.segments("").is_err());
        assert!(server.segments("../bad").is_err());

        let segments = server.segments(item_id).unwrap();
        assert_eq!(
            segments,
            vec![
                Segment {
                    credits: false,
                    start: 0.0,
                    end: 45.5,
                },
                Segment {
                    credits: true,
                    start: 2400.0,
                    end: 2520.25,
                },
            ]
        );

        assert!(server.segments("ep-no-segments").unwrap().is_empty());

        let err_500 = server.segments("ep-server-error").unwrap_err();
        assert!(!err_500.contains("secret"));
        assert!(err_500.contains("500"));

        assert!(server.segments("ep-unauth").is_err());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 6);
        let (path, params) = request_parts(&requests[2].0);
        assert_eq!(path, format!("/base/MediaSegments/{item_id}"));
        let types: Vec<&str> = params
            .iter()
            .filter(|(k, _)| k == "includeSegmentTypes")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(types, vec!["Intro", "Outro"]);
    }
}
