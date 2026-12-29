//! Jellyfin Favorites sync for FinSeerr Watchlist.
use super::*;
use std::collections::HashSet;

impl Server {
    /// Fetches the signed-in user's Jellyfin Favorites (Movies and Series),
    /// paginated cleanly and deduplicated by Jellyfin item ID.
    pub fn favorite_items(&self) -> Result<Vec<Movie>, String> {
        const FAVORITE_PAGE_LIMIT: usize = 1000;
        const FAVORITE_MAX_PAGES: usize = 8;

        let mut favorites = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut offset = 0usize;

        for _ in 0..FAVORITE_MAX_PAGES {
            let reply = data(self.api.request(Method::GET, "Items").query(&[
                ("UserId", self.user.as_str()),
                ("Filters", "IsFavorite"),
                ("IncludeItemTypes", "Movie,Series"),
                ("Recursive", "true"),
                ("CollapseBoxSetItems", "false"),
                ("Fields", MOVIE_FIELDS),
                ("EnableUserData", "true"),
                ("EnableTotalRecordCount", "true"),
                ("EnableImages", "true"),
                ("EnableImageTypes", "Primary,Backdrop,Thumb"),
                ("ImageTypeLimit", "1"),
                ("SortBy", "SortName"),
                ("StartIndex", &offset.to_string()),
                ("Limit", &FAVORITE_PAGE_LIMIT.to_string()),
            ]))?;
            let raw_items = reply["Items"].as_array().ok_or(INVALID)?;
            if raw_items.is_empty() {
                break;
            }
            if raw_items.len() > FAVORITE_PAGE_LIMIT {
                return Err(INVALID.into());
            }
            let before = seen_ids.len();
            for item in raw_items {
                let id = field(item, "Id");
                if !valid_id(id) || !seen_ids.insert(id.to_owned()) {
                    continue;
                }
                if !matches!(field(item, "Type"), "" | "Movie" | "Series") {
                    continue;
                }
                if let Ok(movie) = Movie::parse(item, &self.id) {
                    favorites.push(movie);
                }
            }
            if seen_ids.len() == before {
                break;
            }
            offset += raw_items.len();
            if reply["TotalRecordCount"]
                .as_u64()
                .map_or(raw_items.len() < FAVORITE_PAGE_LIMIT, |total| {
                    offset as u64 >= total
                })
            {
                break;
            }
        }
        Ok(favorites)
    }

    /// Marks or unmarks a Jellyfin item as a Favorite for the signed-in user.
    #[allow(dead_code)]
    pub fn set_favorite(&self, item_id: &str, favorite: bool) -> Result<(), String> {
        if !valid_id(item_id) || !valid_id(&self.user) {
            return Err(INVALID.into());
        }
        let method = if favorite {
            Method::POST
        } else {
            Method::DELETE
        };
        let path = format!("Users/{}/FavoriteItems/{item_id}", self.user);
        response(self.api.request(method, &path))?;
        Ok(())
    }

    /// Finds Jellyfin `Series` item IDs matching a TMDB ID (or an exact
    /// normalized title match when `tmdb == 0`).
    #[allow(dead_code)]
    pub fn series_ids_by_tmdb(&self, tmdb: u64, title: &str) -> Result<Vec<String>, String> {
        const SERIES_PAGE_LIMIT: usize = 64;
        const SERIES_MAX_PAGES: usize = 64;

        fn normalize_series_title(title: &str) -> String {
            title
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
                .join(" ")
        }

        let title = title.trim();
        if tmdb == 0 && title.is_empty() {
            return Ok(Vec::new());
        }
        let normalized_title = (tmdb == 0).then(|| normalize_series_title(title));
        let provider = (tmdb != 0).then(|| format!("Tmdb.{tmdb}"));

        let mut filters: Vec<(&str, &str)> = vec![
            ("IncludeItemTypes", "Series"),
            ("Recursive", "true"),
            ("CollapseBoxSetItems", "false"),
            ("Fields", "ProviderIds"),
            ("EnableImages", "false"),
        ];
        if !title.is_empty() {
            filters.push(("SearchTerm", title));
        }
        if let Some(provider) = provider.as_deref() {
            filters.push(("HasTmdbId", "true"));
            filters.push(("AnyProviderIdEquals", provider));
        }

        let mut matched = Vec::new();
        let mut seen = HashSet::new();
        let mut offset = 0usize;

        for _ in 0..SERIES_MAX_PAGES {
            let reply = data(
                self.api
                    .request(Method::GET, "Items")
                    .query(&filters)
                    .query(&[
                        ("UserId", self.user.as_str()),
                        ("EnableUserData", "true"),
                        ("EnableTotalRecordCount", "true"),
                        ("StartIndex", &offset.to_string()),
                        ("Limit", &SERIES_PAGE_LIMIT.to_string()),
                    ]),
            )?;
            let items = reply["Items"].as_array().ok_or(INVALID)?;
            if items.is_empty() {
                break;
            }
            if items.len() > SERIES_PAGE_LIMIT {
                return Err(INVALID.into());
            }
            let before = seen.len();
            for item in items {
                let id = field(item, "Id");
                if !valid_id(id) || !seen.insert(id.to_owned()) {
                    continue;
                }
                if field(item, "Type") != "Series" {
                    continue;
                }
                let is_match = if tmdb != 0 {
                    provider_tmdb(item) == Some(tmdb)
                } else {
                    normalized_title.as_deref().is_some_and(|expected| {
                        !expected.is_empty()
                            && normalize_series_title(field(item, "Name")) == expected
                    })
                };
                if is_match {
                    matched.push(id.to_owned());
                }
            }
            if seen.len() == before {
                return Err(
                    "Jellyfin returned a repeated or invalid results page. Refresh and try again."
                        .into(),
                );
            }
            offset += items.len();
            if reply["TotalRecordCount"]
                .as_u64()
                .map_or(items.len() < SERIES_PAGE_LIMIT, |total| {
                    offset as u64 >= total
                })
            {
                break;
            }
        }
        Ok(matched)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{credentials, mock};
    use super::*;

    #[test]
    fn favorite_items_paginates_deduplicates_and_filters_types() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            (
                200,
                json!({
                    "TotalRecordCount": 6,
                    "Items": [
                        {"Id": "m1", "Type": "Movie", "Name": "Arrival", "ProviderIds": {"Tmdb": "329865"}},
                        {"Id": "s1", "Type": "Series", "Name": "Severance", "ProviderIds": {"Tmdb": "95396"}},
                        {"Id": "ep1", "Type": "Episode", "Name": "Good News About Hell", "SeriesId": "s1"}
                    ]
                }),
            ),
            (
                200,
                json!({
                    "TotalRecordCount": 6,
                    "Items": [
                        {"Id": "m1", "Type": "Movie", "Name": "Arrival", "ProviderIds": {"Tmdb": "329865"}},
                        {"Id": "../bad", "Type": "Movie", "Name": "Bad"},
                        {"Id": "m2", "Type": "Movie", "Name": "Dune", "ProviderIds": {"Tmdb": "438631"}}
                    ]
                }),
            ),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let items = server.favorite_items().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].id, "m1");
        assert!(!items[0].is_series());
        assert_eq!(items[0].tmdb(), Some(329865));
        assert_eq!(items[0].account(), server.id);

        assert_eq!(items[1].id, "s1");
        assert!(items[1].is_series());
        assert_eq!(items[1].tmdb(), Some(95396));

        assert_eq!(items[2].id, "m2");
        assert_eq!(items[2].tmdb(), Some(438631));

        let requests = worker.join().unwrap();
        assert!(requests[2].0.starts_with("GET /base/Items?"));
        assert!(requests[2].0.contains("UserId=me"));
        assert!(requests[2].0.contains("Filters=IsFavorite"));
        assert!(requests[2].0.contains("IncludeItemTypes=Movie%2CSeries"));
        assert!(requests[2].0.contains("Recursive=true"));
        assert!(requests[2].0.contains("CollapseBoxSetItems=false"));
        assert!(requests[2].0.contains("EnableUserData=true"));
        assert!(requests[2].0.contains("EnableImages=true"));
        assert!(
            requests[2]
                .0
                .contains("EnableImageTypes=Primary%2CBackdrop%2CThumb")
        );
        assert!(requests[2].0.contains("ImageTypeLimit=1"));
        assert!(requests[2].0.contains("SortBy=SortName"));
        assert!(requests[2].0.contains("StartIndex=0"));
        assert!(requests[2].0.contains("Limit=1000"));
        assert!(requests[3].0.contains("StartIndex=3"));
    }

    #[test]
    fn favorite_items_errors_never_leak_secrets_or_bodies() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            (500, json!({"error": "secret-internal-trace"})),
            (200, json!({"Unexpected": true})),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let err = server.favorite_items().err().unwrap();
        assert!(!err.contains("secret-internal-trace"));
        assert!(!err.contains("fake-token"));
        assert!(!err.contains(&address));

        assert_eq!(server.favorite_items().err().as_deref(), Some(INVALID));
        worker.join().unwrap();
    }

    #[test]
    fn set_favorite_posts_deletes_and_rejects_invalid_ids() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            (200, json!({"IsFavorite": true})),
            (200, json!({"IsFavorite": false})),
            (403, json!({"Message": "private-forbidden-details"})),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        for bad in ["", "../escape", "a/b", "bad id", "x?y=1"] {
            assert_eq!(
                server.set_favorite(bad, true).err().as_deref(),
                Some(INVALID)
            );
            assert_eq!(
                server.set_favorite(bad, false).err().as_deref(),
                Some(INVALID)
            );
        }

        server.set_favorite("item-42", true).unwrap();
        server.set_favorite("item-42", false).unwrap();

        let err = server.set_favorite("item-42", true).err().unwrap();
        assert!(!err.contains("private-forbidden-details"));
        assert!(!err.contains("fake-token"));
        assert!(!err.contains(&address));

        let requests = worker.join().unwrap();
        assert!(
            requests[2]
                .0
                .starts_with("POST /base/Users/me/FavoriteItems/item-42 ")
        );
        assert!(requests[2].0.contains("fake-token"));
        assert!(
            requests[3]
                .0
                .starts_with("DELETE /base/Users/me/FavoriteItems/item-42 ")
        );
        assert!(requests[3].0.contains("fake-token"));
    }

    #[test]
    fn series_ids_by_tmdb_matches_provider_and_falls_back_to_title_when_zero() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            // Page 1 for tmdb == 1396
            (
                200,
                json!({
                    "TotalRecordCount": 4,
                    "Items": [
                        {"Id": "movie-same-tmdb", "Type": "Movie", "Name": "Breaking Bad", "ProviderIds": {"Tmdb": "1396"}},
                        {"Id": "show-wrong-tmdb", "Type": "Series", "Name": "Breaking Bad", "ProviderIds": {"Tmdb": "9999"}},
                        {"Id": "show-1", "Type": "Series", "Name": "Breaking Bad", "ProviderIds": {"Tmdb": "1396"}}
                    ]
                }),
            ),
            // Page 2 for tmdb == 1396
            (
                200,
                json!({
                    "TotalRecordCount": 4,
                    "Items": [
                        {"Id": "show-2", "Type": "Series", "Name": "Breaking Bad (4K)", "ProviderIds": {"Tmdb": "1396"}}
                    ]
                }),
            ),
            // Fallback title match when tmdb == 0
            (
                200,
                json!({
                    "Items": [
                        {"Id": "movie-title", "Type": "Movie", "Name": "Severance"},
                        {"Id": "show-partial", "Type": "Series", "Name": "Severance Extras"},
                        {"Id": "../bad", "Type": "Series", "Name": "Severance"},
                        {"Id": "show-exact", "Type": "Series", "Name": "  severance  "}
                    ]
                }),
            ),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        assert!(server.series_ids_by_tmdb(0, "   ").unwrap().is_empty());

        let by_id = server.series_ids_by_tmdb(1396, "Breaking Bad").unwrap();
        assert_eq!(by_id, vec!["show-1", "show-2"]);

        let by_title = server.series_ids_by_tmdb(0, "  Severance  ").unwrap();
        assert_eq!(by_title, vec!["show-exact"]);

        let requests = worker.join().unwrap();
        assert!(requests[2].0.contains("IncludeItemTypes=Series"));
        assert!(requests[2].0.contains("HasTmdbId=true"));
        assert!(requests[2].0.contains("AnyProviderIdEquals=Tmdb.1396"));
        assert!(requests[2].0.contains("SearchTerm=Breaking+Bad"));
        assert!(requests[3].0.contains("StartIndex=3"));

        assert!(requests[4].0.contains("IncludeItemTypes=Series"));
        assert!(requests[4].0.contains("SearchTerm=Severance"));
        assert!(!requests[4].0.contains("AnyProviderIdEquals"));
        assert!(!requests[4].0.contains("HasTmdbId"));
    }
}
