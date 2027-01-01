//! Jellyfin Favorites sync for FinSeerr Watchlist.
use super::*;
use std::collections::HashSet;

impl Server {
    /// Fetches the signed-in user's Jellyfin Favorites (Movies and Series) with slim
    /// list fields (`Overview,DateCreated,ProviderIds,Genres`, omitting heavy
    /// `MediaSources`/`MediaStreams`/`Chapters`) for the Library Watchlist grid.
    pub fn favorite_items(&self) -> Result<Vec<Movie>, String> {
        const FAVORITE_PAGE_LIMIT: usize = 1000;
        const FAVORITE_MAX_PAGES: usize = 8;

        let mut favorites = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut offset = 0usize;

        for _ in 0..FAVORITE_MAX_PAGES {
            let reply: dto::ItemsPageDto<dto::ItemDto> =
                json_response(self.api.request(Method::GET, "Items").query(&[
                    ("UserId", self.user.as_str()),
                    ("Filters", "IsFavorite"),
                    ("IncludeItemTypes", "Movie,Series"),
                    ("Recursive", "true"),
                    ("CollapseBoxSetItems", "false"),
                    ("Fields", LIST_FIELDS),
                    ("EnableUserData", "true"),
                    ("EnableTotalRecordCount", "true"),
                    ("EnableImages", "true"),
                    ("EnableImageTypes", "Primary,Backdrop,Thumb"),
                    ("ImageTypeLimit", "1"),
                    ("SortBy", "SortName"),
                    ("StartIndex", &offset.to_string()),
                    ("Limit", &FAVORITE_PAGE_LIMIT.to_string()),
                ]))?;
            let raw_len = reply.items.len();
            if raw_len == 0 {
                break;
            }
            if raw_len > FAVORITE_PAGE_LIMIT {
                return Err(INVALID.into());
            }
            let before = seen_ids.len();
            for item in reply.items {
                let id = item.id();
                if !valid_id(id) || !seen_ids.insert(id.to_owned()) {
                    continue;
                }
                if !matches!(item.item_type(), "" | "Movie" | "Series") {
                    continue;
                }
                if let Ok(movie) = item.into_movie(&self.id, false) {
                    favorites.push(movie);
                }
            }
            if seen_ids.len() == before {
                break;
            }
            offset += raw_len;
            if reply
                .total_record_count
                .map_or(raw_len < FAVORITE_PAGE_LIMIT, |total| {
                    offset as u64 >= total
                })
            {
                break;
            }
        }
        Ok(favorites)
    }

    /// Minimal Jellyfin Favorites fetch for background Watchlist sync: requests only
    /// `ProviderIds` with `EnableImages=false` and `EnableUserData=false` so even huge
    /// favorites lists stay tiny (~100-150 bytes/item) and never trip the 16 MiB cap.
    pub fn favorite_watchlist_items(&self) -> Result<Vec<Movie>, String> {
        const FAVORITE_PAGE_LIMIT: usize = 1000;
        const FAVORITE_MAX_PAGES: usize = 8;

        let mut favorites = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut offset = 0usize;

        for _ in 0..FAVORITE_MAX_PAGES {
            let reply: dto::ItemsPageDto<dto::FavoriteSyncItemDto> =
                json_response(self.api.request(Method::GET, "Items").query(&[
                    ("UserId", self.user.as_str()),
                    ("Filters", "IsFavorite"),
                    ("IncludeItemTypes", "Movie,Series"),
                    ("Recursive", "true"),
                    ("CollapseBoxSetItems", "false"),
                    ("Fields", FAVORITE_SYNC_FIELDS),
                    ("EnableUserData", "false"),
                    ("EnableTotalRecordCount", "true"),
                    ("EnableImages", "false"),
                    ("SortBy", "SortName"),
                    ("StartIndex", &offset.to_string()),
                    ("Limit", &FAVORITE_PAGE_LIMIT.to_string()),
                ]))?;
            let raw_len = reply.items.len();
            if raw_len == 0 {
                break;
            }
            if raw_len > FAVORITE_PAGE_LIMIT {
                return Err(INVALID.into());
            }
            let before = seen_ids.len();
            for item in reply.items {
                let id = item.id();
                if !valid_id(id) || !seen_ids.insert(id.to_owned()) {
                    continue;
                }
                if !matches!(item.item_type(), "" | "Movie" | "Series") {
                    continue;
                }
                if let Ok(movie) = item.into_movie(&self.id) {
                    favorites.push(movie);
                }
            }
            if seen_ids.len() == before {
                break;
            }
            offset += raw_len;
            if reply
                .total_record_count
                .map_or(raw_len < FAVORITE_PAGE_LIMIT, |total| {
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

    /// Finds Jellyfin `Series` item IDs carrying a TMDB ID. The title only narrows
    /// the search: it never identifies a series by itself.
    pub fn series_ids_by_tmdb(&self, tmdb: u64, title: &str) -> Result<Vec<String>, String> {
        const SERIES_PAGE_LIMIT: usize = 64;
        const SERIES_MAX_PAGES: usize = 64;

        if tmdb == 0 {
            return Ok(Vec::new());
        }
        let title = title.trim();
        let provider = format!("Tmdb.{tmdb}");

        let mut filters: Vec<(&str, &str)> = vec![
            ("IncludeItemTypes", "Series"),
            ("Recursive", "true"),
            ("CollapseBoxSetItems", "false"),
            ("Fields", "ProviderIds"),
            ("EnableImages", "false"),
            ("HasTmdbId", "true"),
            ("AnyProviderIdEquals", &provider),
        ];
        if !title.is_empty() {
            filters.push(("SearchTerm", title));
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
                if field(item, "Type") == "Series" && provider_tmdb(item) == Some(tmdb) {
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
        assert!(
            requests[2]
                .0
                .contains("Fields=Overview%2CDateCreated%2CProviderIds%2CGenres")
        );
        assert!(!requests[2].0.contains("MediaSources"));
        assert!(!requests[2].0.contains("MediaStreams"));
        assert!(!requests[2].0.contains("Chapters"));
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
    fn favorite_watchlist_items_requests_minimal_fields_without_images() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            (
                200,
                json!({
                    "TotalRecordCount": 2,
                    "Items": [
                        {
                            "Id": "m1",
                            "Type": "Movie",
                            "Name": "Arrival",
                            "ProductionYear": 2016,
                            "ProviderIds": {"Tmdb": "329865"},
                            "MediaSources": [{"Id": "ignored"}]
                        },
                        {
                            "Id": "s1",
                            "Type": "Series",
                            "Name": "Severance",
                            "ProductionYear": 2022,
                            "ProviderIds": {"Tmdb": "95396"}
                        },
                        {
                            "Id": "ep1",
                            "Type": "Episode",
                            "Name": "Ignored Episode"
                        }
                    ]
                }),
            ),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let items = server.favorite_watchlist_items().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "m1");
        assert_eq!(items[0].title, "Arrival");
        assert_eq!(items[0].year, "2016");
        assert_eq!(items[0].tmdb(), Some(329865));
        assert_eq!(items[0].key, "movie:tmdb:329865");
        assert!(!items[0].is_series());
        assert!(items[0].sources.is_empty());
        assert!(!items[0].playback_hydrated);

        assert_eq!(items[1].id, "s1");
        assert!(items[1].is_series());
        assert_eq!(items[1].year, "2022");
        assert_eq!(items[1].tmdb(), Some(95396));
        assert_eq!(items[1].key, "series:tmdb:95396");

        let requests = worker.join().unwrap();
        let req = &requests[2].0;
        assert!(req.contains("Filters=IsFavorite"));
        assert!(req.contains("Fields=ProviderIds&"));
        assert!(req.contains("EnableImages=false"));
        assert!(req.contains("EnableUserData=false"));
        assert!(!req.contains("MediaSources"));
        assert!(!req.contains("EnableImageTypes"));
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
    fn series_ids_by_tmdb_matches_only_the_provider_id() {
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
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        // Without a TMDB ID nothing is matched, or even requested.
        assert!(
            server
                .series_ids_by_tmdb(0, "Breaking Bad")
                .unwrap()
                .is_empty()
        );

        let by_id = server.series_ids_by_tmdb(1396, "Breaking Bad").unwrap();
        assert_eq!(by_id, vec!["show-1", "show-2"]);

        let requests = worker.join().unwrap();
        assert!(requests[2].0.contains("IncludeItemTypes=Series"));
        assert!(requests[2].0.contains("HasTmdbId=true"));
        assert!(requests[2].0.contains("AnyProviderIdEquals=Tmdb.1396"));
        assert!(requests[2].0.contains("SearchTerm=Breaking+Bad"));
        assert!(requests[3].0.contains("StartIndex=3"));
        assert_eq!(requests.len(), 4);
    }
}
