use super::*;
use std::collections::HashSet;

const SIMILAR_LIMIT: usize = 12;
const CREDIT_PAGE: usize = 64;

#[derive(Clone)]
pub(super) struct Credit {
    person: String,
    cast: Option<String>,
    crew: Option<String>,
}

impl Movie {
    pub fn credit_person_id(&self) -> Option<&str> {
        self.credit.as_ref().map(|c| c.person.as_str())
    }

    pub fn cast_credit(&self, person_id: &str) -> Option<&str> {
        self.credit
            .as_ref()
            .filter(|c| c.person == person_id)?
            .cast
            .as_deref()
    }

    pub fn crew_credit(&self, person_id: &str) -> Option<&str> {
        self.credit
            .as_ref()
            .filter(|c| c.person == person_id)?
            .crew
            .as_deref()
    }
}

impl Credit {
    fn for_person(item: &Value, id: &str) -> Option<Box<Self>> {
        const MAX_ROLES: usize = 32;
        let mut cast = Vec::new();
        let mut crew = Vec::new();
        let mut cast_seen = std::collections::HashSet::new();
        let mut crew_seen = std::collections::HashSet::new();
        for person in item["People"].as_array().into_iter().flatten() {
            if field(person, "Id") != id {
                continue;
            }
            let kind = field(person, "Type");
            let role = field(person, "Role");
            let label = if role.is_empty() { kind } else { role };
            let (roles, seen) = match kind {
                "Actor" | "GuestStar" | "VoiceActor" => (&mut cast, &mut cast_seen),
                "" | "Unknown" => continue,
                _ => (&mut crew, &mut crew_seen),
            };
            if roles.len() < MAX_ROLES && seen.insert(label) {
                roles.push(label);
            }
        }
        if cast.is_empty() && crew.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            person: id.into(),
            cast: (!cast.is_empty()).then(|| cast.join(", ")),
            crew: (!crew.is_empty()).then(|| crew.join(", ")),
        }))
    }
}

fn strings(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn date(value: &str) -> String {
    let date = value.split('T').next().unwrap_or_default();
    if date.len() == 10
        && date.bytes().enumerate().all(|(index, b)| {
            if matches!(index, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        date.into()
    } else {
        String::new()
    }
}

impl Server {
    // Jellyfin's single-item endpoint returns the full DTO, including People,
    // provider IDs, image tags, media sources and the active user's progress.
    fn item(&self, id: &str, kind: &str) -> Result<Value, String> {
        if !valid_id(id) {
            return Err(INVALID.into());
        }
        let item = data(
            self.api
                .request(Method::GET, &format!("Items/{id}"))
                .query(&[("UserId", self.user.as_str())]),
        )?;
        if field(&item, "Id") != id || field(&item, "Type") != kind {
            return Err(INVALID.into());
        }
        Ok(item)
    }

    pub fn movie_details(&self, movie: &Movie) -> Result<MovieInfo, String> {
        if self.id != movie.account {
            return Err("Select a copy from the current library.".into());
        }
        let item = self.item(&movie.id, if movie.series { "Series" } else { "Movie" })?;
        let mut cast = Vec::new();
        let mut directors = Vec::new();
        for person in item["People"].as_array().into_iter().flatten() {
            let id = field(person, "Id");
            let name = field(person, "Name");
            if name.is_empty() {
                continue;
            }
            match field(person, "Type") {
                "Director" => directors.push(name.to_owned()),
                "Actor" | "GuestStar" | "VoiceActor" if valid_id(id) => {
                    let primary_tag = field(person, "PrimaryImageTag");
                    let image_tag = valid_tag(primary_tag);
                    if let Some(tag) = image_tag.as_deref() {
                        self.remember_image_tag(id, "Primary", tag);
                    }
                    cast.push(CastMember {
                        id: id.into(),
                        name: name.into(),
                        role: field(person, "Role").into(),
                        has_image: !primary_tag.is_empty() || person["HasPrimaryImage"] == true,
                        image_tag,
                    });
                }
                _ => {}
            }
        }
        let parsed = self.parse_movie(&item)?;
        let (landscape, landscape_tag) = if strings(&item["BackdropImageTags"]).next().is_some() {
            (
                Some((parsed.id.clone(), "Backdrop")),
                first_valid_tag(&item["BackdropImageTags"]),
            )
        } else if strings(&item["ParentBackdropImageTags"]).next().is_some()
            && valid_id(field(&item, "ParentBackdropItemId"))
        {
            (
                Some((field(&item, "ParentBackdropItemId").to_owned(), "Backdrop")),
                first_valid_tag(&item["ParentBackdropImageTags"]),
            )
        } else if !field(&item["ImageTags"], "Thumb").is_empty() {
            (
                Some((parsed.id.clone(), "Thumb")),
                valid_tag(field(&item["ImageTags"], "Thumb")),
            )
        } else if strings(&item["ScreenshotImageTags"]).next().is_some() {
            (
                Some((parsed.id.clone(), "Screenshot")),
                first_valid_tag(&item["ScreenshotImageTags"]),
            )
        } else {
            (None, None)
        };
        if let (Some((art_id, kind)), Some(tag)) = (&landscape, landscape_tag.as_deref()) {
            self.remember_image_tag(art_id, kind, tag);
        }
        Ok(MovieInfo {
            movie: parsed,
            cast,
            genres: strings(&item["Genres"]).map(str::to_owned).collect(),
            directors,
            certification: field(&item, "OfficialRating").into(),
            has_backdrop: landscape.is_some(),
            landscape,
            landscape_tag,
        })
    }

    pub fn similar_movies(&self, movie: &Movie) -> Result<Vec<Movie>, String> {
        if self.id != movie.account || !valid_id(&movie.id) {
            return Err("Select a copy from the current library.".into());
        }
        let reply = data(
            self.api
                .request(Method::GET, &format!("Items/{}/Similar", movie.id))
                .query(&[
                    ("UserId", self.user.as_str()),
                    ("Limit", &SIMILAR_LIMIT.to_string()),
                    ("Fields", MOVIE_FIELDS),
                ]),
        )?;
        let mut seen = HashSet::new();
        seen.insert(movie.key.clone());
        Ok(reply["Items"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .filter(|v| field(v, "Type") == "Movie" && field(v, "Id") != movie.id)
            .filter_map(|v| self.parse_movie(v).ok())
            .filter(|m| seen.insert(m.key.clone()))
            .take(SIMILAR_LIMIT)
            .collect())
    }

    pub fn person(&self, id: &str) -> Result<Person, String> {
        let item = self.item(id, "Person")?;
        let name = field(&item, "Name");
        if name.is_empty() {
            return Err(INVALID.into());
        }
        let primary_tag = field(&item["ImageTags"], "Primary");
        let image_tag = valid_tag(primary_tag);
        if let Some(tag) = image_tag.as_deref() {
            self.remember_image_tag(id, "Primary", tag);
        }
        Ok(Person {
            id: id.into(),
            name: name.into(),
            biography: field(&item, "Overview").into(),
            birthplace: strings(&item["ProductionLocations"])
                .next()
                .unwrap_or_default()
                .into(),
            born: date(field(&item, "PremiereDate")),
            died: date(field(&item, "EndDate")),
            tmdb: provider_tmdb(&item),
            has_image: !primary_tag.is_empty(),
            image_tag,
        })
    }

    pub fn person_movies(&self, id: &str) -> Result<Vec<Movie>, String> {
        if !valid_id(id) {
            return Err(INVALID.into());
        }
        // Get playable versions and chapter data only on opening a credit.
        let mut movies = Vec::new();
        self.search_pages(
            "Items",
            &[
                ("PersonIds", id),
                ("IncludeItemTypes", "Movie,Series"),
                ("Recursive", "true"),
                ("CollapseBoxSetItems", "false"),
                ("SortBy", "SortName"),
                ("Fields", "ProviderIds,DateCreated,People"),
            ],
            |item| {
                if matches!(field(item, "Type"), "Movie" | "Series")
                    && let Ok(mut movie) = self.parse_movie(item)
                {
                    movie.credit = Credit::for_person(item, id);
                    movies.push(movie);
                }
                false
            },
        )?;
        Ok(movies)
    }

    pub fn person_titles(&self, person_tmdb: u64, name: &str) -> Result<Vec<Movie>, String> {
        if person_tmdb == 0 || name.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut local_id = None;
        self.search_pages(
            "Persons",
            &[
                ("SearchTerm", name.trim()),
                ("Fields", "ProviderIds"),
                ("EnableImages", "false"),
            ],
            |person| {
                if field(person, "Type") == "Person" && provider_tmdb(person) == Some(person_tmdb) {
                    local_id = Some(field(person, "Id").to_owned());
                    return true;
                }
                false
            },
        )?;
        match local_id {
            Some(id) => self.person_movies(&id),
            None => Ok(Vec::new()),
        }
    }

    pub fn by_tmdb(&self, tmdb: u64, title: &str) -> Result<Vec<Movie>, String> {
        let title = title.trim();
        if tmdb == 0 || title.is_empty() {
            return Ok(Vec::new());
        }
        // Jellyfin can ignore AnyProviderIdEquals. Only a returned provider
        // ID, never a title or release year, establishes movie identity.
        let mut movies = Vec::new();
        self.search_pages(
            "Items",
            &[
                ("IncludeItemTypes", "Movie"),
                ("Recursive", "true"),
                ("CollapseBoxSetItems", "false"),
                ("Fields", MOVIE_FIELDS),
                ("SearchTerm", title),
                ("HasTmdbId", "true"),
                ("AnyProviderIdEquals", &format!("Tmdb.{tmdb}")),
            ],
            |item| {
                if field(item, "Type") == "Movie"
                    && provider_tmdb(item) == Some(tmdb)
                    && let Ok(movie) = self.parse_movie(item)
                {
                    movies.push(movie);
                }
                false
            },
        )?;
        Ok(movies)
    }

    pub fn has_series(&self, tmdb: u64, title: &str) -> Result<bool, String> {
        if tmdb == 0 || title.trim().is_empty() {
            return Ok(false);
        }
        self.search_pages(
            "Items",
            &[
                ("IncludeItemTypes", "Series"),
                ("Recursive", "true"),
                ("Fields", "ProviderIds"),
                ("SearchTerm", title.trim()),
                ("HasTmdbId", "true"),
                ("EnableImages", "false"),
            ],
            |item| field(item, "Type") == "Series" && provider_tmdb(item) == Some(tmdb),
        )
    }

    // The visitor can stop early when a unique person or series has matched.
    fn search_pages(
        &self,
        endpoint: &str,
        filters: &[(&str, &str)],
        mut found: impl FnMut(&Value) -> bool,
    ) -> Result<bool, String> {
        let mut seen = HashSet::new();
        let mut offset = 0usize;
        // Bound even a misbehaving endpoint that continually invents IDs.
        for _ in 0..256 {
            let reply = data(
                self.api
                    .request(Method::GET, endpoint)
                    .query(filters)
                    .query(&[
                        ("UserId", self.user.as_str()),
                        ("EnableUserData", "true"),
                        ("EnableTotalRecordCount", "true"),
                        ("StartIndex", &offset.to_string()),
                        ("Limit", &CREDIT_PAGE.to_string()),
                    ]),
            )?;
            let items = reply["Items"].as_array().ok_or(INVALID)?;
            if items.is_empty() {
                return Ok(false);
            }
            if items.len() > CREDIT_PAGE {
                return Err(INVALID.into());
            }
            let before = seen.len();
            for item in items {
                let id = field(item, "Id");
                if !valid_id(id) || !seen.insert(id.to_owned()) {
                    continue;
                }
                if found(item) {
                    return Ok(true);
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
                .map_or(items.len() < CREDIT_PAGE, |total| offset as u64 >= total)
            {
                return Ok(false);
            }
        }
        Err("Jellyfin returned too many movie results.".into())
    }

    #[cfg(test)]
    pub fn art(&self, id: &str, kind: &str, width: u32) -> Result<Vec<u8>, String> {
        self.art_with_tag(id, kind, width, None)
    }

    pub fn art_with_tag(
        &self,
        id: &str,
        kind: &str,
        width: u32,
        tag: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        if !valid_id(id)
            || !matches!(kind, "Primary" | "Backdrop" | "Thumb" | "Screenshot")
            || width == 0
        {
            return Err(INVALID.into());
        }
        if let Some(tag) = tag
            && !valid_id(tag)
        {
            return Err(INVALID.into());
        }
        let clamped_width = width.min(3840);
        let resolved_tag = match tag {
            Some(tag) => {
                self.remember_image_tag(id, kind, tag);
                Some(tag.to_owned())
            }
            None => self.cached_image_tag(id, kind),
        };
        let cache_key = crate::artwork::cache::jellyfin_key(
            &self.id,
            id,
            kind,
            clamped_width,
            resolved_tag.as_deref(),
        );
        let cache_ttl = if resolved_tag.is_some() {
            None
        } else {
            Some(crate::artwork::cache::UNTAGGED_JELLYFIN_TTL)
        };
        if let Some(cache) = self.artwork_cache()
            && let Some(hit) = cache.get(&cache_key, cache_ttl)
            && hit.starts_with(&[0xff, 0xd8, 0xff])
        {
            return Ok(hit);
        }
        let mut request = self
            .api
            .request(Method::GET, &format!("Items/{id}/Images/{kind}"))
            .query(&[
                ("MaxWidth", clamped_width.to_string()),
                ("MaxHeight", "3840".to_owned()),
                ("Quality", "88".to_owned()),
                ("Format", "Jpg".to_owned()),
            ]);
        if let Some(tag) = resolved_tag.as_deref() {
            request = request.query(&[("Tag", tag)]);
        }
        let image = bytes(
            response(request)?,
            if width > 1024 { 8 << 20 } else { 4 << 20 },
        )?;
        if !image.starts_with(&[0xff, 0xd8, 0xff]) {
            return Err(INVALID.into());
        }
        if let Some(cache) = self.artwork_cache() {
            cache.put(&cache_key, &image);
        }
        Ok(image)
    }
}
