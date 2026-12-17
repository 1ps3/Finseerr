//! Seerr v1 discovery, search and movie recommendation endpoints.
use super::{INVALID, Seerr, credit, data, endpoint, field, send, status};
use reqwest::header::COOKIE;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone)]
pub struct Item {
    pub credit: super::Credit,
    pub genres: Vec<u32>,
    pub language: String,
    pub popularity: f64,
    pub backdrop: String,
    pub votes: u64,
    pub status: Option<String>,
    pub person: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    Trending,
    Movies,
    Tv,
    Upcoming,
    Recommendations(u64),
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Query {
    pub page: u32,
    pub sort: String,
    pub from: String,
    pub until: String,
    pub min_minutes: u32,
    pub max_minutes: u32,
    pub min_score: f64,
    pub min_votes: u32,
    pub max_votes: u32,
    pub language: String,
    pub genre: String,
    pub network: Option<u32>,
}

#[derive(Clone)]
pub struct Results {
    pub items: Vec<Item>,
    pub more: bool,
}

impl Seerr {
    pub fn discover(&self, feed: Feed, query: &Query) -> Result<Results, String> {
        let path = match feed {
            Feed::Trending => "api/v1/discover/trending".to_owned(),
            Feed::Movies => "api/v1/discover/movies".to_owned(),
            Feed::Tv => "api/v1/discover/tv".to_owned(),
            Feed::Upcoming => "api/v1/discover/movies/upcoming".to_owned(),
            Feed::Recommendations(0) => return Err("Missing TMDB identifier.".into()),
            Feed::Recommendations(id) => format!("api/v1/movie/{id}/recommendations"),
        };
        let params = query_params(feed, query);
        let url = endpoint(&self.base, &path);
        let mut request = self.client.get(url).header(COOKIE, &self.cookie);
        if !params.is_empty() {
            request = request.query(&params);
        }
        let raw = data(send(request)?)?;
        parse_results(&raw, feed, query.page)
    }

    // Seerr's text search has no network parameter. Check the original
    // networks on matching TV results only, never regional availability.
    pub fn on_network(&self, tmdb: u64, id: u32) -> Result<bool, String> {
        let show = self.get(&format!("tv/{tmdb}"))?;
        Ok(show["networks"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .any(|n| n["id"].as_u64() == Some(u64::from(id))))
    }

    pub fn search_titles(&self, text: &str, page: u32) -> Result<Results, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Results {
                items: Vec::new(),
                more: false,
            });
        }
        let page = page.max(1);
        let mut url = endpoint(&self.base, "api/v1/search");
        // Seerr's OpenAPI validator rejects unencoded RFC 3986 reserved characters
        // (including '+' from form-urlencoded spaces) in the `query` parameter.
        let query = format!("query={}&page={page}", percent_encode(text));
        url.set_query(Some(&query));
        let request = self.client.get(url).header(COOKIE, &self.cookie);
        let raw = data(send(request)?)?;
        parse_results(&raw, Feed::Trending, page)
    }

    pub fn search_people(&self, text: &str, page: u32) -> Result<Results, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Results {
                items: Vec::new(),
                more: false,
            });
        }
        let page = page.max(1);
        let mut url = endpoint(&self.base, "api/v1/search");
        let query = format!("query={}&page={page}", percent_encode(text));
        url.set_query(Some(&query));
        let request = self.client.get(url).header(COOKIE, &self.cookie);
        let raw = data(send(request)?)?;
        parse_people(&raw, page)
    }
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn sort_param(sort: &str, tv: bool) -> Option<&str> {
    let sort = sort.trim();
    if sort.is_empty() {
        return None;
    }
    if tv {
        match sort {
            "release_date.desc" | "primary_release_date.desc" => Some("first_air_date.desc"),
            "release_date.asc" | "primary_release_date.asc" => Some("first_air_date.asc"),
            "original_title.desc" => Some("original_name.desc"),
            "original_title.asc" => Some("original_name.asc"),
            other => Some(other),
        }
    } else {
        match sort {
            "first_air_date.desc" => Some("release_date.desc"),
            "first_air_date.asc" => Some("release_date.asc"),
            "original_name.desc" => Some("original_title.desc"),
            "original_name.asc" => Some("original_title.asc"),
            other => Some(other),
        }
    }
}

fn query_params(feed: Feed, query: &Query) -> Vec<(&'static str, String)> {
    let mut params = Vec::new();
    if query.page > 0 {
        params.push(("page", query.page.to_string()));
    }
    // Only /discover/movies and /discover/tv support filter and sort options.
    // On trending, upcoming and recommendations, `language` sets the response
    // locale rather than filtering by original language.
    let tv = match feed {
        Feed::Movies => false,
        Feed::Tv => true,
        Feed::Trending | Feed::Upcoming | Feed::Recommendations(_) => return params,
    };
    if tv && let Some(id) = query.network {
        params.push(("network", id.to_string()));
    }
    if let Some(sort) = sort_param(&query.sort, tv) {
        params.push(("sortBy", sort.to_owned()));
    }
    let (from_key, until_key) = if tv {
        ("firstAirDateGte", "firstAirDateLte")
    } else {
        ("primaryReleaseDateGte", "primaryReleaseDateLte")
    };
    let from = query.from.trim();
    if !from.is_empty() {
        params.push((from_key, from.to_owned()));
    }
    let until = query.until.trim();
    if !until.is_empty() {
        params.push((until_key, until.to_owned()));
    }
    if query.min_minutes > 0 {
        params.push(("withRuntimeGte", query.min_minutes.to_string()));
    }
    if query.max_minutes > 0 {
        params.push(("withRuntimeLte", query.max_minutes.to_string()));
    }
    if query.min_score.is_finite() && query.min_score > 0.0 {
        params.push(("voteAverageGte", query.min_score.min(10.0).to_string()));
    }
    if query.min_votes > 0 {
        params.push(("voteCountGte", query.min_votes.to_string()));
    }
    if query.max_votes > 0 {
        params.push(("voteCountLte", query.max_votes.to_string()));
    }
    let language = query.language.trim();
    if !language.is_empty() {
        params.push(("language", language.to_owned()));
    }
    let genre = query.genre.trim();
    if !genre.is_empty() {
        params.push(("genre", genre.to_owned()));
    }
    params
}

fn entry_is_tv(feed: Feed, entry: &Value) -> Option<bool> {
    let kind = field(entry, "mediaType");
    match feed {
        Feed::Trending => match kind {
            "movie" => Some(false),
            "tv" => Some(true),
            _ => None,
        },
        Feed::Tv => matches!(kind, "" | "tv").then_some(true),
        Feed::Movies | Feed::Upcoming | Feed::Recommendations(_) => {
            matches!(kind, "" | "movie").then_some(false)
        }
    }
}

fn parse_results(raw: &Value, feed: Feed, requested_page: u32) -> Result<Results, String> {
    let entries = raw["results"].as_array().ok_or(INVALID)?;
    let mut seen = HashSet::with_capacity(entries.len());
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(tv) = entry_is_tv(feed, entry) else {
            continue;
        };
        let Some(work) = credit(entry, tv) else {
            continue;
        };
        if !seen.insert((work.tv, work.tmdb)) {
            continue;
        }
        let genres = entry["genreIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| u32::try_from(g.as_u64()?).ok().filter(|&id| id > 0))
            .collect();
        let popularity = entry["popularity"]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        items.push(Item {
            credit: work,
            genres,
            language: field(entry, "originalLanguage").into(),
            popularity,
            backdrop: field(entry, "backdropPath").into(),
            votes: entry["voteCount"].as_u64().unwrap_or(0),
            status: status(&entry["mediaInfo"]),
            person: false,
        });
    }
    let page = raw["page"]
        .as_u64()
        .filter(|&p| p > 0)
        .unwrap_or(u64::from(requested_page.max(1)));
    let total_pages = raw["totalPages"].as_u64().unwrap_or(0);
    let more = !entries.is_empty() && page < total_pages;
    Ok(Results { items, more })
}

fn parse_people(raw: &Value, requested_page: u32) -> Result<Results, String> {
    let entries = raw["results"].as_array().ok_or(INVALID)?;
    let mut seen = HashSet::with_capacity(entries.len());
    let mut items = Vec::new();
    for entry in entries {
        if field(entry, "mediaType") != "person" {
            continue;
        }
        let Some(id) = entry["id"].as_u64().filter(|&id| id > 0) else {
            continue;
        };
        let name = field(entry, "name").trim();
        if name.is_empty() || !seen.insert(id) {
            continue;
        }
        let known_for: Vec<&str> = entry["knownFor"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| {
                let t = field(k, "title").trim();
                let n = field(k, "name").trim();
                let pick = if !t.is_empty() { t } else { n };
                (!pick.is_empty()).then_some(pick)
            })
            .take(3)
            .collect();
        let role = field(entry, "knownForDepartment").trim();
        let popularity = entry["popularity"]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        items.push(Item {
            credit: super::Credit {
                tmdb: id,
                tv: false,
                title: name.into(),
                role: if role.is_empty() {
                    "Actor".into()
                } else {
                    role.into()
                },
                crew_role: String::new(),
                acting: false,
                crew: false,
                date: String::new(),
                poster: field(entry, "profilePath").into(),
                overview: known_for.join(", "),
                score: None,
            },
            genres: Vec::new(),
            language: String::new(),
            popularity,
            backdrop: String::new(),
            votes: 0,
            status: None,
            person: true,
        });
    }
    let page = raw["page"]
        .as_u64()
        .filter(|&p| p > 0)
        .unwrap_or(u64::from(requested_page.max(1)));
    let total_pages = raw["totalPages"].as_u64().unwrap_or(0);
    let more = !entries.is_empty() && page < total_pages;
    Ok(Results { items, more })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seerr::tests::mock;
    use reqwest::Url;
    use serde_json::json;

    fn request_target(head: &str) -> &str {
        let line = head.lines().next().unwrap();
        line.split_whitespace().nth(1).unwrap()
    }

    fn request_url(head: &str) -> Url {
        let target = request_target(head);
        Url::parse(&format!("http://localhost{target}")).unwrap()
    }

    fn query_pairs(head: &str) -> Vec<(String, String)> {
        request_url(head)
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn search_uses_original_network_not_current_streaming_service() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (200, "", json!({"networks":[{"id":213},{"id":2739}]})),
            (
                200,
                "",
                json!({"networks":[{"id":213}],"watchProviders":[{"id":2739}]}),
            ),
        ]);
        let client = Seerr::login(&url, "tester", "test", false).unwrap();
        assert!(client.on_network(1, 2739).unwrap());
        assert!(!client.on_network(2, 2739).unwrap());
        assert_eq!(
            request_target(&worker.join().unwrap()[3].0),
            "/seerr/api/v1/tv/1"
        );
    }

    #[test]
    fn parse_trending_skips_non_media_dedups_and_maps_fields() {
        let raw = json!({
            "page": 1,
            "totalPages": 4,
            "totalResults": 80,
            "results": [
                {
                    "id": 10,
                    "mediaType": "movie",
                    "title": "Arrival",
                    "releaseDate": "2016-11-10",
                    "voteAverage": 7.6,
                    "voteCount": 17500,
                    "posterPath": "/poster.jpg",
                    "backdropPath": "/backdrop.jpg",
                    "overview": "First contact.",
                    "genreIds": [18, 878, 0, -4],
                    "originalLanguage": "en",
                    "popularity": 88.5,
                    "mediaInfo": {"status": 5}
                },
                {
                    "id": 10,
                    "mediaType": "movie",
                    "title": "Arrival Duplicate"
                },
                {
                    "id": 10,
                    "mediaType": "tv",
                    "originalName": "Dark",
                    "firstAirDate": "2017-12-01",
                    "voteAverage": 8.4,
                    "voteCount": 0,
                    "genreIds": [18, 9648],
                    "originalLanguage": "de",
                    "popularity": 64.25,
                    "mediaInfo": {"status4k": 2}
                },
                {
                    "id": 99,
                    "mediaType": "person",
                    "name": "Actor"
                },
                {
                    "id": 50,
                    "mediaType": "collection",
                    "title": "Trilogy"
                },
                {
                    "id": 0,
                    "mediaType": "movie",
                    "title": "Bad ID"
                }
            ]
        });

        let parsed = parse_results(&raw, Feed::Trending, 1).unwrap();
        assert!(parsed.more);
        assert_eq!(parsed.items.len(), 2);

        let movie = &parsed.items[0];
        assert_eq!(movie.credit.tmdb, 10);
        assert!(!movie.credit.tv);
        assert_eq!(movie.credit.title, "Arrival");
        assert_eq!(movie.credit.date, "2016-11-10");
        assert_eq!(movie.credit.score, Some(7.6));
        assert_eq!(movie.credit.poster, "/poster.jpg");
        assert_eq!(movie.credit.overview, "First contact.");
        assert_eq!(movie.genres, [18, 878]);
        assert_eq!(movie.language, "en");
        assert_eq!(movie.popularity, 88.5);
        assert_eq!(movie.backdrop, "/backdrop.jpg");
        assert_eq!(movie.votes, 17500);
        assert_eq!(movie.status.as_deref(), Some("Available on Seerr"));

        let show = &parsed.items[1];
        assert_eq!(show.credit.tmdb, 10);
        assert!(show.credit.tv);
        assert_eq!(show.credit.title, "Dark");
        assert_eq!(show.credit.date, "2017-12-01");
        assert!(show.credit.score.is_none());
        assert_eq!(show.genres, [18, 9648]);
        assert_eq!(show.language, "de");
        assert_eq!(show.popularity, 64.25);
        assert_eq!(show.votes, 0);
        assert_eq!(show.status.as_deref(), Some("Requested (4K)"));

        let last = parse_results(
            &json!({"page": 4, "totalPages": 4, "results": [{"id": 1, "title": "End"}]}),
            Feed::Movies,
            4,
        )
        .unwrap();
        assert!(!last.more);
        assert_eq!(last.items.len(), 1);

        let empty = parse_results(
            &json!({"page": 1, "totalPages": 5, "results": []}),
            Feed::Movies,
            1,
        )
        .unwrap();
        assert!(!empty.more);
        assert!(empty.items.is_empty());

        assert!(parse_results(&json!({"page": 1}), Feed::Movies, 1).is_err());
    }

    #[test]
    fn query_params_omit_defaults_and_remap_date_fields_per_type() {
        let empty = Query::default();
        for feed in [
            Feed::Trending,
            Feed::Movies,
            Feed::Tv,
            Feed::Upcoming,
            Feed::Recommendations(550),
        ] {
            assert!(query_params(feed, &empty).is_empty());
        }

        let full = Query {
            page: 2,
            sort: "release_date.desc".into(),
            from: "2020-01-01".into(),
            until: "2025-12-31".into(),
            min_minutes: 90,
            max_minutes: 180,
            min_score: 7.5,
            min_votes: 200,
            max_votes: 5000,
            language: "ja".into(),
            genre: "28,12".into(),
            network: Some(2739),
        };

        assert_eq!(
            query_params(Feed::Movies, &full),
            [
                ("page", "2".into()),
                ("sortBy", "release_date.desc".into()),
                ("primaryReleaseDateGte", "2020-01-01".into()),
                ("primaryReleaseDateLte", "2025-12-31".into()),
                ("withRuntimeGte", "90".into()),
                ("withRuntimeLte", "180".into()),
                ("voteAverageGte", "7.5".into()),
                ("voteCountGte", "200".into()),
                ("voteCountLte", "5000".into()),
                ("language", "ja".into()),
                ("genre", "28,12".into()),
            ]
        );

        assert_eq!(
            query_params(Feed::Tv, &full),
            [
                ("page", "2".into()),
                ("network", "2739".into()),
                ("sortBy", "first_air_date.desc".into()),
                ("firstAirDateGte", "2020-01-01".into()),
                ("firstAirDateLte", "2025-12-31".into()),
                ("withRuntimeGte", "90".into()),
                ("withRuntimeLte", "180".into()),
                ("voteAverageGte", "7.5".into()),
                ("voteCountGte", "200".into()),
                ("voteCountLte", "5000".into()),
                ("language", "ja".into()),
                ("genre", "28,12".into()),
            ]
        );

        for feed in [Feed::Trending, Feed::Upcoming, Feed::Recommendations(550)] {
            assert_eq!(query_params(feed, &full), [("page", "2".into())]);
        }

        for sort in ["popularity.desc", "vote_average.desc"] {
            let query = Query {
                sort: sort.into(),
                ..Default::default()
            };
            assert_eq!(
                query_params(Feed::Movies, &query),
                [("sortBy", sort.into())]
            );
            assert_eq!(query_params(Feed::Tv, &query), [("sortBy", sort.into())]);
        }

        let edge = Query {
            sort: "   ".into(),
            from: " ".into(),
            min_score: f64::NAN,
            ..Default::default()
        };
        assert!(query_params(Feed::Movies, &edge).is_empty());

        let negative = Query {
            min_score: -3.0,
            ..Default::default()
        };
        assert!(query_params(Feed::Movies, &negative).is_empty());
    }

    #[test]
    fn discover_network_requests_and_auth_against_local_mock() {
        let (url, worker) = mock(vec![
            (
                200,
                "Set-Cookie: _csrf=fixture\r\nSet-Cookie: XSRF-TOKEN=challenge\r\n",
                json!({"initialized": true}),
            ),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly; Path=/\r\n",
                json!({"id": 5}),
            ),
            (200, "", json!({"id": 5})),
            (
                200,
                "",
                json!({
                    "page": 1,
                    "totalPages": 3,
                    "results": [
                        {
                            "id": 11,
                            "mediaType": "movie",
                            "title": "Dune",
                            "releaseDate": "2021-10-22",
                            "voteAverage": 7.8,
                            "voteCount": 12000,
                            "posterPath": "/dune.jpg",
                            "backdropPath": "/dune-bg.jpg",
                            "genreIds": [878, 12],
                            "originalLanguage": "en",
                            "popularity": 150.0,
                            "mediaInfo": {"status": 5}
                        },
                        {
                            "id": 44,
                            "mediaType": "person",
                            "name": "Ignored Person"
                        },
                        {
                            "id": 12,
                            "mediaType": "tv",
                            "name": "Severance",
                            "firstAirDate": "2022-02-18",
                            "voteAverage": 8.4,
                            "voteCount": 2100,
                            "genreIds": [18, 9648],
                            "originalLanguage": "en",
                            "popularity": 120.5
                        }
                    ]
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 2,
                    "totalPages": 2,
                    "results": [
                        {
                            "id": 21,
                            "mediaType": "movie",
                            "title": "Blade Runner 2049",
                            "releaseDate": "2017-10-04",
                            "voteAverage": 7.6,
                            "voteCount": 13400,
                            "genreIds": [878, 18],
                            "originalLanguage": "en",
                            "popularity": 95.2,
                            "backdropPath": "/br.jpg",
                            "mediaInfo": {"status": 3}
                        }
                    ]
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 1,
                    "totalPages": 2,
                    "results": [
                        {
                            "id": 31,
                            "mediaType": "tv",
                            "name": "Moving",
                            "firstAirDate": "2023-08-09",
                            "voteAverage": 8.5,
                            "voteCount": 420,
                            "genreIds": [18, 10765],
                            "originalLanguage": "ko",
                            "popularity": 71.0,
                            "mediaInfo": {"status": 4}
                        }
                    ]
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 3,
                    "totalPages": 5,
                    "results": [
                        {
                            "id": 41,
                            "mediaType": "movie",
                            "title": "Next Year",
                            "releaseDate": "2027-07-01",
                            "popularity": 30.0
                        }
                    ]
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 2,
                    "totalPages": 2,
                    "results": [
                        {
                            "id": 51,
                            "mediaType": "movie",
                            "title": "Se7en",
                            "releaseDate": "1995-09-22",
                            "voteAverage": 8.4,
                            "voteCount": 20500,
                            "genreIds": [80, 9648, 53],
                            "originalLanguage": "en",
                            "popularity": 80.1,
                            "mediaInfo": {"status": 2}
                        }
                    ]
                }),
            ),
        ]);

        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();

        let trending = seerr.discover(Feed::Trending, &Query::default()).unwrap();
        assert!(trending.more);
        assert_eq!(trending.items.len(), 2);
        assert_eq!(trending.items[0].credit.title, "Dune");
        assert!(!trending.items[0].credit.tv);
        assert_eq!(
            trending.items[0].status.as_deref(),
            Some("Available on Seerr")
        );
        assert_eq!(trending.items[1].credit.title, "Severance");
        assert!(trending.items[1].credit.tv);
        assert_eq!(trending.items[1].status, None);

        let movies = seerr
            .discover(
                Feed::Movies,
                &Query {
                    page: 2,
                    sort: "release_date.desc".into(),
                    from: "2015-01-01".into(),
                    until: "2024-12-31".into(),
                    min_minutes: 90,
                    max_minutes: 180,
                    min_score: 7.5,
                    min_votes: 500,
                    max_votes: 0,
                    language: "en".into(),
                    genre: "878,18".into(),
                    network: None,
                },
            )
            .unwrap();
        assert!(!movies.more);
        assert_eq!(movies.items.len(), 1);
        assert_eq!(movies.items[0].credit.tmdb, 21);
        assert_eq!(movies.items[0].backdrop, "/br.jpg");
        assert_eq!(movies.items[0].status.as_deref(), Some("Processing"));

        let tv = seerr
            .discover(
                Feed::Tv,
                &Query {
                    sort: "release_date.desc".into(),
                    from: "2022-01-01".into(),
                    until: "2026-01-01".into(),
                    min_score: 8.0,
                    language: "ko".into(),
                    genre: "18".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(tv.more);
        assert_eq!(tv.items.len(), 1);
        assert!(tv.items[0].credit.tv);
        assert_eq!(tv.items[0].language, "ko");
        assert_eq!(
            tv.items[0].status.as_deref(),
            Some("Partially available on Seerr")
        );

        let upcoming = seerr
            .discover(
                Feed::Upcoming,
                &Query {
                    page: 3,
                    language: "ja".into(),
                    sort: "vote_average.desc".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(upcoming.more);
        assert_eq!(upcoming.items[0].credit.tmdb, 41);

        let recs = seerr
            .discover(
                Feed::Recommendations(550),
                &Query {
                    page: 2,
                    genre: "18".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!recs.more);
        assert_eq!(recs.items[0].credit.title, "Se7en");
        assert_eq!(recs.items[0].votes, 20500);
        assert_eq!(recs.items[0].status.as_deref(), Some("Requested"));

        assert!(
            seerr
                .discover(Feed::Recommendations(0), &Query::default())
                .is_err()
        );

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 8);
        assert!(
            requests[3]
                .0
                .starts_with("GET /seerr/api/v1/discover/trending HTTP/1.1\r\n")
        );

        let movies_url = request_url(&requests[4].0);
        assert_eq!(movies_url.path(), "/seerr/api/v1/discover/movies");
        let movie_pairs = query_pairs(&requests[4].0);
        let movie_refs: Vec<(&str, &str)> = movie_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            movie_refs,
            [
                ("page", "2"),
                ("sortBy", "release_date.desc"),
                ("primaryReleaseDateGte", "2015-01-01"),
                ("primaryReleaseDateLte", "2024-12-31"),
                ("withRuntimeGte", "90"),
                ("withRuntimeLte", "180"),
                ("voteAverageGte", "7.5"),
                ("voteCountGte", "500"),
                ("language", "en"),
                ("genre", "878,18"),
            ]
        );

        let tv_url = request_url(&requests[5].0);
        assert_eq!(tv_url.path(), "/seerr/api/v1/discover/tv");
        let tv_pairs = query_pairs(&requests[5].0);
        let tv_refs: Vec<(&str, &str)> = tv_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            tv_refs,
            [
                ("sortBy", "first_air_date.desc"),
                ("firstAirDateGte", "2022-01-01"),
                ("firstAirDateLte", "2026-01-01"),
                ("voteAverageGte", "8"),
                ("language", "ko"),
                ("genre", "18"),
            ]
        );

        assert!(
            requests[6]
                .0
                .starts_with("GET /seerr/api/v1/discover/movies/upcoming?page=3 HTTP/1.1\r\n")
        );
        assert!(
            requests[7]
                .0
                .starts_with("GET /seerr/api/v1/movie/550/recommendations?page=2 HTTP/1.1\r\n")
        );

        for (head, _) in &requests[3..] {
            assert!(head.contains("connect.sid=s%3Atest"));
            assert!(!head.to_lowercase().contains("x-xsrf-token:"));
        }
    }

    #[test]
    fn discover_rejects_http_errors_redirects_and_malformed_payloads() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized": true})),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly\r\n",
                json!({"id": 5}),
            ),
            (200, "", json!({"id": 5})),
            (401, "", json!({"message": "secret auth detail"})),
            (
                307,
                "Location: /elsewhere\r\n",
                json!({"message": "redirect detail"}),
            ),
            (500, "", json!({"message": "internal stack trace"})),
            (200, "", json!({"page": 1, "totalPages": 1})),
        ]);

        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();

        let query = Query::default();
        let auth = seerr.discover(Feed::Trending, &query).err().unwrap();
        assert!(auth.contains("sign-in"));
        assert!(!auth.contains("secret auth detail"));

        let redirect = seerr.discover(Feed::Movies, &query).err().unwrap();
        assert!(redirect.contains("redirected"));
        assert!(!redirect.contains("redirect detail"));

        let server = seerr.discover(Feed::Tv, &query).err().unwrap();
        assert!(server.contains("HTTP 500"));
        assert!(!server.contains("internal stack trace"));

        let bad_json = seerr.discover(Feed::Upcoming, &query).err().unwrap();
        assert_eq!(bad_json, INVALID);

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 7);
    }

    #[test]
    fn percent_encode_preserves_unreserved_and_escapes_reserved_bytes() {
        assert_eq!(percent_encode("Az09-._~"), "Az09-._~");
        let expected = "a%20b%2Bc%28d%29%21%2A%27%26%3D%3A";
        assert_eq!(percent_encode("a b+c(d)!*'&=:"), expected);
        assert_eq!(percent_encode("Nørreby"), "N%C3%B8rreby");
    }

    #[test]
    fn search_titles_encodes_query_filters_media_and_paginates_against_local_mock() {
        let (url, worker) = mock(vec![
            (
                200,
                "Set-Cookie: _csrf=fixture\r\nSet-Cookie: XSRF-TOKEN=challenge\r\n",
                json!({"initialized": true}),
            ),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly; Path=/\r\n",
                json!({"id": 5}),
            ),
            (200, "", json!({"id": 5})),
            (
                200,
                "",
                json!({
                    "page": 1,
                    "totalPages": 3,
                    "totalResults": 42,
                    "results": [
                        {
                            "id": 99000031,
                            "mediaType": "movie",
                            "title": "The Glass Harbour",
                            "releaseDate": "2026-09-12",
                            "voteAverage": 7.9,
                            "voteCount": 750,
                            "posterPath": "/poster-1.jpg",
                            "backdropPath": "/backdrop.jpg",
                            "overview": "Harbour pilot.",
                            "genreIds": [27, 18, 0, -2],
                            "originalLanguage": "en",
                            "popularity": 80.5,
                            "mediaInfo": {"status": 2}
                        },
                        {
                            "id": 99000031,
                            "mediaType": "movie",
                            "title": "The Glass Harbour Duplicate"
                        },
                        {
                            "id": 7001,
                            "mediaType": "person",
                            "name": "Elena Park",
                            "knownFor": []
                        },
                        {
                            "id": 500,
                            "mediaType": "collection",
                            "title": "Harbour Collection"
                        },
                        {
                            "id": 99000031,
                            "mediaType": "tv",
                            "originalName": "Glass Harbour: The Series",
                            "firstAirDate": "2025-04-01",
                            "voteAverage": 8.3,
                            "voteCount": 0,
                            "genreIds": [18, 9648],
                            "originalLanguage": "da",
                            "popularity": 52.0,
                            "mediaInfo": {"status4k": 5}
                        },
                        {
                            "id": 0,
                            "mediaType": "movie",
                            "title": "Bad ID"
                        },
                        {
                            "id": 77,
                            "title": "Missing Media Type"
                        }
                    ]
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 2,
                    "totalPages": 2,
                    "totalResults": 21,
                    "results": [
                        {
                            "id": 99000003,
                            "mediaType": "movie",
                            "title": "Signals from Nørreby",
                            "releaseDate": "2023-09-12",
                            "voteAverage": 7.8,
                            "voteCount": 321,
                            "posterPath": "/poster-2.jpg",
                            "backdropPath": "/backdrop.jpg",
                            "genreIds": [18],
                            "originalLanguage": "da",
                            "popularity": 60.0,
                            "mediaInfo": {"status": 5}
                        }
                    ]
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 1,
                    "totalPages": 1,
                    "totalResults": 0,
                    "results": []
                }),
            ),
            (
                200,
                "",
                json!({
                    "page": 1,
                    "totalPages": 2,
                    "totalResults": 25,
                    "results": [
                        {
                            "id": 7001,
                            "mediaType": "person",
                            "name": "Elena Park"
                        }
                    ]
                }),
            ),
        ]);

        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();

        let empty = seerr.search_titles("", 1).unwrap();
        assert!(empty.items.is_empty());
        assert!(!empty.more);

        let blank = seerr.search_titles("   \t\n ", 2).unwrap();
        assert!(blank.items.is_empty());
        assert!(!blank.more);

        let query = "  The Glass Harbour (2026)! + *'s & a=b  ";
        let first = seerr.search_titles(query, 0).unwrap();
        assert!(first.more);
        assert_eq!(first.items.len(), 2);

        let movie = &first.items[0];
        assert_eq!(movie.credit.tmdb, 99000031);
        assert!(!movie.credit.tv);
        assert_eq!(movie.credit.title, "The Glass Harbour");
        assert_eq!(movie.credit.date, "2026-09-12");
        assert_eq!(movie.credit.score, Some(7.9));
        assert_eq!(movie.credit.poster, "/poster-1.jpg");
        assert_eq!(movie.credit.overview, "Harbour pilot.");
        assert_eq!(movie.genres, [27, 18]);
        assert_eq!(movie.language, "en");
        assert_eq!(movie.popularity, 80.5);
        assert_eq!(movie.backdrop, "/backdrop.jpg");
        assert_eq!(movie.votes, 750);
        assert_eq!(movie.status.as_deref(), Some("Requested"));

        let show = &first.items[1];
        assert_eq!(show.credit.tmdb, 99000031);
        assert!(show.credit.tv);
        assert_eq!(show.credit.title, "Glass Harbour: The Series");
        assert_eq!(show.credit.date, "2025-04-01");
        assert!(show.credit.score.is_none());
        assert_eq!(show.genres, [18, 9648]);
        assert_eq!(show.language, "da");
        assert_eq!(show.popularity, 52.0);
        assert_eq!(show.votes, 0);
        let available_4k = Some("Available on Seerr (4K)");
        assert_eq!(show.status.as_deref(), available_4k);

        let unicode = "Signals from Nørreby";
        let second = seerr.search_titles(unicode, 2).unwrap();
        assert!(!second.more);
        assert_eq!(second.items.len(), 1);
        assert_eq!(second.items[0].credit.title, unicode);
        let available = Some("Available on Seerr");
        assert_eq!(second.items[0].status.as_deref(), available);

        let missing = seerr.search_titles("Missing Title", 1).unwrap();
        assert!(!missing.more);
        assert!(missing.items.is_empty());

        let people_only = seerr.search_titles("Elena Park", 1).unwrap();
        assert!(people_only.more);
        assert!(people_only.items.is_empty());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 7);

        let first_target = request_target(&requests[3].0);
        let encoded = "The%20Glass%20Harbour%20%282026%29%21%20%2B%20%2A%27s%20%26%20a%3Db";
        let expected_first = format!("/seerr/api/v1/search?query={encoded}&page=1");
        assert_eq!(first_target, expected_first);
        assert!(!first_target.contains('+'));
        let first_pairs = query_pairs(&requests[3].0);
        assert_eq!(
            first_pairs,
            [
                ("query".to_owned(), query.trim().to_owned()),
                ("page".to_owned(), "1".to_owned()),
            ]
        );

        let second_target = request_target(&requests[4].0);
        let expected_second = "/seerr/api/v1/search?query=Signals%20from%20N%C3%B8rreby&page=2";
        assert_eq!(second_target, expected_second);
        let second_pairs = query_pairs(&requests[4].0);
        assert_eq!(
            second_pairs,
            [
                ("query".to_owned(), unicode.to_owned()),
                ("page".to_owned(), "2".to_owned()),
            ]
        );

        let missing_target = request_target(&requests[5].0);
        let expected_missing = "/seerr/api/v1/search?query=Missing%20Title&page=1";
        assert_eq!(missing_target, expected_missing);

        let person_target = request_target(&requests[6].0);
        let expected_person = "/seerr/api/v1/search?query=Elena%20Park&page=1";
        assert_eq!(person_target, expected_person);

        for (head, _) in &requests[3..] {
            assert!(head.contains("connect.sid=s%3Atest"));
            assert!(!head.to_lowercase().contains("x-xsrf-token:"));
        }
    }

    #[test]
    fn search_titles_rejects_http_errors_redirects_and_malformed_payloads() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized": true})),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly\r\n",
                json!({"id": 5}),
            ),
            (200, "", json!({"id": 5})),
            (401, "", json!({"message": "secret auth detail"})),
            (400, "", json!({"message": "raw validation detail"})),
            (
                307,
                "Location: /elsewhere\r\n",
                json!({"message": "redirect detail"}),
            ),
            (500, "", json!({"message": "internal stack trace"})),
            (200, "", json!({"page": 1, "totalPages": 1})),
        ]);

        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();

        let auth = seerr.search_titles("Glass", 1).err().unwrap();
        assert!(auth.contains("sign-in"));
        assert!(!auth.contains("secret auth detail"));

        let bad_request = seerr.search_titles("Glass", 1).err().unwrap();
        assert!(bad_request.contains("HTTP 400"));
        assert!(!bad_request.contains("raw validation detail"));

        let redirect = seerr.search_titles("Glass", 1).err().unwrap();
        assert!(redirect.contains("redirected"));
        assert!(!redirect.contains("redirect detail"));

        let server = seerr.search_titles("Glass", 1).err().unwrap();
        assert!(server.contains("HTTP 500"));
        assert!(!server.contains("internal stack trace"));

        let bad_json = seerr.search_titles("Glass", 1).err().unwrap();
        assert_eq!(bad_json, INVALID);

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 8);
    }
}
