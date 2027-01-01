//! Seerr v1. Run on a worker. Credentials belong only to the selected Seerr
//! origin, including when Seerr authenticates a Jellyfin account.
use crate::jellyfin::server_base;
use reqwest::{
    Url,
    blocking::{Client, RequestBuilder, Response},
    header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE},
    redirect::Policy,
};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Read, time::Duration};

pub mod discovery;
pub mod profiles;
pub(crate) mod saved;

const INVALID: &str = "Unexpected Seerr response. Check the server address.";

#[derive(Clone)]
pub struct Seerr {
    user_id: u64,
    pub(crate) saved: bool,
    permissions: u64,
    pub(crate) rating_scope: uuid::Uuid,
    /// Normalized address. It identifies the server in saved records.
    pub name: String,
    /// The name an administrator gave this server, for display only.
    pub title: Option<String>,
    base: Url,
    client: Client,
    cookie: HeaderValue,
    xsrf: Option<HeaderValue>,
    proxy_images: bool,
    #[cfg(test)]
    art_cache: Option<std::sync::Arc<crate::artwork::cache::ArtworkDiskCache>>,
}

#[derive(Clone)]
pub struct Credit {
    pub tmdb: u64,
    pub tv: bool,
    pub title: String,
    pub date: String,
    pub score: Option<f64>,
    pub acting: bool,
    pub crew: bool,
    pub role: String,
    pub crew_role: String,
    pub poster: String,
    pub overview: String,
}

#[derive(Clone)]
pub struct CatalogMovie {
    pub movie: Credit,
    pub backdrop: String,
    pub cast: Vec<CastMember>,
    pub genres: Vec<String>,
    pub runtime: String,
    pub status: Option<String>,
    /// A standard, non-4K request or its media still reserves this title.
    pub reserved: bool,
    pub seasons: Vec<Season>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Season {
    pub number: u32,
    pub episodes: u64,
    pub unavailable: Option<String>,
}

#[derive(Clone)]
pub struct CastMember {
    pub tmdb: u64,
    pub name: String,
    pub role: String,
    pub portrait: String,
}

#[derive(Clone)]
pub struct Person {
    pub name: String,
    pub biography: String,
    pub born: String,
    pub died: String,
    pub birthplace: String,
    pub portrait: String,
}

/// Host alone, without a scheme, port or path.
pub(crate) fn short_host(url: &str) -> String {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        match authority.split_once(':') {
            // More than one colon is an unbracketed IPv6 address, not a port.
            Some((host, port)) if !port.contains(':') => host,
            _ => authority,
        }
    };
    host.to_owned()
}

/// A short single-line name for display. An address is reduced to its host.
pub(crate) fn display_name(text: &str) -> Option<String> {
    let line = text
        .split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let name = if line.contains("://") {
        short_host(&line)
    } else {
        line
    };
    (!name.is_empty()).then(|| name.chars().take(80).collect())
}

fn endpoint(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}/{path}", base.path().trim_end_matches('/')));
    url
}

fn send(request: RequestBuilder) -> Result<Response, String> {
    let response = request.send().map_err(|e| {
        if e.is_timeout() {
            "Seerr took too long to respond."
        } else {
            "Couldn’t reach Seerr. Check the address, connection and certificate."
        }
    })?;
    match response.status().as_u16() {
        200..=299 => Ok(response),
        300..=399 => Err("Seerr redirected the request. Enter the final address.".into()),
        401 => Err("Seerr rejected the sign-in. Check your details or reconnect.".into()),
        403 => Err("Seerr denied access. Check your permissions, quota or sign-in.".into()),
        404 => Err("Seerr couldn’t find this item or endpoint.".into()),
        409 => Err("This title has already been requested.".into()),
        429 => Err("Seerr is busy. Try again later.".into()),
        code => Err(format!(
            "Seerr returned HTTP {code}. Check your server settings."
        )),
    }
}

fn bytes(response: Response, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "The Seerr transfer was interrupted.")?;
    if bytes.len() as u64 > limit {
        return Err("The response from Seerr was too large.".into());
    }
    Ok(bytes)
}

fn data(response: Response) -> Result<Value, String> {
    serde_json::from_slice(&bytes(response, 16 << 20)?).map_err(|_| INVALID.into())
}

fn sensitive(value: &str) -> Result<HeaderValue, String> {
    let mut header = HeaderValue::from_str(value).map_err(|_| INVALID)?;
    header.set_sensitive(true);
    Ok(header)
}

// Only read specific cookies from the configured origin. Preserve the signed
// Express session ID verbatim, including its percent escapes.
fn cookie<'a>(headers: &'a HeaderMap, key: &str, https: bool) -> Result<Option<&'a str>, String> {
    for header in headers.get_all(SET_COOKIE) {
        let mut fields = header.to_str().map_err(|_| INVALID)?.split(';');
        let Some((name, value)) = fields.next().and_then(|v| v.trim().split_once('=')) else {
            continue;
        };
        if key != name {
            continue;
        }
        if !https && fields.any(|v| v.trim().eq_ignore_ascii_case("secure")) {
            return Err("This Seerr server requires HTTPS for session cookies.".into());
        }
        if value.is_empty() || value.len() > 4096 || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(INVALID.into());
        }
        return Ok(Some(value));
    }
    Ok(None)
}

enum SignIn<'a> {
    Password {
        username: &'a str,
        password: &'a str,
        local: bool,
    },
    Resume {
        sid: &'a str,
        user_id: u64,
    },
}

impl Seerr {
    pub fn login(
        address: &str,
        username: &str,
        password: &str,
        local: bool,
    ) -> Result<Self, String> {
        let username = username.trim();
        if username.is_empty() || password.is_empty() {
            return Err("Enter your Seerr sign-in details.".into());
        }
        Self::connect(
            address,
            SignIn::Password {
                username,
                password,
                local,
            },
        )
    }

    fn connect(address: &str, sign_in: SignIn<'_>) -> Result<Self, String> {
        let base = server_base(address).map_err(|error| error.replace("Jellyfin", "Seerr"))?;
        // Distinct ports and reverse-proxy prefixes can point to different servers.
        let name = base.as_str().trim_end_matches('/').to_owned();
        let client = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(7))
            .timeout(Duration::from_secs(20))
            .tcp_keepalive(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(8)
            .build()
            .map_err(|_| "Couldn’t initialise the Seerr connection.")?;
        let https = base.scheme() == "https";

        // When CSRF protection is enabled, Seerr provides both values on
        // public GETs. The token remains valid for the matching secret cookie.
        let public = send(client.get(endpoint(&base, "api/v1/settings/public")))?;
        let secret = cookie(public.headers(), "_csrf", https)?;
        let token = cookie(public.headers(), "XSRF-TOKEN", https)?;
        let (csrf, xsrf) = match (secret, token) {
            (Some(secret), Some(token)) => (format!("_csrf={secret}"), Some(sensitive(token)?)),
            (None, None) => (String::new(), None),
            _ => return Err("Seerr didn’t return a complete sign-in challenge.".into()),
        };
        let settings = data(public)?;
        match settings["initialized"].as_bool() {
            Some(true) => {}
            Some(false) => return Err("Finish setting up Seerr before connecting.".into()),
            None => return Err(INVALID.into()),
        }
        let (sid, id) = match sign_in {
            SignIn::Resume { sid, user_id } => (sid.to_owned(), user_id),
            SignIn::Password {
                username,
                password,
                local,
            } => {
                let (path, body) = if local {
                    (
                        "api/v1/auth/local",
                        json!({"email": username, "password": password}),
                    )
                } else {
                    (
                        "api/v1/auth/jellyfin",
                        json!({"username": username, "password": password}),
                    )
                };
                let mut login = client.post(endpoint(&base, path)).json(&body);
                if let Some(token) = &xsrf {
                    login = login
                        .header(COOKIE, sensitive(&csrf)?)
                        .header("X-XSRF-TOKEN", token);
                }
                let response = send(login)?;
                let sid = cookie(response.headers(), "connect.sid", https)?
                    .ok_or("Seerr did not return a session. Check your sign-in method.")?;
                (sid.to_owned(), id(&data(response)?).ok_or(INVALID)?)
            }
        };
        let mut session = format!("connect.sid={sid}");
        if xsrf.is_some() {
            session.push_str("; ");
            session.push_str(&csrf);
        }
        let mut server = Self {
            user_id: id,
            saved: matches!(sign_in, SignIn::Resume { .. }),
            permissions: 0,
            rating_scope: uuid::Uuid::new_v4(),
            base,
            name,
            title: settings["applicationTitle"].as_str().and_then(display_name),
            client,
            cookie: sensitive(&session)?,
            xsrf,
            proxy_images: settings["cacheImages"].as_bool().unwrap_or(true),
            #[cfg(test)]
            art_cache: None,
        };
        let me = server.get("auth/me")?;
        if me["id"].as_u64() != Some(id) {
            return Err("Seerr could not confirm the signed-in account.".into());
        }
        server.permissions = me["permissions"].as_u64().unwrap_or(0);
        Ok(server)
    }

    pub(crate) fn same_session(&self, other: &Self) -> bool {
        self.same_account(other)
            && self.cookie.as_bytes().split(|b| *b == b';').next()
                == other.cookie.as_bytes().split(|b| *b == b';').next()
    }

    pub(crate) fn account_key(&self) -> (String, u64) {
        (self.name.clone(), self.user_id)
    }

    pub(crate) fn same_account(&self, other: &Self) -> bool {
        self.base == other.base && self.user_id == other.user_id
    }
}

#[derive(Clone, Debug)]
pub struct DownloadItem {
    pub size: f64,
    pub size_left: f64,
    pub time_left: String,
}

#[derive(Clone, Debug)]
pub struct RequestEntry {
    pub id: u64,
    pub tmdb_id: u64,
    pub tv: bool,
    pub is_4k: bool,
    pub status: u8,
    pub media_status: u8,
    pub created_at: String,
    pub requested_by: String,
    pub seasons: Vec<u32>,
    pub downloads: Vec<DownloadItem>,
}

impl RequestEntry {
    pub fn download_progress(&self) -> Option<(f64, String, usize)> {
        let mut total_size = 0.0f64;
        let mut total_left = 0.0f64;
        let mut active = 0usize;
        let mut eta = String::new();
        for dl in &self.downloads {
            if dl.size.is_finite() && dl.size > 0.0 {
                let left = if dl.size_left.is_finite() && dl.size_left >= 0.0 {
                    dl.size_left.min(dl.size)
                } else {
                    0.0
                };
                total_size += dl.size;
                total_left += left;
                active += 1;
                if eta.is_empty() && !dl.time_left.is_empty() {
                    eta = dl.time_left.clone();
                }
            }
        }
        if active == 0 || total_size <= 0.0 {
            return None;
        }
        let pct = ((total_size - total_left) / total_size * 100.0).clamp(0.0, 100.0);
        Some((pct, eta, active))
    }
}

fn parse_downloads(raw: &Value) -> Vec<DownloadItem> {
    raw.as_array()
        .into_iter()
        .flatten()
        .map(|item| DownloadItem {
            size: item["size"].as_f64().unwrap_or(0.0),
            size_left: item["sizeLeft"].as_f64().unwrap_or(0.0),
            time_left: field(item, "timeLeft").to_owned(),
        })
        .collect()
}

pub(crate) fn parse_request_entries(response: &Value) -> Option<Vec<RequestEntry>> {
    let results = response["results"].as_array()?;
    let mut out = Vec::with_capacity(results.len());
    for item in results {
        let id = item["id"].as_u64().filter(|&v| v > 0)?;
        let media = &item["media"];
        let Some(tmdb_id) = media["tmdbId"].as_u64().filter(|&v| v > 0) else {
            continue;
        };
        let tv = field(item, "type") == "tv" || field(media, "mediaType") == "tv";
        let is_4k = item["is4k"].as_bool().unwrap_or(false);
        let status = item["status"].as_u64().unwrap_or(0).min(255) as u8;
        let media_status = media[if is_4k { "status4k" } else { "status" }]
            .as_u64()
            .unwrap_or(0)
            .min(255) as u8;
        let created_at = field(item, "createdAt").to_owned();
        let req_by = &item["requestedBy"];
        let requested_by = [
            field(req_by, "displayName"),
            field(req_by, "username"),
            field(req_by, "jellyfinUsername"),
            field(req_by, "email"),
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned();
        let seasons = item["seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                s["seasonNumber"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
            })
            .collect();
        let downloads = parse_downloads(
            &media[if is_4k {
                "downloadStatus4k"
            } else {
                "downloadStatus"
            }],
        );
        out.push(RequestEntry {
            id,
            tmdb_id,
            tv,
            is_4k,
            status,
            media_status,
            created_at,
            requested_by,
            seasons,
            downloads,
        });
    }
    Some(out)
}

impl Seerr {
    pub(crate) fn requests_page(
        &self,
        take: usize,
        skip: usize,
    ) -> Result<Vec<RequestEntry>, String> {
        let mut url = endpoint(&self.base, "api/v1/request");
        let can_view_all = (self.permissions & (2 | 16 | 16_384)) != 0;
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("take", &take.min(50).to_string())
                .append_pair("skip", &skip.to_string())
                .append_pair("sort", "added")
                .append_pair("sortDirection", "desc");
            if !can_view_all && self.user_id > 0 {
                pairs.append_pair("requestedBy", &self.user_id.to_string());
            }
        }
        let response = data(send(
            self.client
                .get(url)
                .header(COOKIE, &self.cookie)
                .timeout(Duration::from_secs(10)),
        )?)?;
        parse_request_entries(&response).ok_or_else(|| INVALID.into())
    }
}

impl Seerr {
    pub(crate) fn recent_requests(&self) -> Result<Vec<(u64, u8)>, String> {
        let mut url = endpoint(&self.base, "api/v1/request");
        url.query_pairs_mut()
            .append_pair("take", "50")
            .append_pair("skip", "0")
            .append_pair("sort", "modified")
            .append_pair("requestedBy", &self.user_id.to_string());
        let response = data(send(
            self.client
                .get(url)
                .header(COOKIE, &self.cookie)
                .timeout(Duration::from_secs(6)),
        )?)?;
        crate::notifications::requests(&response, self.user_id).ok_or_else(|| INVALID.into())
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        let url = endpoint(&self.base, &format!("api/v1/{path}"));
        data(send(self.client.get(url).header(COOKIE, &self.cookie))?)
    }

    pub(super) fn get_optional(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<Option<Value>, String> {
        let url = endpoint(&self.base, &format!("api/v1/{path}"));
        let response = self
            .client
            .get(url)
            .header(COOKIE, &self.cookie)
            .timeout(timeout)
            .send()
            .map_err(|e| {
                if e.is_timeout() {
                    "Seerr took too long to respond."
                } else {
                    "Couldn’t reach Seerr. Check the address, connection and certificate."
                }
            })?;
        match response.status().as_u16() {
            200..=299 => data(response).map(Some),
            401 | 403 => Ok(None),
            300..=399 => Err("Seerr redirected the request. Enter the final address.".into()),
            404 => Err("Seerr couldn’t find this item or endpoint.".into()),
            429 => Err("Seerr is busy. Try again later.".into()),
            code => Err(format!(
                "Seerr returned HTTP {code}. Check your server settings."
            )),
        }
    }

    // Cinema Mode needs regional theatrical dates and related videos, both
    // omitted from the smaller details model. Limit optional pre-show I/O.
    pub(crate) fn cinema_movie(&self, tmdb: u64) -> Result<Value, String> {
        let url = endpoint(&self.base, &format!("api/v1/movie/{tmdb}"));
        let raw = data(send(
            self.client
                .get(url)
                .header(COOKIE, &self.cookie)
                .timeout(Duration::from_secs(4)),
        )?)?;
        if tmdb == 0 || raw["id"].as_u64() != Some(tmdb) {
            return Err(INVALID.into());
        }
        Ok(raw)
    }

    pub(crate) fn ratings(&self, id: u64) -> Option<crate::ratings::Scores> {
        let url = endpoint(&self.base, &format!("api/v1/movie/{id}/ratingscombined"));
        let r = send(
            self.client
                .get(url)
                .header(COOKIE, &self.cookie)
                .timeout(Duration::from_secs(4)),
        )
        .ok()?;
        Some(crate::ratings::Scores::parse(&data(r).ok()?))
    }

    fn post(&self, path: &str) -> RequestBuilder {
        let url = endpoint(&self.base, &format!("api/v1/{path}"));
        let request = self.client.post(url).header(COOKIE, &self.cookie);
        match &self.xsrf {
            Some(token) => request.header("X-XSRF-TOKEN", token),
            None => request,
        }
    }

    pub fn logout(&self) {
        let _ = send(self.post("auth/logout").timeout(Duration::from_secs(3)));
    }

    #[cfg(test)]
    pub fn request(&self, tmdb: u64, seasons: Option<&[u32]>) -> Result<(), String> {
        self.request_with_options(tmdb, seasons, None)
    }

    pub fn request_with_options(
        &self,
        tmdb: u64,
        seasons: Option<&[u32]>,
        options: Option<&profiles::RequestOverride>,
    ) -> Result<(), String> {
        if tmdb == 0 {
            return Err("Missing TMDB identifier.".into());
        }
        let override_opts = options.filter(|o| !o.is_empty());
        if let Some(opts) = override_opts {
            if !self.can_override_profiles() {
                return Err(
                    "This Seerr account isn’t authorised to override request profiles.".into(),
                );
            }
            if opts.profile_id == Some(0) || opts.language_profile_id == Some(0) {
                return Err("Invalid Seerr profile selection.".into());
            }
            if seasons.is_none() && opts.language_profile_id.is_some() {
                return Err("Language profiles are only supported for series requests.".into());
            }
        }
        // The selected destination may differ from the account used to browse credits.
        let mut body = if let Some(numbers) = seasons {
            if numbers.is_empty() || numbers.contains(&0) || !numbers.is_sorted_by(|a, b| a < b) {
                return Err("Choose one or more seasons.".into());
            }
            let series = self.series(tmdb)?;
            if numbers.iter().any(|n| {
                !series
                    .seasons
                    .iter()
                    .any(|s| s.number == *n && s.unavailable.is_none())
            }) {
                return Err(
                    "Season availability changed. Refresh the list and review your selection."
                        .into(),
                );
            }
            // Even All seasons sends only the exact numbers reviewed by the user.
            json!({"mediaType": "tv", "mediaId": tmdb, "seasons": numbers})
        } else {
            if let Some(status) = self.movie(tmdb)?.status {
                return Err(format!("{status}. No new request was sent to this server."));
            }
            json!({"mediaType": "movie", "mediaId": tmdb})
        };
        if let Some(opts) = override_opts {
            let map = body.as_object_mut().expect("Request body is a JSON object");
            map.insert("serverId".into(), json!(opts.server_id));
            if let Some(profile_id) = opts.profile_id {
                map.insert("profileId".into(), json!(profile_id));
            }
            if seasons.is_some()
                && let Some(language_profile_id) = opts.language_profile_id
            {
                map.insert("languageProfileId".into(), json!(language_profile_id));
            }
        }
        let response = send(self.post("request").json(&body))?;
        match response.status().as_u16() {
            201 => Ok(()),
            202 => Err("There are no more seasons to request.".into()),
            _ => Err("Seerr did not confirm the request. Check its status before retrying.".into()),
        }
    }

    pub fn person(&self, tmdb: u64) -> Result<Person, String> {
        let raw = self.get(&format!("person/{tmdb}"))?;
        if id(&raw) != Some(tmdb) || field(&raw, "name").is_empty() {
            return Err(INVALID.into());
        }
        Ok(Person {
            name: field(&raw, "name").into(),
            biography: field(&raw, "biography").into(),
            born: field(&raw, "birthday").into(),
            died: field(&raw, "deathday").into(),
            birthplace: field(&raw, "placeOfBirth").into(),
            portrait: field(&raw, "profilePath").into(),
        })
    }

    pub fn credits(&self, person_tmdb: u64) -> Result<Vec<Credit>, String> {
        let raw = self.get(&format!("person/{person_tmdb}/combined_credits"))?;
        filmography(&raw)
    }

    pub fn runtime_minutes(&self, tmdb: u64, tv: bool) -> Option<u64> {
        let path = if tv { "tv" } else { "movie" };
        let info = self.get(&format!("{path}/{tmdb}")).ok()?;
        let duration = if tv {
            &info["episodeRunTime"][0]
        } else {
            &info["runtime"]
        };
        duration.as_u64().filter(|n| *n > 0)
    }

    pub fn movie(&self, tmdb: u64) -> Result<CatalogMovie, String> {
        catalog(&self.get(&format!("movie/{tmdb}"))?, tmdb, false)
    }

    pub fn series(&self, tmdb: u64) -> Result<CatalogMovie, String> {
        catalog(&self.get(&format!("tv/{tmdb}"))?, tmdb, true)
    }

    #[cfg(test)]
    pub(crate) fn with_art_cache(
        mut self,
        cache: std::sync::Arc<crate::artwork::cache::ArtworkDiskCache>,
    ) -> Self {
        self.art_cache = Some(cache);
        self
    }

    fn artwork_cache(&self) -> Option<&crate::artwork::cache::ArtworkDiskCache> {
        #[cfg(test)]
        {
            self.art_cache.as_deref()
        }
        #[cfg(not(test))]
        {
            crate::artwork::cache::ArtworkDiskCache::global()
        }
    }

    pub fn art(&self, path: &str, width: u32) -> Result<Vec<u8>, String> {
        let path = art_path(path, width).ok_or("Invalid TMDB image path.")?;
        let cache_key = crate::artwork::cache::seerr_key(&path);
        if let Some(cache) = self.artwork_cache()
            && let Some(hit) = cache.get(&cache_key, None)
        {
            return Ok(hit);
        }
        // Both image routes are public. No session headers on either request.
        let image = 'fetch: {
            if self.proxy_images {
                let url = endpoint(&self.base, &format!("imageproxy/tmdb/{path}"));
                let response = self
                    .client
                    .get(url)
                    .send()
                    .map_err(|_| "Couldn’t load artwork.")?;
                match response.status().as_u16() {
                    200 => break 'fetch bytes(response, 12 << 20)?,
                    404 => {}
                    _ => return Err("The Seerr image proxy could not load this artwork.".into()),
                }
            }
            let response = self
                .client
                .get(format!("https://image.tmdb.org/{path}"))
                .send()
                .map_err(|_| "Couldn’t reach TMDB artwork.")?;
            if response.status().as_u16() != 200 {
                return Err("TMDB artwork is unavailable.".into());
            }
            bytes(response, 12 << 20)?
        };
        if let Some(cache) = self.artwork_cache() {
            cache.put(&cache_key, &image);
        }
        Ok(image)
    }
}

fn art_path(path: &str, width: u32) -> Option<String> {
    let (name, extension) = path.strip_prefix('/')?.split_once('.')?;
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || !matches!(extension, "jpg" | "jpeg" | "png" | "webp")
    {
        return None;
    }
    // TMDB has no backdrop tier between w1280 and full-size "original"
    // (often 3840x2160 / ~33 MB decoded RGBA), so keep standard desktop
    // backdrop requests up to 1920px on w1280 instead of pulling 4K originals.
    let size = match width {
        0..=185 => "w185",
        186..=342 => "w342",
        343..=500 => "w500",
        501..=780 => "w780",
        781..=1920 => "w1280",
        _ => "original",
    };
    Some(format!("t/p/{size}{path}"))
}

fn id(raw: &Value) -> Option<u64> {
    raw["id"].as_u64().filter(|id| *id > 0)
}

fn field<'a>(raw: &'a Value, key: &str) -> &'a str {
    raw[key].as_str().unwrap_or_default().trim()
}

fn credit(raw: &Value, tv: bool) -> Option<Credit> {
    let title = if tv {
        ["name", "originalName"]
    } else {
        ["title", "originalTitle"]
    }
    .into_iter()
    .map(|key| field(raw, key))
    .find(|name| !name.is_empty())?;
    Some(Credit {
        tmdb: id(raw)?,
        tv,
        title: title.into(),
        date: field(raw, if tv { "firstAirDate" } else { "releaseDate" }).into(),
        score: raw["voteAverage"]
            .as_f64()
            .filter(|v| *v > 0.0 && *v <= 10.0 && raw["voteCount"].as_u64() != Some(0)),
        poster: field(raw, "posterPath").into(),
        overview: field(raw, "overview").into(),
        acting: false,
        crew: false,
        role: String::new(),
        crew_role: String::new(),
    })
}

fn filmography(raw: &Value) -> Result<Vec<Credit>, String> {
    const MAX_ROLES_PER_CREDIT: usize = 32;
    let mut indices = HashMap::new();
    let mut credits = Vec::new();
    let mut seen_roles: Vec<(
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
    )> = Vec::new();
    for (list, role) in [("cast", "character"), ("crew", "job")] {
        for item in raw[list].as_array().ok_or(INVALID)? {
            let tv = match field(item, "mediaType") {
                "tv" => true,
                "movie" => false,
                _ => continue,
            };
            let Some(work) = credit(item, tv) else {
                continue;
            };
            let index = *indices.entry((tv, work.tmdb)).or_insert_with(|| {
                credits.push(work);
                seen_roles.push((
                    std::collections::HashSet::new(),
                    std::collections::HashSet::new(),
                ));
                credits.len() - 1
            });
            let work = &mut credits[index];
            let (roles, seen) = if list == "cast" {
                work.acting = true;
                (&mut work.role, &mut seen_roles[index].0)
            } else {
                work.crew = true;
                (&mut work.crew_role, &mut seen_roles[index].1)
            };
            let name = field(item, role);
            if !name.is_empty() && seen.len() < MAX_ROLES_PER_CREDIT && seen.insert(name.to_owned())
            {
                if !roles.is_empty() {
                    roles.push_str(" · ");
                }
                roles.push_str(name);
            }
        }
    }
    Ok(credits)
}

fn regular_status(info: &Value) -> Option<String> {
    let regular = info["status"].as_u64();
    for (code, label) in [
        (5, "Available on Seerr"),
        (4, "Partially available on Seerr"),
        (3, "Processing"),
        (2, "Requested"),
        (6, "Blocked on Seerr"),
    ] {
        if regular == Some(code) {
            return Some(label.into());
        }
    }
    None
}

fn status(info: &Value) -> Option<String> {
    // Seerr MediaStatus, distinct from the enum on individual requests.
    let regular = info["status"].as_u64();
    let uhd = info["status4k"].as_u64();
    for (code, label) in [
        (5, "Available on Seerr"),
        (4, "Partially available on Seerr"),
        (3, "Processing"),
        (2, "Requested"),
        (6, "Blocked on Seerr"),
    ] {
        if regular == Some(code) {
            return Some(label.into());
        }
        if uhd == Some(code) {
            return Some(format!("{label} (4K)"));
        }
    }
    None
}

fn reserved(info: &Value) -> bool {
    matches!(info["status"].as_u64(), Some(2..=5))
        || info["requests"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|request| {
                // Pending and approved requests are still active.
                request["is4k"].as_bool() != Some(true)
                    && matches!(request["status"].as_u64(), Some(1 | 2))
            })
}

fn seasons(raw: &Value) -> Vec<Season> {
    let number = |s: &Value| {
        u32::try_from(s["seasonNumber"].as_u64()?)
            .ok()
            .filter(|&n| n > 0)
    };
    let info = &raw["mediaInfo"];
    let mut unavailable = HashMap::new();
    let mut has_season_statuses = false;
    for item in info["seasons"].as_array().into_iter().flatten() {
        let Some(n) = number(item) else {
            continue;
        };
        has_season_statuses = true;
        if let Some(reason) = regular_status(item) {
            unavailable.insert(n, reason);
        }
    }
    for request in info["requests"].as_array().into_iter().flatten() {
        // Declined (3), failed (4), completed (5), and 4K-only requests do not reserve standard seasons.
        if request["is4k"].as_bool() == Some(true)
            || matches!(request["status"].as_u64(), Some(3..=5))
        {
            continue;
        }
        for n in request["seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(number)
        {
            unavailable.entry(n).or_insert_with(|| "Requested".into());
        }
    }
    // Always respect a blocked series; otherwise only fall back to series-level
    // non-partial status when Seerr supplied no per-season status rows at all.
    let whole = match info["status"].as_u64() {
        Some(6) => regular_status(info),
        Some(2 | 3 | 5) if !has_season_statuses && unavailable.is_empty() => regular_status(info),
        _ => None,
    };
    let mut rows: Vec<_> = raw["seasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let n = number(s)?;
            let episodes = s["episodeCount"].as_u64().filter(|&count| count > 0)?;
            Some(Season {
                number: n,
                episodes,
                unavailable: whole.clone().or_else(|| unavailable.get(&n).cloned()),
            })
        })
        .collect();
    rows.sort_by_key(|s| s.number);
    rows.dedup_by_key(|s| s.number);
    rows
}

fn catalog(raw: &Value, tmdb: u64, tv: bool) -> Result<CatalogMovie, String> {
    let movie = credit(raw, tv)
        .filter(|movie| movie.tmdb == tmdb)
        .ok_or(INVALID)?;
    let cast = raw["credits"]["cast"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|member| {
            let name = field(member, "name");
            if name.is_empty() {
                return None;
            }
            Some(CastMember {
                tmdb: id(member)?,
                name: name.into(),
                role: field(member, "character").into(),
                portrait: field(member, "profilePath").into(),
            })
        })
        .collect();
    let genres = raw["genres"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|genre| field(genre, "name"))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    let minutes = if tv {
        &raw["episodeRunTime"][0]
    } else {
        &raw["runtime"]
    }
    .as_u64()
    .unwrap_or(0);
    let mut runtime = match minutes {
        0 => String::new(),
        1..60 => format!("{minutes} min"),
        _ => format!("{}h {}m", minutes / 60, minutes % 60),
    };
    if tv && minutes > 0 {
        runtime.push_str(" per episode");
    }
    Ok(CatalogMovie {
        movie,
        cast,
        genres,
        runtime,
        backdrop: field(raw, "backdropPath").into(),
        status: status(&raw["mediaInfo"]),
        reserved: reserved(&raw["mediaInfo"]),
        seasons: if tv { seasons(raw) } else { vec![] },
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn filmography_keeps_all_roles_and_separates_tv_ids() {
        let raw = json!({
            "cast":[
                {"id":7,"mediaType":"movie","title":"Film","character":"A","releaseDate":"2024-02-01","voteAverage":8.25},
                {"id":7,"mediaType":"movie","title":"Film","character":"B"},
                {"id":7,"mediaType":"movie","title":"Film","character":"A"},
                {"id":7,"mediaType":"tv","name":"Show","firstAirDate":"2021-03-04","voteAverage":1,"voteCount":0},
                {"id":0,"mediaType":"movie","title":"Bad ID"}
            ],
            "crew":[
                {"id":7,"mediaType":"movie","title":"Film","job":"Writer"},
                {"id":8,"mediaType":"movie","originalTitle":"Future","job":"Producer","voteAverage":11}
            ]
        });
        let works = filmography(&raw).unwrap();
        assert_eq!(works.len(), 3);
        assert!(works[0].acting && works[0].crew && !works[0].tv);
        assert_eq!(works[0].role, "A · B");
        assert_eq!(works[0].crew_role, "Writer");
        assert_eq!(works[0].score, Some(8.25));
        assert_eq!(works[0].date, "2024-02-01");
        assert!(works[1].tv && works[1].acting && !works[1].crew);
        assert_eq!(works[1].date, "2021-03-04");
        assert!(works[1].score.is_none());
        assert!(works[2].crew && !works[2].acting);
        assert_eq!(works[2].title, "Future");
        assert!(works[2].score.is_none());
        assert!(filmography(&json!({})).is_err());
    }

    #[test]
    fn catalog_uses_tmdb_people_and_seerr_availability() {
        let raw = json!({
            "id":1, "title":"Film","runtime":112, "mediaInfo":{"status":5},
            "genres":[{"name":"Drama"}],
            "credits":{"cast":[{"id":3,"castId":100,"name":"Name","character":"Role","profilePath":"/abc.jpg"}]}
        });
        let movie = catalog(&raw, 1, false).unwrap();
        assert_eq!(movie.cast[0].tmdb, 3);
        assert_eq!(movie.cast[0].role, "Role");
        assert_eq!(movie.runtime, "1h 52m");
        assert_eq!(movie.status.as_deref(), Some("Available on Seerr"));
        assert!(catalog(&raw, 2, false).is_err());
        let tv = catalog(
            &json!({
                "id":1,"name":"Series","episodeRunTime":[42],"mediaInfo":{"status":2}
            }),
            1,
            true,
        )
        .unwrap();
        assert_eq!(tv.runtime, "42 min per episode");
        assert_eq!(tv.status.as_deref(), Some("Requested"));
        assert_eq!(status(&json!({"status":1,"status4k":1})), None);
        assert_eq!(
            status(&json!({"status4k":5})).as_deref(),
            Some("Available on Seerr (4K)")
        );
    }

    #[test]
    fn reject_foreign_or_ambiguous_artwork_and_insecure_session_cookies() {
        for path in [
            "",
            "//host/x.jpg",
            "/../x.jpg",
            "/%2F.jpg",
            "/ok.png?a",
            "/a.svg",
            "https://example.com/x.jpg",
        ] {
            assert_eq!(art_path(path, 1), None);
        }
        assert_eq!(
            art_path("/test-A.jpg", 900).as_deref(),
            Some("t/p/w1280/test-A.jpg")
        );
        for (width, expected) in [
            (0, "w185"),
            (185, "w185"),
            (186, "w342"),
            (342, "w342"),
            (343, "w500"),
            (500, "w500"),
            (501, "w780"),
            (780, "w780"),
            (781, "w1280"),
            (1280, "w1280"),
            (1600, "w1280"),
            (1920, "w1280"),
            (1921, "original"),
            (3840, "original"),
        ] {
            assert_eq!(
                art_path("/backdrop-01.jpg", width).as_deref(),
                Some(format!("t/p/{expected}/backdrop-01.jpg").as_str()),
                "width={width}"
            );
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            SET_COOKIE,
            HeaderValue::from_static("connect.sid=example; HttpOnly; Secure"),
        );
        assert!(cookie(&headers, "connect.sid", false).is_err());
        assert_eq!(
            cookie(&headers, "connect.sid", true).unwrap(),
            Some("example")
        );
        assert!(Seerr::login("http://example.com", "example", "disposable", false).is_err());
    }

    #[test]
    fn short_host_drops_scheme_port_and_path() {
        for (url, host) in [
            (
                "https://seerr.home.example.com:4433",
                "seerr.home.example.com",
            ),
            ("https://seerr.example.com/", "seerr.example.com"),
            ("http://127.0.0.1:5055/seerr", "127.0.0.1"),
            ("http://[fd00::1]:5055/seerr", "fd00::1"),
            ("http://[::1]", "::1"),
            ("::1", "::1"),
            ("seerr.local:5055", "seerr.local"),
            ("", ""),
        ] {
            assert_eq!(short_host(url), host, "{url}");
        }
    }

    #[test]
    fn display_names_are_one_line_and_never_an_address() {
        assert_eq!(
            display_name("  Family\r\n\tCinema\u{7} ").as_deref(),
            Some("Family Cinema")
        );
        assert_eq!(
            display_name("https://seerr.example.com:4433/").as_deref(),
            Some("seerr.example.com")
        );
        assert_eq!(display_name(" \n "), None);
        assert_eq!(display_name(&"é".repeat(200)).unwrap().chars().count(), 80);
    }

    #[test]
    fn server_title_is_optional_and_never_changes_the_account_key() {
        for (settings, title) in [
            (
                json!({"initialized":true,"applicationTitle":"  Family\nCinema "}),
                Some("Family Cinema"),
            ),
            (json!({"initialized":true,"applicationTitle":"  "}), None),
            (json!({"initialized":true}), None),
        ] {
            let (url, worker) = mock(vec![
                (200, "", settings),
                (
                    200,
                    "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                    json!({"id":5}),
                ),
                (200, "", json!({"id":5})),
            ]);
            let seerr = Seerr::login(&url, "tester", "test", false).unwrap();
            worker.join().unwrap();
            assert_eq!(seerr.title.as_deref(), title);
            assert_eq!(seerr.account_key(), (url, 5));
        }
    }

    #[test]
    fn only_standard_active_requests_and_media_reserve_a_title() {
        for status in 2..=5 {
            assert!(reserved(&json!({"status":status})), "{status}");
        }
        for info in [
            Value::Null,
            json!({"status":1}),
            json!({"status":6}),
            json!({"status":7}),
            json!({"status":1,"status4k":3}),
            json!({"status":1,"requests":[{"status":3},{"status":4},{"status":5}]}),
            json!({"status":1,"requests":[{"status":2,"is4k":true}]}),
        ] {
            assert!(!reserved(&info), "{info}");
        }
        assert!(reserved(
            &json!({"status":1,"requests":[{"status":1,"is4k":false}]})
        ));
    }

    type Reply = (u16, &'static str, Value);
    pub(crate) fn mock(replies: Vec<Reply>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/seerr", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for (code, headers, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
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
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                let mut buf = vec![0; length];
                reader.read_exact(&mut buf).unwrap();
                requests.push((head, serde_json::from_slice(&buf).unwrap_or_default()));
                let data = body.to_string();
                write!(stream, "HTTP/1.1 {code} Mock\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{data}", data.len()).unwrap();
            }
            requests
        });
        (address, worker)
    }

    #[test]
    fn seasons_exclude_specials_empty_entries_and_duplicates_and_mark_unavailable_rows() {
        let mut show = json!({
            "seasons":[
                {"seasonNumber":0,"episodeCount":4}, {"seasonNumber":4,"episodeCount":0},
                {"seasonNumber":3,"episodeCount":2}, {"seasonNumber":2,"episodeCount":8},
                {"seasonNumber":1,"episodeCount":9}, {"seasonNumber":2,"episodeCount":8}
            ],
            "mediaInfo":{"status":4, "seasons":[{"seasonNumber":1,"status":5}],
                         "requests":[{"status":1,"seasons":[{"seasonNumber":2}]},
                                     {"status":3,"seasons":[{"seasonNumber":3}]}]}
        });
        let rows = seasons(&show);
        assert_eq!(rows.iter().map(|s| s.number).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(rows[0].unavailable.as_deref(), Some("Available on Seerr"));
        assert_eq!(rows[1].unavailable.as_deref(), Some("Requested"));
        assert_eq!(rows[2].unavailable, None);
        show["mediaInfo"]["status"] = json!(6);
        assert!(seasons(&show).iter().all(|s| s.unavailable.is_some()));

        // Failed requests (4), 4K-only availability/requests, and newly announced
        // seasons on a series with status 5 remain requestable for standard HD.
        let mixed = json!({
            "seasons": [
                {"seasonNumber": 1, "episodeCount": 10},
                {"seasonNumber": 2, "episodeCount": 8},
                {"seasonNumber": 3, "episodeCount": 6}
            ],
            "mediaInfo": {
                "status": 5,
                "status4k": 5,
                "seasons": [
                    {"seasonNumber": 1, "status": 5},
                    {"seasonNumber": 2, "status": 1, "status4k": 5}
                ],
                "requests": [
                    {"status": 4, "seasons": [{"seasonNumber": 2}]},
                    {"status": 2, "is4k": true, "seasons": [{"seasonNumber": 3}]}
                ]
            }
        });
        let mixed_rows = seasons(&mixed);
        assert_eq!(mixed_rows.len(), 3);
        assert_eq!(
            mixed_rows[0].unavailable.as_deref(),
            Some("Available on Seerr")
        );
        assert_eq!(mixed_rows[1].unavailable, None);
        assert_eq!(mixed_rows[2].unavailable, None);
    }

    #[test]
    fn changed_availability_stops_a_season_request_before_posting() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=test; HttpOnly\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (
                200,
                "",
                json!({"id":8,"name":"Show","seasons":[{"seasonNumber":2,"episodeCount":8}],
                "mediaInfo":{"seasons":[{"seasonNumber":2,"status":3}]}}),
            ),
        ]);
        let client = Seerr::login(&url, "tester", "test", false).unwrap();
        assert!(
            client
                .request(8, Some(&[2]))
                .unwrap_err()
                .contains("availability changed")
        );
        let traffic = worker.join().unwrap();
        assert!(traffic[3].0.starts_with("GET /seerr/api/v1/tv/8 "));
    }

    #[test]
    fn sign_in_scope_and_explicit_requests_against_disposable_seerr() {
        let (url, worker) = mock(vec![
            (
                200,
                "Set-Cookie: _csrf=fixture\r\nSet-Cookie: XSRF-TOKEN=challenge\r\n",
                json!({"initialized":true,"cacheImages":true}),
            ),
            (
                200,
                "Set-Cookie: other=ignore\r\nSet-Cookie: connect.sid=s%3Atest; HttpOnly; Path=/\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (
                200,
                "",
                json!({"id":9,"name":"Person","birthday":"1980-06-01"}),
            ),
            (200, "", json!({"cast":[],"crew":[]})),
            (200, "", json!({"id":8,"title":"Film"})),
            (200, "", json!({"id":8,"name":"Show"})),
            (200, "", json!({})),
            (200, "", json!({"id":8,"title":"Film"})),
            (201, "", json!({"id":100})),
            (
                200,
                "",
                json!({"id":8,"name":"Show","seasons":[
                    {"seasonNumber":1,"episodeCount":10},
                    {"seasonNumber":2,"episodeCount":12},
                    {"seasonNumber":3,"episodeCount":8}
                ]}),
            ),
            (202, "", json!({"message":"none available"})),
            (
                200,
                "",
                json!({"id":8,"title":"Film","mediaInfo":{"status":2}}),
            ),
            (200, "", json!({})),
        ]);
        let seerr = Seerr::login(&url, "tester", "unused", false).unwrap();
        assert_eq!(seerr.name, url);
        assert_eq!(seerr.person(9).unwrap().born, "1980-06-01");
        assert!(seerr.credits(9).unwrap().is_empty());
        assert!(!seerr.movie(8).unwrap().movie.tv);
        assert!(seerr.series(8).unwrap().movie.tv);
        seerr.art("/example.jpg", 500).unwrap();
        seerr.request(8, None).unwrap();
        assert!(seerr.request(8, Some(&[])).is_err());
        assert!(seerr.request(8, Some(&[0])).is_err());
        assert!(seerr.request(8, Some(&[1, 1])).is_err());
        assert!(
            seerr
                .request(8, Some(&[1, 3]))
                .unwrap_err()
                .contains("no more seasons")
        );
        assert!(
            seerr
                .request(8, None)
                .unwrap_err()
                .contains("No new request")
        );
        seerr.logout();
        let requests = worker.join().unwrap();
        assert!(
            requests[0]
                .0
                .starts_with("GET /seerr/api/v1/settings/public ")
        );
        assert!(
            requests[1]
                .0
                .starts_with("POST /seerr/api/v1/auth/jellyfin ")
        );
        assert_eq!(
            requests[1].1,
            json!({"username":"tester","password":"unused"})
        );
        assert!(requests[2].0.starts_with("GET /seerr/api/v1/auth/me "));
        assert!(
            requests[4]
                .0
                .starts_with("GET /seerr/api/v1/person/9/combined_credits ")
        );
        assert!(
            requests[7]
                .0
                .starts_with("GET /seerr/imageproxy/tmdb/t/p/w500/example.jpg ")
        );
        assert!(!requests[7].0.to_lowercase().contains("cookie:"));
        assert_eq!(requests[9].1, json!({"mediaType":"movie","mediaId":8}));
        assert_eq!(
            requests[11].1,
            json!({"mediaType":"tv","mediaId":8,"seasons":[1,3]})
        );
        assert!(
            requests[13]
                .0
                .starts_with("POST /seerr/api/v1/auth/logout ")
        );
        for (index, (head, _)) in requests.iter().enumerate() {
            if head.starts_with("POST ") {
                assert!(head.to_lowercase().contains("x-xsrf-token: challenge"));
                assert!(head.contains("_csrf=fixture"));
            }
            assert_eq!(
                head.contains("connect.sid=s%3Atest"),
                index >= 2 && index != 7
            );
            assert!(!head.contains("other=ignore"));
        }
    }

    #[test]
    fn recent_requests_are_authenticated_and_scoped_to_the_signed_in_user() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized":true})),
            (
                200,
                "Set-Cookie: connect.sid=s%3Atest; HttpOnly; Path=/\r\n",
                json!({"id":5}),
            ),
            (200, "", json!({"id":5})),
            (
                200,
                "",
                json!({"results":[{"id":123,"status":2,"requestedBy":{"id":5}},{"id":55,"status":1,"requestedBy":{"id":8}}]}),
            ),
        ]);
        let api = Seerr::login(&url, "tester", "unused", false).unwrap();
        assert_eq!(api.recent_requests().unwrap(), [(123, 2)]);
        let calls = worker.join().unwrap();
        assert!(
            calls[3].0.starts_with(
                "GET /seerr/api/v1/request?take=50&skip=0&sort=modified&requestedBy=5 "
            )
        );
        assert!(
            calls[3]
                .0
                .to_lowercase()
                .contains("cookie: connect.sid=s%3atest")
        );
    }

    #[test]
    fn local_email_login_rejects_redirects_and_hides_secrets() {
        let (url, worker) = mock(vec![
            (200, "", json!({"initialized":true})),
            (
                307,
                "Location: /elsewhere\r\n",
                json!({"error":"private detail"}),
            ),
        ]);
        let error = Seerr::login(&url, "tester@example.test", "disposable", true)
            .err()
            .unwrap();
        assert!(error.contains("redirected"));
        assert!(!error.contains("private detail"));
        let requests = worker.join().unwrap();
        assert!(requests[1].0.starts_with("POST /seerr/api/v1/auth/local "));
        assert_eq!(
            requests[1].1,
            json!({"email":"tester@example.test","password":"disposable"})
        );
    }

    #[test]
    fn seerr_art_disk_cache_serves_warm_revisits_and_restarts_without_http() {
        use crate::artwork::cache::{ArtworkDiskCache, CacheConfig};
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };

        let sample_w342 = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0xaa, 0xbb];
        let sample_w500 = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x55];

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}/seerr");
        let stop = Arc::new(AtomicBool::new(false));
        let image_hits = Arc::new(AtomicUsize::new(0));
        let image_paths = Arc::new(Mutex::new(Vec::<String>::new()));

        let stop_bg = Arc::clone(&stop);
        let hits_bg = Arc::clone(&image_hits);
        let paths_bg = Arc::clone(&image_paths);
        let w342_bg = sample_w342.clone();
        let w500_bg = sample_w500.clone();

        let worker = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                let Ok((mut conn, _)) = listener.accept() else {
                    break;
                };
                if stop_bg.load(Ordering::Acquire) {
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
                if length > 0 {
                    let mut body = vec![0u8; length];
                    let _ = reader.read_exact(&mut body);
                }
                let req_line = head.lines().next().unwrap_or("").to_owned();
                if req_line.contains("/imageproxy/tmdb/") {
                    hits_bg.fetch_add(1, Ordering::AcqRel);
                    paths_bg.lock().unwrap().push(req_line.clone());
                    let body = if req_line.contains("/w500/") {
                        &w500_bg
                    } else {
                        &w342_bg
                    };
                    let _ = write!(
                        conn,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = conn.write_all(body);
                } else {
                    let (headers, text) = if req_line.contains("settings/public") {
                        (
                            "",
                            json!({"initialized": true, "cacheImages": true}).to_string(),
                        )
                    } else if req_line.contains("auth/jellyfin") {
                        (
                            "Set-Cookie: connect.sid=s%3Acachetest; HttpOnly; Path=/\r\n",
                            json!({"id": 5}).to_string(),
                        )
                    } else {
                        ("", json!({"id": 5}).to_string())
                    };
                    let _ = write!(
                        conn,
                        "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    );
                }
            }
        });

        struct StopGuard(Arc<AtomicBool>, std::net::SocketAddr);
        impl Drop for StopGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
                let _ = std::net::TcpStream::connect(self.1);
            }
        }
        let _guard = StopGuard(Arc::clone(&stop), addr);

        let dir = tempfile::TempDir::new().unwrap();
        let cache = Arc::new(ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                prune_interval: 0,
                ..CacheConfig::default()
            },
        ));
        let seerr = Seerr::login(&base_url, "tester", "unused", false)
            .unwrap()
            .with_art_cache(Arc::clone(&cache));

        // First fetch hits imageproxy once.
        assert_eq!(seerr.art("/poster.jpg", 342).unwrap(), sample_w342);
        assert_eq!(image_hits.load(Ordering::Acquire), 1);

        // Warm revisit at same bucket (342 and 300 both normalize to w342) -> 0 extra HTTP requests.
        assert_eq!(seerr.art("/poster.jpg", 342).unwrap(), sample_w342);
        assert_eq!(seerr.art("/poster.jpg", 300).unwrap(), sample_w342);
        assert_eq!(image_hits.load(Ordering::Acquire), 1);

        // Simulated restart with fresh Seerr + fresh ArtworkDiskCache over same directory -> 0 HTTP!
        let restarted = Seerr::login(&base_url, "tester", "unused", false)
            .unwrap()
            .with_art_cache(Arc::new(ArtworkDiskCache::at(dir.path().to_path_buf())));
        assert_eq!(restarted.art("/poster.jpg", 342).unwrap(), sample_w342);
        assert_eq!(image_hits.load(Ordering::Acquire), 1);

        // Distinct width bucket fetches once and caches independently.
        assert_eq!(restarted.art("/poster.png", 500).unwrap(), sample_w500);
        assert_eq!(image_hits.load(Ordering::Acquire), 2);
        assert_eq!(restarted.art("/poster.png", 500).unwrap(), sample_w500);
        assert_eq!(image_hits.load(Ordering::Acquire), 2);

        let paths = image_paths.lock().unwrap().clone();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].starts_with("GET /seerr/imageproxy/tmdb/t/p/w342/poster.jpg "));
        assert!(paths[1].starts_with("GET /seerr/imageproxy/tmdb/t/p/w500/poster.png "));

        drop(_guard);
        let _ = worker.join();
    }
}
