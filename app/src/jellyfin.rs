//! Session-only Jellyfin API. All I/O here is blocking and belongs on a worker.
//! Never include URLs, request errors or server response bodies in UI errors.
use reqwest::{
    Method, Url,
    blocking::{Client, RequestBuilder, Response},
    header::{AUTHORIZATION, HeaderValue},
    redirect::Policy,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Read,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

mod chapters;
mod details;
mod discovery;
mod dto;
mod quality;
mod recovery;
pub(crate) mod socket;
mod subtitles;
pub(crate) mod syncplay;
mod tv;
mod watchlist;
pub(crate) use discovery::DiscoveryIndex;
pub use quality::{
    ProbeError, ProbeState, QualityMode, SourceAdvice, StreamRequest, ThroughputSample,
    ThroughputTracker, assess_source, format_mbps_from_bps, max_bitrate_for_mode,
    short_reason_label,
};
pub use subtitles::Subtitle;
pub use tv::{Season, Segment};

const INVALID: &str = "Unexpected Jellyfin response. Check the address and try again.";
const EXPIRED: &str = "This Quick Connect code has expired. Request a new code.";
const TICKS: f64 = 10_000_000.0;
const MOVIE_FIELDS: &str =
    "Overview,DateCreated,ProviderIds,MediaSources,MediaStreams,Chapters,Genres";
const LIST_FIELDS: &str = "Overview,DateCreated,ProviderIds,Genres";
const FAVORITE_SYNC_FIELDS: &str = "ProviderIds";
pub const PAGE_SIZE: usize = 120;

/// Conservative Jellyfin `GET /Items` filters forwarded from Library filters.
/// Always a superset of local `Filters::matches_movie`; client-side refinement
/// still enforces multi-Must, Exclude, runtime bounds, and strict `>` rating.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryFilter {
    /// Jellyfin genre names joined with `|` (`Genres=A|B`, server OR semantics).
    pub genres: Vec<String>,
    /// Inclusive production years joined with `,` (`Years=1990,1991,...`).
    pub years: Vec<u32>,
    /// Inclusive minimum community rating in hundredths (`750` => `MinCommunityRating=7.5`).
    pub min_rating_hundredths: Option<u32>,
}

impl LibraryFilter {
    pub(crate) fn query_params(&self) -> Vec<(&'static str, String)> {
        let mut params = Vec::new();
        let genres: Vec<&str> = self
            .genres
            .iter()
            .map(|g| g.trim())
            .filter(|g| !g.is_empty())
            .collect();
        if !genres.is_empty() {
            params.push(("Genres", genres.join("|")));
        }
        if !self.years.is_empty() {
            let years = self
                .years
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            params.push(("Years", years));
        }
        if let Some(min_rating) = self.min_rating_hundredths {
            params.push(("MinCommunityRating", format_rating_hundredths(min_rating)));
        }
        params
    }
}

fn format_rating_hundredths(hundredths: u32) -> String {
    let whole = hundredths / 100;
    let frac = hundredths % 100;
    if frac == 0 {
        whole.to_string()
    } else if frac.is_multiple_of(10) {
        format!("{whole}.{}", frac / 10)
    } else {
        format!("{whole}.{frac:02}")
    }
}

#[derive(Clone)]
struct Api {
    base: Url,
    client: Client,
    authorization: String,
    device_id: String,
}

#[derive(Clone)]
pub struct Pairing {
    pub code: String,
    secret: String,
    api: Api,
}

const IMAGE_TAG_GEN_LIMIT: usize = 8_192;

#[derive(Default)]
struct ImageTagCache {
    current: HashMap<(String, &'static str), String>,
    previous: HashMap<(String, &'static str), String>,
}

impl ImageTagCache {
    fn record(&mut self, id: &str, kind: &'static str, tag: &str) {
        if !valid_id(id) || !valid_id(tag) {
            return;
        }
        let key = (id.to_owned(), kind);
        self.previous.remove(&key);
        if self.current.len() >= IMAGE_TAG_GEN_LIMIT && !self.current.contains_key(&key) {
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(key, tag.to_owned());
    }

    fn get(&self, id: &str, kind: &'static str) -> Option<String> {
        let key = (id.to_owned(), kind);
        self.current
            .get(&key)
            .or_else(|| self.previous.get(&key))
            .cloned()
    }
}

fn static_image_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "Primary" => Some("Primary"),
        "Backdrop" => Some("Backdrop"),
        "Thumb" => Some("Thumb"),
        "Screenshot" => Some("Screenshot"),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Server {
    pub name: String,
    pub server_name: String,
    pub id: String,
    server_id: String,
    user: String,
    username: String,
    device_id: String,
    token: String,
    api: Api,
    image_tags: Arc<Mutex<ImageTagCache>>,
    #[cfg(test)]
    art_cache: Option<Arc<crate::artwork::cache::ArtworkDiskCache>>,
}

/// Private stream fields are constructed only from the authenticated API
/// origin and a validated item ID. Never trust Paths or RemoteTrailers.
#[derive(Clone)]
pub(crate) struct LocalTrailer {
    pub(crate) url: String,
    pub(crate) authorization: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// The expected server rejected the saved token or account identity.
    Rejected(String),
    /// Server unreachable, timed out, mismatched server ID, redirect, or unexpected reply.
    Unavailable(String),
}

#[derive(Clone)]
pub struct Movie {
    pub id: String,
    pub series: bool,
    pub series_id: Option<String>,
    pub season_number: Option<u32>,
    pub episode_number: Option<u32>,
    pub played: bool,
    pub title: String,
    pub year: String,
    pub premiere: String,
    pub overview: String,
    pub genres: Vec<String>,
    pub rating: String,
    pub critic_score: Option<f64>,
    pub runtime: String,
    pub added: String,
    pub key: String,
    pub sources: Vec<Source>,
    pub resume: f64,
    pub last_played: String,
    pub(crate) local_playback: Option<std::time::Instant>,
    pub duration: f64,
    pub chapters: Vec<(f64, String)>,
    pub has_poster: bool,
    pub poster_tag: Option<String>,
    pub has_backdrop: bool,
    pub backdrop_tag: Option<String>,
    pub parent_backdrop_id: Option<String>,
    pub parent_backdrop_tag: Option<String>,
    pub has_thumb: bool,
    pub thumb_tag: Option<String>,
    pub series_poster_tag: Option<String>,
    episode: bool,
    score: Option<f64>,
    credit: Option<Box<details::Credit>>,
    account: String,
    /// False when parsed from a slim list page that omitted `MediaSources`/`Chapters`
    /// and therefore needs on-demand `Items/{id}` hydration before playback.
    pub(crate) playback_hydrated: bool,
}

#[derive(Clone)]
pub struct MovieInfo {
    pub movie: Movie,
    pub cast: Vec<CastMember>,
    pub genres: Vec<String>,
    pub directors: Vec<String>,
    pub certification: String,
    pub has_backdrop: bool,
    pub landscape: Option<(String, &'static str)>,
    pub landscape_tag: Option<String>,
}

#[derive(Clone)]
pub struct CastMember {
    pub id: String,
    pub name: String,
    pub role: String,
    pub has_image: bool,
    pub image_tag: Option<String>,
}

#[derive(Clone)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub biography: String,
    pub birthplace: String,
    pub born: String,
    pub died: String,
    pub tmdb: Option<u64>,
    pub has_image: bool,
    pub image_tag: Option<String>,
}

#[derive(Clone)]
pub struct Source {
    pub id: String,
    pub quality: String,
    pub bitrate: String,
    pub bitrate_bps: Option<u64>,
    pub name: String,
}

#[derive(Clone)]
pub struct Stream {
    pub method: &'static str,
    pub url: String,
    pub authorization: String,
    pub transcode_reason: Option<String>,
    pub bitrate_bps: Option<u64>,
    pub quality: QualityMode,
    pub capped_bitrate_bps: Option<u64>,
    pub external_subtitles: Vec<Subtitle>,
    api: Api,
    item: String,
    source: String,
    session: String,
    subtitle_routes: Vec<subtitles::Delivery>,
}

#[derive(Clone)]
pub enum StreamOffer {
    Ready(Stream),
    ConversionRequired { stream: Stream, explanation: String },
}

struct PlaybackRoute {
    url: Url,
    method: &'static str,
    transcode_reason: Option<String>,
    bitrate_bps: Option<u64>,
    external_subtitles: Vec<Subtitle>,
    subtitle_routes: Vec<subtitles::Delivery>,
}

pub(crate) fn server_base(address: &str) -> Result<Url, String> {
    const FORMAT: &str = "Enter the full server address, including https:// or http://.";
    let address = address.trim().trim_end_matches('/');
    let url = Url::parse(address).map_err(|_| FORMAT)?;
    if !matches!(url.scheme(), "https" | "http")
        || !address.contains("://")
        || address.contains(['\\', '@'])
        || address.chars().any(char::is_whitespace)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(
            "Use the server address only, without credentials, a query or a page link.".into(),
        );
    }
    let host = url.host_str().ok_or(FORMAT)?;
    let local = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        Err(_) => !host.contains('.') || host.ends_with(".local") || host.ends_with(".home.arpa"),
    };
    if url.scheme() == "http" && !local {
        return Err("Use HTTPS for remote servers to protect your Jellyfin session.".into());
    }
    Ok(url)
}

pub(crate) fn normalize_address(address: &str) -> Result<String, String> {
    Ok(server_base(address)?.as_str().trim_end_matches('/').into())
}

pub(crate) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn valid_tag(value: &str) -> Option<String> {
    valid_id(value).then(|| value.to_owned())
}

pub(super) fn first_valid_tag(v: &Value) -> Option<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find_map(valid_tag)
}

impl Api {
    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(&format!(
            "{}/{path}",
            self.base.path().trim_end_matches('/')
        ));
        url
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let mut header = HeaderValue::from_str(&self.authorization)
            .expect("only ASCII device details and validated tokens");
        header.set_sensitive(true);
        self.client
            .request(method, self.url(path))
            .header(AUTHORIZATION, header)
    }
}

fn response(request: RequestBuilder) -> Result<Response, String> {
    let r = request.send().map_err(|e| {
        if e.is_timeout() {
            "Jellyfin took too long to respond. Try again."
        } else {
            "Couldn’t reach Jellyfin. Check the address, network and certificate."
        }
    })?;
    match r.status().as_u16() {
        200..=299 => Ok(r),
        300..=399 => Err("Jellyfin redirected the request. Enter the final server address.".into()),
        401 => Err(
            "Jellyfin rejected the sign-in. Check your username and password or reconnect.".into(),
        ),
        403 => Err("Jellyfin denied access. Check your permissions or reconnect.".into()),
        404 => Err(
            "Jellyfin couldn’t find this item or endpoint. Check the address or refresh.".into(),
        ),
        code => Err(format!("Jellyfin returned HTTP {code}. Try again.")),
    }
}

fn bytes(response: Response, max: u64) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    response
        .take(max + 1)
        .read_to_end(&mut data)
        .map_err(|_| "Jellyfin interrupted the transfer.")?;
    if data.len() as u64 > max {
        return Err("Jellyfin’s response was too large.".into());
    }
    Ok(data)
}

fn json_response<T: serde::de::DeserializeOwned>(request: RequestBuilder) -> Result<T, String> {
    let r = response(request)?;
    serde_json::from_slice(&bytes(r, 16 << 20)?).map_err(|_| INVALID.into())
}

fn data(request: RequestBuilder) -> Result<Value, String> {
    json_response(request)
}

fn field<'a>(v: &'a Value, name: &str) -> &'a str {
    v[name].as_str().unwrap_or_default().trim()
}

impl Api {
    fn new(address: &str) -> Result<Self, String> {
        let device_id = Uuid::new_v4().simple().to_string();
        Self::with_device(address, &device_id)
    }

    fn with_device(address: &str, device_id: &str) -> Result<Self, String> {
        if !valid_id(device_id) {
            return Err(INVALID.into());
        }
        let base = server_base(address)?;
        Ok(Self {
            base,
            client: Client::builder()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(7))
                .timeout(Duration::from_secs(20))
                .tcp_keepalive(Duration::from_secs(30))
                .pool_idle_timeout(Duration::from_secs(60))
                .pool_max_idle_per_host(8)
                .build()
                .map_err(|_| "Couldn’t initialise the Jellyfin connection.")?,
            authorization: format!(
                "MediaBrowser Client=\"FinSeerr\", Device=\"{}\", DeviceId=\"{device_id}\", Version=\"{}\"",
                std::env::consts::OS,
                env!("CARGO_PKG_VERSION")
            ),
            device_id: device_id.into(),
        })
    }
}

impl Pairing {
    pub fn begin(address: &str) -> Result<Self, String> {
        let api = Api::new(address)?;
        let start = api.request(Method::POST, "QuickConnect/Initiate");
        let raw = start
            .send()
            .map_err(|_| "Couldn’t reach Jellyfin. Check the address, network and certificate.")?;
        match raw.status().as_u16() {
            200 => (),
            401 | 403 => {
                return Err(
                    "Quick Connect is unavailable. Check that it’s enabled in Jellyfin.".into(),
                );
            }
            300..=399 => {
                return Err(
                    "Enter the final server address, including the correct scheme and base path."
                        .into(),
                );
            }
            _ => {
                return Err(
                    "Quick Connect failed. Check the server address and Jellyfin settings.".into(),
                );
            }
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Code {
            code: String,
            secret: String,
        }
        let Code { code, secret } =
            serde_json::from_slice(&bytes(raw, 65536)?).map_err(|_| INVALID)?;
        if !(4..=12).contains(&code.len())
            || !code.bytes().all(|b| b.is_ascii_digit())
            || !valid_id(&secret)
        {
            return Err(INVALID.into());
        }
        Ok(Self { code, secret, api })
    }

    pub fn complete(&self) -> Result<Option<Server>, String> {
        let status = self
            .api
            .request(Method::GET, "QuickConnect/Connect")
            .query(&[("secret", &self.secret)])
            .send()
            .map_err(|_| "Couldn’t check the code. Please try again.")?;
        if status.status().as_u16() == 404 {
            return Err(EXPIRED.into());
        }
        if !status.status().is_success() {
            return Err("Couldn’t verify the code. Check Quick Connect in Jellyfin.".into());
        }
        let state: Value = serde_json::from_slice(&bytes(status, 65536)?).map_err(|_| INVALID)?;
        if !state["Authenticated"].as_bool().ok_or(INVALID)? {
            return Ok(None);
        }
        let auth = data(
            self.api
                .request(Method::POST, "Users/AuthenticateWithQuickConnect")
                .json(&json!({"Secret": self.secret})),
        )?;
        Server::authenticated(self.api.clone(), auth).map(Some)
    }
}

impl Server {
    pub fn login(address: &str, username: &str, password: &str) -> Result<Self, String> {
        let username = username.trim();
        if username.is_empty() {
            return Err("Enter your Jellyfin username.".into());
        }
        let api = Api::new(address)?;
        let auth = data(
            api.request(Method::POST, "Users/AuthenticateByName")
                .json(&json!({"Username": username, "Pw": password})),
        )?;
        let mut server = Self::authenticated(api, auth)?;
        if server.username.is_empty() {
            server.username = username.into();
        }
        Ok(server)
    }

    /// Restore a saved session token after verifying the server identity before
    /// transmitting the token on the wire.
    pub fn restore(
        address: &str,
        expected_server_id: &str,
        expected_user_id: &str,
        device_id: &str,
        token: &str,
    ) -> Result<Self, RestoreError> {
        if ![expected_server_id, expected_user_id, device_id, token]
            .into_iter()
            .all(valid_id)
        {
            return Err(RestoreError::Rejected(
                "Your saved sign-in is no longer valid. Sign in again to reconnect.".into(),
            ));
        }
        let mut api = Api::with_device(address, device_id).map_err(RestoreError::Unavailable)?;
        let info = data(
            api.request(Method::GET, "System/Info/Public")
                .timeout(Duration::from_secs(5)),
        )
        .map_err(RestoreError::Unavailable)?;
        let server = field(&info, "Id");
        if !valid_id(server) || server != expected_server_id {
            return Err(RestoreError::Unavailable(
                "This address did not match the saved Jellyfin server. Reconnect or forget this saved sign-in.".into(),
            ));
        }
        let name = match field(&info, "ServerName") {
            "" => api.base.host_str().unwrap_or("Jellyfin"),
            name => name,
        };
        api.authorization.push_str(&format!(", Token=\"{token}\""));
        let reply = api
            .request(Method::GET, "Users/Me")
            .timeout(Duration::from_secs(5))
            .send()
            .map_err(|e| {
                RestoreError::Unavailable(if e.is_timeout() {
                    "Jellyfin took too long to respond. Try again.".into()
                } else {
                    "Couldn’t reach Jellyfin. Check the address, network and certificate.".into()
                })
            })?;
        match reply.status().as_u16() {
            200..=299 => {}
            401 | 403 => {
                return Err(RestoreError::Rejected(
                    "Your saved sign-in expired or was revoked. Sign in again to reconnect.".into(),
                ));
            }
            300..=399 => {
                return Err(RestoreError::Unavailable(
                    "Jellyfin redirected the request. Enter the final server address.".into(),
                ));
            }
            code => {
                return Err(RestoreError::Unavailable(format!(
                    "Jellyfin returned HTTP {code}. Try again."
                )));
            }
        }
        let me: Value =
            serde_json::from_slice(&bytes(reply, 1 << 20).map_err(RestoreError::Unavailable)?)
                .map_err(|_| RestoreError::Unavailable(INVALID.into()))?;
        let user = field(&me, "Id");
        let user_server = field(&me, "ServerId");
        if user != expected_user_id
            || (!user_server.is_empty() && user_server != expected_server_id)
        {
            return Err(RestoreError::Rejected(
                "Your saved sign-in did not match this account. Sign in again to reconnect.".into(),
            ));
        }
        let username = field(&me, "Name");
        let device_id = api.device_id.clone();
        Ok(Self {
            name: name.into(),
            server_name: name.into(),
            id: format!("{server}:{user}"),
            server_id: server.into(),
            user: user.into(),
            username: username.into(),
            device_id,
            token: token.into(),
            api,
            image_tags: Arc::new(Mutex::new(ImageTagCache::default())),
            #[cfg(test)]
            art_cache: None,
        })
    }

    pub(crate) fn apply_nickname(&mut self, nickname: &str) {
        let trimmed = nickname.trim();
        self.name = if trimmed.is_empty() {
            self.server_name.clone()
        } else {
            trimmed.to_owned()
        };
    }

    pub(crate) fn server_name(&self) -> &str {
        &self.server_name
    }

    pub(crate) fn address(&self) -> String {
        self.api.base.as_str().trim_end_matches('/').into()
    }

    pub(crate) fn server_id(&self) -> &str {
        &self.server_id
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.user
    }

    pub(crate) fn username(&self) -> &str {
        &self.username
    }

    pub(crate) fn device_id(&self) -> &str {
        &self.device_id
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    fn authenticated(mut api: Api, auth: Value) -> Result<Self, String> {
        let token = field(&auth, "AccessToken");
        let user = field(&auth["User"], "Id");
        let username = field(&auth["User"], "Name");
        let server = field(&auth, "ServerId");
        if ![token, user, server].into_iter().all(valid_id) {
            return Err(INVALID.into());
        }
        let info = data(
            api.request(Method::GET, "System/Info/Public")
                .timeout(Duration::from_secs(3)),
        )
        .unwrap_or_default();
        api.authorization.push_str(&format!(", Token=\"{token}\""));
        let name = match field(&info, "ServerName") {
            "" => api.base.host_str().unwrap_or("Jellyfin"),
            name => name,
        };
        let device_id = api.device_id.clone();
        Ok(Self {
            name: name.into(),
            server_name: name.into(),
            id: format!("{server}:{user}"),
            server_id: server.into(),
            user: user.into(),
            username: username.into(),
            device_id,
            token: token.into(),
            api,
            image_tags: Arc::new(Mutex::new(ImageTagCache::default())),
            #[cfg(test)]
            art_cache: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_art_cache(
        mut self,
        cache: Arc<crate::artwork::cache::ArtworkDiskCache>,
    ) -> Self {
        self.art_cache = Some(cache);
        self
    }

    pub(super) fn artwork_cache(&self) -> Option<&crate::artwork::cache::ArtworkDiskCache> {
        #[cfg(test)]
        {
            self.art_cache.as_deref()
        }
        #[cfg(not(test))]
        {
            crate::artwork::cache::ArtworkDiskCache::global()
        }
    }

    pub(super) fn remember_image_tag(&self, id: &str, kind: &str, tag: &str) {
        let Some(kind) = static_image_kind(kind) else {
            return;
        };
        let mut cache = self.image_tags.lock().unwrap_or_else(|e| e.into_inner());
        cache.record(id, kind, tag);
    }

    pub(super) fn cached_image_tag(&self, id: &str, kind: &str) -> Option<String> {
        let kind = static_image_kind(kind)?;
        let cache = self.image_tags.lock().unwrap_or_else(|e| e.into_inner());
        cache.get(id, kind)
    }

    pub(super) fn record_movie_tags(&self, movie: &Movie) {
        let mut cache = self.image_tags.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tag) = movie.poster_tag.as_deref() {
            cache.record(&movie.id, "Primary", tag);
        }
        if let Some(tag) = movie.backdrop_tag.as_deref() {
            cache.record(&movie.id, "Backdrop", tag);
        }
        if let (Some(parent), Some(tag)) = (
            movie.parent_backdrop_id.as_deref(),
            movie.parent_backdrop_tag.as_deref(),
        ) {
            cache.record(parent, "Backdrop", tag);
        }
        if let Some(tag) = movie.thumb_tag.as_deref() {
            cache.record(&movie.id, "Thumb", tag);
        }
        if let (Some(series_id), Some(tag)) = (
            movie.series_id.as_deref(),
            movie.series_poster_tag.as_deref(),
        ) {
            cache.record(series_id, "Primary", tag);
        }
    }

    pub(super) fn parse_movie(&self, v: &Value) -> Result<Movie, String> {
        let movie = Movie::parse(v, &self.id)?;
        self.record_movie_tags(&movie);
        Ok(movie)
    }

    pub(super) fn parse_episode(
        &self,
        v: &Value,
        fallback_series_id: Option<&str>,
    ) -> Result<Movie, String> {
        let movie = Movie::parse_episode(v, &self.id, fallback_series_id)?;
        self.record_movie_tags(&movie);
        Ok(movie)
    }
}

impl Server {
    #[cfg(test)]
    pub fn movies(&self, offset: usize, search: &str) -> Result<Vec<Movie>, String> {
        let request = self.api.request(Method::GET, "Items");
        let request = if search.is_empty() {
            request
        } else {
            request.query(&[("SearchTerm", search)])
        };
        self.movie_page(request, offset)
    }

    #[cfg(test)]
    pub fn library_titles(
        &self,
        offset: usize,
        search: &str,
        kind: &str,
    ) -> Result<Vec<Movie>, String> {
        self.library_titles_page(offset, search, kind, &LibraryFilter::default())
            .map(|(items, _)| items)
    }

    pub fn library_titles_page(
        &self,
        offset: usize,
        search: &str,
        kind: &str,
        filter: &LibraryFilter,
    ) -> Result<(Vec<Movie>, usize), String> {
        let (item_types, allow_movie, allow_series) =
            match kind.trim().to_ascii_lowercase().as_str() {
                "all" => ("Movie,Series", true, true),
                "movies" => ("Movie", true, false),
                "tv" => ("Series", false, true),
                _ => return Err(INVALID.into()),
            };
        let mut request = self.api.request(Method::GET, "Items");
        if !search.is_empty() {
            request = request.query(&[("SearchTerm", search)]);
        }
        let filter_params = filter.query_params();
        if !filter_params.is_empty() {
            request = request.query(&filter_params);
        }
        self.items_page_with_count(
            request,
            offset,
            item_types,
            LIST_FIELDS,
            false,
            |item_type| match item_type {
                "" | "Movie" => allow_movie,
                "Series" => allow_series,
                _ => false,
            },
        )
    }

    /// Fetch full playback metadata (`MediaSources`, `MediaStreams`, `Chapters`, `UserData`)
    /// for a single slim Library movie or episode on demand via `Items/{id}`.
    pub fn playback_item(&self, movie: &Movie) -> Result<Movie, String> {
        if self.id != movie.account || movie.is_series() || !valid_id(&movie.id) {
            return Err("Select a copy from the current library.".into());
        }
        let expected_type = if movie.is_episode() {
            "Episode"
        } else {
            "Movie"
        };
        let item = data(
            self.api
                .request(Method::GET, &format!("Items/{}", movie.id))
                .query(&[
                    ("UserId", self.user.as_str()),
                    ("Fields", MOVIE_FIELDS),
                    ("EnableUserData", "true"),
                ]),
        )?;
        let actual = field(&item, "Id");
        if !(actual.eq_ignore_ascii_case(&movie.id)
            || matches!(
                (Uuid::parse_str(actual), Uuid::parse_str(&movie.id)),
                (Ok(a), Ok(b)) if a == b
            ))
            || field(&item, "Type") != expected_type
        {
            return Err(INVALID.into());
        }
        let mut parsed = Movie::parse(&item, &self.id)?;
        if movie.is_episode() {
            parsed.title = tv::episode_display_name(&item, &parsed);
        }
        Ok(parsed)
    }

    pub fn resume_movies(&self) -> Result<Vec<Movie>, String> {
        // The resume endpoint orders by last play, independent of library pagination.
        let reply = data(
            self.api
                .request(Method::GET, "UserItems/Resume")
                .timeout(Duration::from_secs(3))
                .query(&[
                    ("UserId", self.user.as_str()),
                    ("MediaTypes", "Video"),
                    ("IncludeItemTypes", "Movie,Episode"),
                    ("Fields", MOVIE_FIELDS),
                    ("EnableUserData", "true"),
                    ("EnableTotalRecordCount", "false"),
                    ("Limit", "8"),
                ]),
        )?;
        Ok(reply["Items"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .filter(|item| matches!(field(item, "Type"), "Movie" | "Episode"))
            .filter_map(|item| {
                let mut movie = self.parse_movie(item).ok()?;
                if movie.is_episode() {
                    movie.title = tv::episode_display_name(item, &movie);
                }
                Some(movie)
            })
            .filter(|movie| movie.resume > 0.)
            .take(8)
            .collect())
    }

    pub(crate) fn local_trailer_indexed(
        &self,
        index: Option<&DiscoveryIndex>,
        tmdb: u64,
        title: &str,
    ) -> Option<LocalTrailer> {
        if tmdb == 0 || title.trim().is_empty() {
            return None;
        }
        if let Some(index) = index
            && let Some(known) = index.movie_id_if_ready(tmdb)
        {
            return known.and_then(|item_id| self.local_trailer_for_item(&item_id));
        }
        self.local_trailer(tmdb, title)
    }

    pub(crate) fn local_trailer(&self, tmdb: u64, title: &str) -> Option<LocalTrailer> {
        if tmdb == 0 || title.trim().is_empty() {
            return None;
        }
        let timeout = Duration::from_secs(3);
        let movies = data(
            self.api
                .request(Method::GET, "Items")
                .query(&[
                    ("UserId", self.user.as_str()),
                    ("IncludeItemTypes", "Movie"),
                    ("Recursive", "true"),
                    ("CollapseBoxSetItems", "false"),
                    ("Fields", "ProviderIds"),
                    ("EnableImages", "false"),
                    ("AnyProviderIdEquals", &format!("Tmdb.{tmdb}")),
                    ("SearchTerm", title),
                    ("Limit", "24"),
                ])
                .timeout(timeout),
        )
        .ok()?;
        // Jellyfin can ignore AnyProviderIdEquals. Never accept title alone.
        let item = movies["Items"].as_array()?.iter().find(|m| {
            m["Type"] == "Movie" && provider_tmdb(m) == Some(tmdb) && valid_id(field(m, "Id"))
        })?;
        self.local_trailer_for_item(field(item, "Id"))
    }

    fn local_trailer_for_item(&self, item: &str) -> Option<LocalTrailer> {
        if !valid_id(item) {
            return None;
        }
        let timeout = Duration::from_secs(3);
        let trailers = data(
            self.api
                .request(
                    Method::GET,
                    &format!("Users/{}/Items/{item}/LocalTrailers", self.user),
                )
                .timeout(timeout),
        )
        .ok()?;
        let clip = trailers.as_array()?.iter().find(|t| {
            valid_id(field(t, "Id"))
                && field(t, "Id") != item
                && matches!(field(t, "Type"), "" | "Trailer" | "Video")
                && !matches!(field(t, "LocationType"), "Remote" | "Virtual")
                && t["RunTimeTicks"]
                    .as_f64()
                    .is_none_or(|n| (30.0..=300.0).contains(&(n / TICKS)))
                && !crate::trailers::unwanted(field(t, "Name"), "")
        })?;
        let id = field(clip, "Id");
        let mut url = self.api.url(&format!("Videos/{id}/stream"));
        url.query_pairs_mut().append_pair("Static", "true");
        Some(LocalTrailer {
            url: url.into(),
            authorization: self.api.authorization.clone(),
        })
    }

    pub fn matching(&self, movie: &Movie) -> Result<Vec<Movie>, String> {
        let provider = match movie
            .key
            .strip_prefix("movie:")
            .and_then(|key| key.split_once(':'))
        {
            Some(("tmdb", id))
                if id
                    .parse::<u64>()
                    .is_ok_and(|n| n != 0 && n.to_string() == id) =>
            {
                format!("Tmdb.{id}")
            }
            Some(("imdb", id)) if valid_imdb(id) => format!("Imdb.{id}"),
            _ => return Ok(Vec::new()),
        };
        // Jellyfin can ignore AnyProviderIdEquals. Search the whole library by
        // title as well, but never use a title match as proof of identity.
        let request = self.api.request(Method::GET, "Items").query(&[
            ("AnyProviderIdEquals", provider.as_str()),
            ("SearchTerm", movie.title.as_str()),
        ]);
        let mut candidates = self.movie_page(request, 0)?;
        candidates.retain(|other| other.key == movie.key);
        Ok(candidates)
    }

    fn movie_page(&self, request: RequestBuilder, offset: usize) -> Result<Vec<Movie>, String> {
        self.items_page_with_count(request, offset, "Movie", MOVIE_FIELDS, true, |item_type| {
            matches!(item_type, "" | "Movie")
        })
        .map(|(items, _)| items)
    }

    fn items_page_with_count(
        &self,
        request: RequestBuilder,
        offset: usize,
        item_types: &str,
        fields: &str,
        full_fields: bool,
        accept: impl Fn(&str) -> bool,
    ) -> Result<(Vec<Movie>, usize), String> {
        let reply: dto::ItemsPageDto<dto::ItemDto> = json_response(request.query(&[
            ("UserId", self.user.as_str()),
            ("IncludeItemTypes", item_types),
            ("Recursive", "true"),
            ("CollapseBoxSetItems", "false"),
            ("Fields", fields),
            ("EnableUserData", "true"),
            ("EnableTotalRecordCount", "false"),
            ("EnableImages", "true"),
            ("EnableImageTypes", "Primary,Backdrop,Thumb"),
            ("ImageTypeLimit", "1"),
            ("SortBy", "DateCreated,SortName"),
            ("SortOrder", "Descending,Ascending"),
            ("StartIndex", &offset.to_string()),
            ("Limit", &PAGE_SIZE.to_string()),
        ]))?;
        let raw_len = reply.items.len();
        let items: Vec<Movie> = reply
            .items
            .into_iter()
            .filter(|item| accept(item.item_type()))
            .map(|item| item.into_movie(&self.id, full_fields))
            .collect::<Result<_, _>>()?;
        for movie in &items {
            self.record_movie_tags(movie);
        }
        Ok((items, raw_len))
    }

    pub fn poster(&self, item_id: &str) -> Result<Vec<u8>, String> {
        self.art(item_id, "Primary", 420)
    }

    pub fn poster_with_tag(&self, item_id: &str, tag: Option<&str>) -> Result<Vec<u8>, String> {
        self.art_with_tag(item_id, "Primary", 420, tag)
    }

    fn probe_bitrate_once(
        &self,
        requested_bytes: u64,
        timeout: Duration,
    ) -> Result<ThroughputSample, ProbeError> {
        let size = requested_bytes.clamp(
            quality::MIN_SAMPLE_BYTES,
            quality::MAX_SUSTAINED_PROBE_BYTES,
        );
        let request = self
            .api
            .request(Method::GET, "Playback/BitrateTest")
            .query(&[("Size", size.to_string())])
            .timeout(timeout);
        let started = Instant::now();
        let mut resp = request.send().map_err(|_| ProbeError::Offline)?;
        if !resp.status().is_success() {
            return Err(ProbeError::Unknown);
        }
        let body_started = Instant::now();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total_bytes = 0u64;
        let mut midpoint: Option<(u64, Instant)> = None;
        loop {
            let n = resp.read(&mut buf).map_err(|_| ProbeError::Offline)?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > quality::MAX_PROBE_READ_BYTES {
                return Err(ProbeError::Unknown);
            }
            if midpoint.is_none()
                && total_bytes >= 256 * 1024
                && body_started.elapsed() >= Duration::from_millis(250)
            {
                midpoint = Some((total_bytes, Instant::now()));
            }
        }
        let now = Instant::now();
        let total_elapsed = now.saturating_duration_since(started);
        let tail = midpoint.map(|(mid_bytes, mid_time)| {
            (
                total_bytes.saturating_sub(mid_bytes),
                now.saturating_duration_since(mid_time),
            )
        });
        let bps = quality::effective_probe_bps(total_bytes, total_elapsed, tail)
            .ok_or(ProbeError::Unknown)?;
        Ok(ThroughputSample {
            bytes: total_bytes,
            duration: total_elapsed,
            bps,
            recorded_at: now,
        })
    }

    pub fn measure_throughput(&self) -> Result<Vec<ThroughputSample>, ProbeError> {
        let first =
            self.probe_bitrate_once(quality::INITIAL_PROBE_BYTES, Duration::from_secs(8))?;
        let mut samples = vec![first];
        if !first.is_sustained() {
            let next_size = quality::sustained_probe_size(first.bps);
            match self.probe_bitrate_once(next_size, Duration::from_secs(8)) {
                Ok(second) => samples.push(second),
                Err(ProbeError::Offline) => return Err(ProbeError::Offline),
                Err(ProbeError::Unknown) => {}
            }
        }
        Ok(samples)
    }

    #[cfg(test)]
    pub fn stream(&self, movie: &Movie, source: &Source) -> Result<Stream, String> {
        match self.negotiate_stream(
            movie,
            source,
            StreamRequest {
                mode: QualityMode::Auto,
                max_bitrate_bps: None,
                allow_conversion: true,
            },
        )? {
            StreamOffer::Ready(stream) | StreamOffer::ConversionRequired { stream, .. } => {
                Ok(stream)
            }
        }
    }

    pub fn negotiate_stream(
        &self,
        movie: &Movie,
        source: &Source,
        request: StreamRequest,
    ) -> Result<StreamOffer, String> {
        self.negotiate_stream_tier(movie, source, request, None, false)
    }

    pub fn negotiate_stream_tier(
        &self,
        movie: &Movie,
        source: &Source,
        request: StreamRequest,
        max_height: Option<u32>,
        force_transcode: bool,
    ) -> Result<StreamOffer, String> {
        if movie.is_series()
            || self.id != movie.account
            || !valid_id(&movie.id)
            || !movie.sources.iter().any(|s| s.id == source.id)
        {
            return Err("Select a copy from the current library.".into());
        }
        let max_bitrate = request.max_streaming_bitrate_i32();
        let local_cap = request.effective_cap_bps();
        let codec_profiles = if let Some(h) = max_height {
            json!([{
                "Type": "Video",
                "Conditions": [{
                    "Condition": "LessThanEqual",
                    "Property": "Height",
                    "Value": h.to_string(),
                    "IsRequired": true
                }]
            }])
        } else {
            json!([])
        };
        let info = data(self.api.request(Method::POST, &format!("Items/{}/PlaybackInfo", movie.id))
            .json(&json!({
                "UserId": self.user,
                "MediaSourceId": source.id,
                "StartTimeTicks": ticks(movie.resume),
                "EnableDirectPlay": !force_transcode,
                "EnableTranscoding": true,
                "EnableDirectStream": !force_transcode,
                "AllowVideoStreamCopy": !force_transcode,
                "AllowAudioStreamCopy": true,
                "MaxStreamingBitrate": max_bitrate,
                "DeviceProfile": {
                    "Name": "FinSeerr",
                    "MaxStreamingBitrate": max_bitrate,
                    "DirectPlayProfiles": if force_transcode {
                        json!([])
                    } else {
                        json!([{"Type":"Video", "Container":"mp4,m4v,mkv,webm,mov,avi,mpegts,ts,m2ts,mpg,mpeg,matroska,flv,asf,wmv,ogv,vob"}])
                    },
                    "CodecProfiles": codec_profiles,
                    "SubtitleProfiles": subtitles::device_profiles(),
                    "TranscodingProfiles": [{"Type":"Video","Context":"Streaming","Protocol":"http","Container":"ts","VideoCodec":"h264,hevc","AudioCodec":"aac,ac3,eac3,flac,opus,mp3","CopyTimestamps":false}]
                }
            })))?;
        let session = field(&info, "PlaySessionId");
        let route = self.playback_route_details(&info, &movie.id, &source.id)?;
        let stream = Stream {
            method: route.method,
            url: route.url.into(),
            authorization: self.api.authorization.clone(),
            transcode_reason: route.transcode_reason,
            bitrate_bps: route.bitrate_bps.or(source.bitrate_bps),
            quality: request.mode,
            capped_bitrate_bps: if route.method == "DirectPlay" {
                None
            } else {
                local_cap
            },
            external_subtitles: route.external_subtitles,
            item: movie.id.clone(),
            source: source.id.clone(),
            session: session.into(),
            api: self.api.clone(),
            subtitle_routes: route.subtitle_routes,
        };
        if stream.method != "DirectPlay" && !request.allow_conversion {
            let explanation = quality::explain_conversion(
                stream.method,
                stream.transcode_reason.as_deref(),
                request.mode,
                local_cap,
            );
            return Ok(StreamOffer::ConversionRequired {
                stream,
                explanation,
            });
        }
        Ok(StreamOffer::Ready(stream))
    }

    #[cfg(test)]
    fn playback_route(
        &self,
        info: &Value,
        item: &str,
        source: &str,
    ) -> Result<(Url, &'static str), String> {
        let route = self.playback_route_details(info, item, source)?;
        Ok((route.url, route.method))
    }

    fn playback_route_details(
        &self,
        info: &Value,
        item: &str,
        source: &str,
    ) -> Result<PlaybackRoute, String> {
        let session = field(info, "PlaySessionId");
        let media = info["MediaSources"]
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|s| field(s, "Id").eq_ignore_ascii_case(source))
            })
            .ok_or(
                "Jellyfin did not return this version. Refresh the library or select another copy.",
            )?;
        if !valid_id(session) {
            return Err(
                "Jellyfin did not return a valid playback session. Reconnect and try again.".into(),
            );
        }
        let bitrate_bps = media["Bitrate"].as_u64().filter(|b| *b > 0);
        let mut url = self.api.url(&format!("Videos/{item}/stream"));
        let mut excluded_subtitle = None;
        let (method, transcode_reason) = if media["SupportsDirectPlay"] == true {
            url.query_pairs_mut().append_pair("Static", "true");
            ("DirectPlay", None)
        } else if media["SupportsTranscoding"] == true || media["SupportsDirectStream"] == true {
            let route = field(media, "TranscodingUrl");
            let mut raw_reasons = Vec::new();
            match &media["TranscodeReasons"] {
                Value::Array(items) => {
                    for entry in items {
                        if let Some(s) = entry.as_str() {
                            raw_reasons.push(s.to_owned());
                        }
                    }
                }
                Value::String(s) => raw_reasons.push(s.clone()),
                _ => {}
            }
            if route.is_empty() && media["SupportsDirectStream"] == true {
                url.query_pairs_mut().append_pair("Static", "false");
                let reason =
                    quality::parse_transcode_reasons(raw_reasons.iter().map(String::as_str));
                ("DirectStream", reason)
            } else {
                let problem =
                    "Jellyfin did not offer a compatible progressive stream for this version.";
                let (path, query) = route.split_once('?').ok_or(problem)?;
                let ext = matched_stream_ext(self.api.base.path(), path, item).ok_or(problem)?;
                // Rebuild the URL against the authenticated server, never forward
                // a returned origin, token, or substituted item/session identifier.
                url = self.api.url(&format!("Videos/{item}/stream.{ext}"));
                let mut offered = url.clone();
                offered.set_query(Some(query));
                let mut video_copy = false;
                let mut sub_index = None;
                let mut sub_embedded_or_burned = false;
                for (key, value) in offered.query_pairs() {
                    if key.eq_ignore_ascii_case("transcodereasons") {
                        raw_reasons.push(value.to_string());
                    }
                    if key.eq_ignore_ascii_case("videocodec") && value.eq_ignore_ascii_case("copy")
                    {
                        video_copy = true;
                    }
                    if key.eq_ignore_ascii_case("subtitlestreamindex") {
                        sub_index = value.parse::<i32>().ok();
                    }
                    if key.eq_ignore_ascii_case("subtitlemethod")
                        && (value.eq_ignore_ascii_case("encode")
                            || value.eq_ignore_ascii_case("embed"))
                    {
                        sub_embedded_or_burned = true;
                    }
                    match key.to_ascii_lowercase().as_str() {
                        "api_key" | "apikey" | "token" | "access_token" | "accesstoken"
                        | "mediasourceid" | "playsessionid" | "static" | "starttimeticks" => {
                            continue;
                        }
                        _ => url.query_pairs_mut().append_pair(&key, &value),
                    };
                }
                if sub_embedded_or_burned {
                    excluded_subtitle = sub_index;
                }
                let method = if media["SupportsDirectStream"] == true
                    && (media["SupportsTranscoding"] != true || video_copy)
                {
                    "DirectStream"
                } else {
                    "Transcode"
                };
                let reason =
                    quality::parse_transcode_reasons(raw_reasons.iter().map(String::as_str));
                (method, reason)
            }
        } else {
            return Err("Jellyfin declined Direct Play and offered no alternative stream. Check playback permissions or try another version.".into());
        };
        let (external_subtitles, subtitle_routes) = subtitles::discover(
            media,
            self.api.base.path(),
            item,
            source,
            method,
            excluded_subtitle,
        );
        url.query_pairs_mut()
            .append_pair("MediaSourceId", source)
            .append_pair("PlaySessionId", session);
        Ok(PlaybackRoute {
            url,
            method,
            transcode_reason,
            bitrate_bps,
            external_subtitles,
            subtitle_routes,
        })
    }

    pub fn logout(&self) {
        let _ = self
            .api
            .request(Method::POST, "Sessions/Logout")
            .timeout(Duration::from_secs(3))
            .send();
    }
}

fn ticks(seconds: f64) -> i64 {
    if seconds.is_finite() && seconds.is_sign_positive() {
        (seconds * TICKS).round() as i64
    } else {
        0
    }
}

impl Stream {
    /// Only use the validated route built above. Converted responses often
    /// cannot seek by byte, so start the server encoder at the requested time.
    pub fn playback_url(&self, position: f64) -> String {
        if self.method == "DirectPlay" || ticks(position) == 0 {
            return self.url.clone();
        }
        let mut url = Url::parse(&self.url).expect("validated Jellyfin route");
        url.query_pairs_mut()
            .append_pair("StartTimeTicks", &ticks(position).to_string());
        url.into()
    }
    pub fn subtitle(&self, index: i32) -> Result<Vec<u8>, String> {
        subtitles::fetch(self, index)
    }

    #[cfg(test)]
    pub fn report(&self, event: &str, position: f64, paused: bool, seekable: bool) {
        let _ = self.send_report(event, position, paused, seekable);
    }

    pub(crate) fn reporter(self, account: Option<String>) -> recovery::Reporter {
        recovery::Reporter::new(self, account)
    }

    fn send_report(
        &self,
        event: &str,
        position: f64,
        paused: bool,
        seekable: bool,
    ) -> Option<recovery::ReportResult> {
        let path = match event {
            "start" => "Sessions/Playing",
            "progress" => "Sessions/Playing/Progress",
            "stop" => "Sessions/Playing/Stopped",
            _ => return None,
        };
        let response = self
            .api
            .request(Method::POST, path)
            .timeout(Duration::from_secs(3))
            .json(&json!({
                "PlayMethod": self.method, "CanSeek": seekable, "IsPaused": paused,
                "PositionTicks": ticks(position), "ItemId": self.item,
                "MediaSourceId": self.source, "PlaySessionId": self.session
            }))
            .send();
        Some(recovery::classify_report(response))
    }
}

fn valid_imdb(id: &str) -> bool {
    id.strip_prefix("tt").is_some_and(|n| {
        (7..=12).contains(&n.len())
            && n.bytes().all(|b| b.is_ascii_digit())
            && n.bytes().any(|b| b != b'0')
    })
}

fn normalize_chapters(mut chapters: Vec<(f64, String)>) -> Vec<(f64, String)> {
    chapters.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.is_empty().cmp(&b.1.is_empty()))
    });
    chapters.dedup_by(|a, b| a.0 == b.0);
    for (index, (_, name)) in chapters.iter_mut().enumerate() {
        if name.is_empty() {
            *name = format!("Chapter {:02}", index + 1);
        }
    }
    chapters
}

fn chapter_marks(value: &Value, duration: f64) -> Vec<(f64, String)> {
    let chapters: Vec<_> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|chapter| {
            let seconds = chapter["StartPositionTicks"].as_u64()? as f64 / TICKS;
            if duration > 0. && seconds >= duration {
                return None;
            }
            Some((seconds, field(chapter, "Name").to_owned()))
        })
        .collect();
    normalize_chapters(chapters)
}

fn parse_tmdb_str(raw: &str) -> Option<u64> {
    raw.trim().parse::<u64>().ok().filter(|n| *n != 0)
}

fn build_item_key(
    series: bool,
    episode: bool,
    tmdb: Option<u64>,
    imdb: &str,
    account: &str,
    id: &str,
) -> String {
    let kind = if series {
        "series"
    } else if episode {
        "episode"
    } else {
        "movie"
    };
    match tmdb {
        Some(n) => format!("{kind}:tmdb:{n}"),
        None if valid_imdb(imdb) => format!("{kind}:imdb:{imdb}"),
        _ => format!("item:{account}:{id}"),
    }
}

fn format_ratings(score: Option<f64>, critic_score: Option<f64>, classification: &str) -> String {
    let mut ratings = Vec::new();
    if let Some(score) = score {
        ratings.push(format!("{score:.1}/10"));
    }
    if let Some(score) = critic_score {
        ratings.push(format!("{score:.0}% critics"));
    }
    if !classification.is_empty() {
        ratings.push(classification.into());
    }
    ratings.join("  ·  ")
}

fn format_runtime(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round() as u64;
    match minutes {
        0 => String::new(),
        1..60 => format!("{minutes} min"),
        _ => format!("{}h {}m", minutes / 60, minutes % 60),
    }
}

fn format_source_quality(name: &str, detail: &[String]) -> String {
    match (name.is_empty(), detail.is_empty()) {
        (true, true) => "Original file".into(),
        (true, false) => detail.join(" · "),
        (false, true) => name.into(),
        (false, false) => format!("{name}  ·  {}", detail.join(" · ")),
    }
}

fn provider_tmdb(v: &Value) -> Option<u64> {
    parse_tmdb_str(field(&v["ProviderIds"], "Tmdb"))
}

impl Movie {
    pub(crate) fn account(&self) -> &str {
        &self.account
    }
    pub fn is_series(&self) -> bool {
        self.series
    }

    pub fn is_episode(&self) -> bool {
        self.episode || (!self.series && self.series_id.is_some())
    }

    pub fn tmdb(&self) -> Option<u64> {
        if self.is_episode() {
            return None;
        }
        self.key
            .strip_prefix(if self.series {
                "series:tmdb:"
            } else {
                "movie:tmdb:"
            })?
            .parse()
            .ok()
            .filter(|n| *n != 0)
    }

    pub fn score(&self) -> Option<f64> {
        self.score
    }

    pub(super) fn parse(v: &Value, account: &str) -> Result<Self, String> {
        Self::parse_item(v, account, false)
    }

    fn parse_episode(
        v: &Value,
        account: &str,
        fallback_series_id: Option<&str>,
    ) -> Result<Self, String> {
        let mut movie = Self::parse_item(v, account, true)?;
        if movie.series_id.is_none()
            && let Some(sid) = fallback_series_id.filter(|sid| valid_id(sid))
        {
            movie.series_id = Some(sid.to_owned());
        }
        Ok(movie)
    }

    fn parse_item(v: &Value, account: &str, force_episode: bool) -> Result<Self, String> {
        let id = field(v, "Id");
        if !valid_id(id) {
            return Err(INVALID.into());
        }
        // An unlabelled item remains distinct, even on cloned servers.
        let tmdb = provider_tmdb(v);
        let imdb = field(&v["ProviderIds"], "Imdb");
        let item_type = field(v, "Type");
        let series = !force_episode && item_type == "Series";
        let episode = force_episode || item_type == "Episode";
        let key = build_item_key(series, episode, tmdb, imdb, account, id);
        let series_id = if episode {
            let sid = field(v, "SeriesId");
            valid_id(sid).then(|| sid.to_owned())
        } else {
            None
        };
        let season_number = if episode {
            v["ParentIndexNumber"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
        } else {
            None
        };
        let episode_number = if episode {
            v["IndexNumber"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
        } else {
            None
        };
        let played = v["UserData"]["Played"].as_bool().unwrap_or(false);
        let score = v["CommunityRating"]
            .as_f64()
            .filter(|s| (0.0..=10.0).contains(s));
        let critic_score = v["CriticRating"]
            .as_f64()
            .filter(|s| (0.0..=100.0).contains(s));
        let rating = format_ratings(score, critic_score, field(v, "OfficialRating"));
        let seconds = v["RunTimeTicks"].as_u64().unwrap_or(0) as f64 / TICKS;
        let resume = v["UserData"]["PlaybackPositionTicks"].as_u64().unwrap_or(0) as f64 / TICKS;
        let sources = v["MediaSources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Source::parse)
            .collect();
        let primary_tag_raw = field(&v["ImageTags"], "Primary");
        let thumb_tag_raw = field(&v["ImageTags"], "Thumb");
        let parent_backdrop_has_tags =
            v["ParentBackdropImageTags"].as_array().is_some_and(|tags| {
                tags.iter()
                    .any(|t| !t.as_str().unwrap_or("").trim().is_empty())
            });
        let parent_backdrop_id = parent_backdrop_has_tags
            .then(|| field(v, "ParentBackdropItemId"))
            .filter(|id| valid_id(id))
            .map(str::to_owned);
        let parent_backdrop_tag = parent_backdrop_id
            .as_ref()
            .and_then(|_| first_valid_tag(&v["ParentBackdropImageTags"]));
        let series_poster_tag = if episode {
            valid_tag(field(v, "SeriesPrimaryImageTag"))
        } else {
            None
        };
        Ok(Self {
            id: id.into(),
            series,
            series_id,
            season_number,
            episode_number,
            played,
            title: v["Name"].as_str().unwrap_or("Untitled").into(),
            premiere: field(v, "PremiereDate")
                .get(..10)
                .unwrap_or_default()
                .into(),
            year: v["ProductionYear"]
                .as_u64()
                .map(|y| y.to_string())
                .unwrap_or_default(),
            overview: field(v, "Overview").into(),
            genres: v["Genres"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            rating,
            critic_score,
            score,
            credit: None,
            runtime: format_runtime(seconds),
            added: field(v, "DateCreated").into(),
            key,
            sources,
            resume: if resume < seconds { resume } else { 0.0 },
            local_playback: None,
            last_played: field(&v["UserData"], "LastPlayedDate").into(),
            duration: seconds,
            chapters: chapter_marks(&v["Chapters"], seconds),
            has_poster: !primary_tag_raw.is_empty(),
            poster_tag: valid_tag(primary_tag_raw),
            has_backdrop: v["BackdropImageTags"].as_array().is_some_and(|tags| {
                tags.iter()
                    .any(|t| !t.as_str().unwrap_or("").trim().is_empty())
            }),
            backdrop_tag: first_valid_tag(&v["BackdropImageTags"]),
            parent_backdrop_id,
            parent_backdrop_tag,
            has_thumb: !thumb_tag_raw.is_empty(),
            thumb_tag: valid_tag(thumb_tag_raw),
            series_poster_tag,
            episode,
            account: account.into(),
            playback_hydrated: true,
        })
    }

    pub fn landscape_art(&self) -> Option<(&str, &'static str)> {
        self.landscape_art_with_tag()
            .map(|(id, kind, _)| (id, kind))
    }

    pub fn landscape_art_with_tag(&self) -> Option<(&str, &'static str, Option<&str>)> {
        if self.has_backdrop {
            Some((&self.id, "Backdrop", self.backdrop_tag.as_deref()))
        } else if let Some(parent) = self.parent_backdrop_id.as_deref() {
            Some((parent, "Backdrop", self.parent_backdrop_tag.as_deref()))
        } else if self.has_thumb {
            Some((&self.id, "Thumb", self.thumb_tag.as_deref()))
        } else {
            None
        }
    }
}

impl Source {
    fn parse(v: &Value) -> Option<Self> {
        let id = field(v, "Id");
        if !valid_id(id) {
            return None;
        }
        let mut detail = Vec::new();
        let tracks = v["MediaStreams"].as_array().map_or(&[][..], Vec::as_slice);
        if let Some(video) = tracks.iter().find(|s| s["Type"] == "Video") {
            if let Some(height) = video["Height"].as_u64().filter(|h| *h > 0) {
                detail.push(format!("{height}p"));
            }
            detail.push(field(video, "VideoRange").to_owned());
            detail.push(field(video, "Codec").to_uppercase());
        }
        if let Some(audio) = tracks
            .iter()
            .filter(|s| s["Type"] == "Audio")
            .max_by_key(|s| s["IsDefault"] == true)
        {
            detail.push(field(audio, "Codec").to_uppercase());
        }
        detail.retain(|s| !s.is_empty());
        let name = field(v, "Name");
        let quality = format_source_quality(name, &detail);
        let bitrate_bps = v["Bitrate"].as_u64().filter(|b| *b > 0);
        let bitrate = bitrate_bps
            .map(format_mbps_from_bps)
            .unwrap_or_else(|| "Unknown".into());
        Some(Self {
            id: id.into(),
            quality,
            bitrate,
            bitrate_bps,
            name: name.into(),
        })
    }
}

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    (text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix))
    .then(|| &text[prefix.len()..])
}

fn matched_stream_ext(base_path: &str, path: &str, item: &str) -> Option<&'static str> {
    let base_path = base_path.trim_end_matches('/');
    let rel = if !base_path.is_empty()
        && path.len() > base_path.len()
        && path.is_char_boundary(base_path.len())
        && path[..base_path.len()].eq_ignore_ascii_case(base_path)
        && path.as_bytes()[base_path.len()] == b'/'
    {
        &path[base_path.len()..]
    } else {
        path
    };
    let suffix = strip_ascii_prefix(rel, &format!("/Videos/{item}/")).or_else(|| {
        let id = Uuid::parse_str(item).ok()?;
        strip_ascii_prefix(rel, &format!("/videos/{id}/"))
    })?;
    match suffix.to_ascii_lowercase().as_str() {
        "stream.ts" => Some("ts"),
        "stream.mkv" => Some("mkv"),
        "stream.mp4" => Some("mp4"),
        "stream.webm" => Some("webm"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn server_validation_preserves_reverse_proxy_prefix() {
        for address in [
            "file:///test",
            "http://jellyfin.example.org",
            "https://user:pass@host",
            "https://host/?api_key=secret",
            "https://host/#/web",
            "localhost:8096",
        ] {
            assert!(server_base(address).is_err());
        }
        for address in [
            "http://192.168.1.8:8096",
            "http://[::1]:8096",
            "http://nas.local:8096",
        ] {
            assert!(server_base(address).is_ok());
        }
        let api = Api::new(" https://host/media/jellyfin/ ").unwrap();
        assert_eq!(
            api.url("Items").as_str(),
            "https://host/media/jellyfin/Items"
        );
    }

    #[test]
    fn grouping_requires_a_real_provider_identifier() {
        let mut item = json!({"Id":"ab", "Name":"A", "RunTimeTicks": 10000000,
            "UserData":{"PlaybackPositionTicks":20000000}, "ProviderIds":{"Tmdb":"0"}});
        let a = Movie::parse(&item, "one").unwrap();
        let b = Movie::parse(&item, "two").unwrap();
        assert_ne!(a.key, b.key);
        assert_eq!(a.resume, 0.0);
        item["ProviderIds"]["Tmdb"] = json!("406956");
        assert_eq!(
            Movie::parse(&item, "one").unwrap().key,
            Movie::parse(&item, "two").unwrap().key
        );
        item["Id"] = json!("../other");
        assert!(Movie::parse(&item, "one").is_err());
    }

    pub(super) fn mock(
        replies: Vec<(u16, Value)>,
    ) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for (code, reply) in replies {
                let (mut connection, _) = listener.accept().unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut connection);
                let mut length = 0;
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                requests.push((head, serde_json::from_slice(&body).unwrap_or_default()));
                let text = reply.to_string();
                write!(
                    connection,
                    "HTTP/1.1 {code} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
            requests
        });
        (address, worker)
    }

    pub(super) fn credentials() -> Value {
        json!({"User":{"Id":"me"}, "ServerId":"main", "AccessToken":"fake-token"})
    }

    #[test]
    fn local_trailers_verify_movie_and_ignore_untrusted_paths() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
            (
                200,
                json!({"Items":[
                    {"Id":"other","Type":"Movie","ProviderIds":{"Tmdb":"7"}},
                    {"Id":"film","Type":"Movie","ProviderIds":{"Tmdb":"42"}}
                ]}),
            ),
            (
                200,
                json!([
                    {"Id":"../bad"}, {"Id":"foreign","LocationType":"Remote"},
                    {"Id":"clip","Type":"Trailer","Path":"https://example.invalid/private"}
                ]),
            ),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let clip = server.local_trailer(42, "Film").unwrap();
        assert_eq!(
            clip.url,
            format!("{address}/Videos/clip/stream?Static=true")
        );
        assert!(clip.authorization.contains("fake-token"));
        let calls = worker.join().unwrap();
        assert!(
            calls[3]
                .0
                .starts_with("GET /base/Users/me/Items/film/LocalTrailers ")
        );
        assert!(calls[3].0.contains("fake-token"));
    }

    #[test]
    fn progressive_fallback_stays_on_the_same_server_and_edition() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        worker.join().unwrap();
        let item = "0123456789abcdef0123456789abcdef";
        let mut info = json!({"PlaySessionId":"play","MediaSources":[{"Id":"edition","SupportsDirectPlay":false,"SupportsTranscoding":true,"TranscodingUrl":"/videos/01234567-89ab-cdef-0123-456789abcdef/stream.ts?VideoCodec=h264&api_key=private&MediaSourceId=wrong&PlaySessionId=other"}]});
        let (url, method) = server.playback_route(&info, item, "edition").unwrap();
        assert_eq!(method, "Transcode");
        assert_eq!(
            url.as_str(),
            format!(
                "{address}/Videos/{item}/stream.ts?VideoCodec=h264&MediaSourceId=edition&PlaySessionId=play"
            )
        );
        for bad in [
            "https://example.org/videos/movie/stream.ts?a=b",
            "/videos/other/stream.ts?a=b",
            "/videos/movie/master.m3u8?a=b",
        ] {
            info["MediaSources"][0]["TranscodingUrl"] = json!(bad);
            assert!(server.playback_route(&info, item, "edition").is_err());
        }
        info["MediaSources"][0]["SupportsDirectPlay"] = json!(true);
        assert_eq!(
            server.playback_route(&info, item, "edition").unwrap().1,
            "DirectPlay"
        );
    }

    #[test]
    fn movie_and_person_detail_requests_keep_the_current_account_and_item_identity() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
            (
                200,
                json!({
                    "Type":"Movie","Id":"film","Name":"Waves","CommunityRating":8.15,
                    "OfficialRating":"G", "Genres":["Drama",null," "], "BackdropImageTags":["wide"],
                    "ProviderIds":{"Tmdb":"42"}, "People":[
                        {"Type":"Actor","Id":"alex","Name":"Alex","Role":"Pilot","PrimaryImageTag":"portrait"},
                        {"Type":"Director","Name":"Robin"},
                        {"Type":"Writer","Name":"Kim"},
                        {"Type":"Actor","Id":"../other","Name":"Invalid"}
                    ]
                }),
            ),
            (
                200,
                json!({"Items":[
                    {"Id":"film","Type":"Movie"},
                    {"Id":"alt","Type":"Movie","ProviderIds":{"Tmdb":"42"}},
                    {"Id":"series","Type":"Series"},
                    {"Id":"related","Type":"Movie"}
                ]}),
            ),
            (
                200,
                json!({
                    "Type":"Person","Id":"alex","Name":"Alex","Overview":"From Sydney",
                    "ProductionLocations":["Sydney"],"PremiereDate":"1950-06-20T00:00:00Z",
                    "EndDate":"2025-12-02","ProviderIds":{"Tmdb":"7"},"ImageTags":{"Primary":"tag"}
                }),
            ),
            (200, json!({"Type":"Person","Id":"different","Name":"Alex"})),
            (200, json!({"Type":"Episode","Id":"film"})),
            (200, json!({"Not":"JPEG"})),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let foreign = Movie::parse(&json!({"Id":"film"}), "another").unwrap();
        assert!(server.movie_details(&foreign).is_err());
        assert!(server.similar_movies(&foreign).is_err());
        assert!(server.person("../bad").is_err());
        assert!(server.person_movies("../bad").is_err());
        assert!(server.art("film", "Logo", 400).is_err());
        assert!(server.art("../bad", "Primary", 400).is_err());
        let local = Movie::parse(&json!({"Id":"film"}), &server.id).unwrap();
        let info = server.movie_details(&local).unwrap();
        assert_eq!(info.movie.tmdb(), Some(42));
        assert_eq!(info.movie.score(), Some(8.15));
        assert_eq!(info.cast.len(), 1);
        assert_eq!(info.cast[0].name, "Alex");
        assert_eq!(info.cast[0].role, "Pilot");
        assert!(info.cast[0].has_image && info.has_backdrop);
        assert_eq!(info.cast[0].image_tag.as_deref(), Some("portrait"));
        assert_eq!(info.landscape_tag.as_deref(), Some("wide"));
        assert_eq!(info.directors, ["Robin"]);
        assert_eq!(info.certification, "G");
        assert_eq!(info.genres, ["Drama"]);
        let related = server.similar_movies(&info.movie).unwrap();
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].id, "related");
        let actor = server.person(&info.cast[0].id).unwrap();
        assert_eq!(actor.id, "alex");
        assert_eq!(actor.tmdb, Some(7));
        assert_eq!(actor.born, "1950-06-20");
        assert_eq!(actor.died, "2025-12-02");
        assert_eq!(actor.birthplace, "Sydney");
        assert_eq!(actor.biography, "From Sydney");
        assert!(actor.has_image);
        assert_eq!(actor.image_tag.as_deref(), Some("tag"));
        assert!(server.person("alex").is_err());
        assert!(server.movie_details(&local).is_err());
        assert!(server.art("film", "Backdrop", 1600).is_err());
        let requests = worker.join().unwrap();
        assert!(requests[2].0.contains("/base/Items/film?UserId=me"));
        assert!(
            requests[3]
                .0
                .contains("/base/Items/film/Similar?UserId=me&Limit=12")
        );
        assert!(requests[4].0.contains("/base/Items/alex?UserId=me"));
        assert!(
            requests[7]
                .0
                .contains("/base/Items/film/Images/Backdrop?MaxWidth=1600")
        );
        assert!(requests[7].0.contains("Format=Jpg&Tag=wide "));
    }

    #[test]
    fn credits_page_with_the_matched_person_id_and_keep_local_roles_separate() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({})),
            (
                200,
                json!({"Items":[
                    {"Id":"wrong","Type":"Person","Name":"Alex","ProviderIds":{"Tmdb":"44"}},
                    {"Id":"verified","Type":"Person","Name":"Alex","ProviderIds":{"Tmdb":"45"}}
                ]}),
            ),
            (
                200,
                json!({"TotalRecordCount":3, "Items":[
                    {"Id":"first","Type":"Movie","People":[
                        {"Id":"wrong","Type":"Actor","Role":"Smith"},
                        {"Id":"verified","Type":"Actor","Role":"Lee"},
                        {"Id":"verified","Type":"Director"}
                    ]}
                ]}),
            ),
            (
                200,
                json!({"TotalRecordCount":3,"Items":[
                    {"Id":"second","Type":"Movie","CommunityRating":11.0},
                    {"Id":"other","Type":"Episode"}
                ]}),
            ),
            (
                200,
                json!({"Items":[{"Id":"wrong","Type":"Person","Name":"Alex"}]}),
            ),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let movies = server.person_titles(45, "Alex").unwrap();
        assert_eq!(movies.len(), 2);
        assert_eq!(movies[0].credit_person_id(), Some("verified"));
        assert_eq!(movies[0].cast_credit("verified"), Some("Lee"));
        assert_eq!(movies[0].crew_credit("verified"), Some("Director"));
        assert_eq!(movies[0].cast_credit("wrong"), None);
        assert_eq!(movies[1].credit_person_id(), None);
        assert_eq!(movies[1].score(), None);
        assert!(server.person_titles(45, "Alex").unwrap().is_empty());
        let requests = worker.join().unwrap();
        assert!(requests[2].0.contains("/base/Persons?SearchTerm=Alex"));
        for request in &requests[3..=4] {
            assert!(request.0.contains("PersonIds=verified"));
            assert!(request.0.contains("IncludeItemTypes=Movie"));
            assert!(request.0.contains("UserId=me"));
            assert!(request.0.contains("People"));
        }
        assert!(requests[4].0.contains("StartIndex=1"));
    }

    #[test]
    fn movie_and_series_matches_require_both_provider_id_and_media_type() {
        let wrong = json!({"Items":[
            {"Id":"movie","Type":"Movie","ProviderIds":{"Tmdb":"42"}},
            {"Id":"series","Type":"Series","ProviderIds":{"Tmdb":"43"}}
        ]});
        let repeated = json!({"TotalRecordCount":5,"Items":[{"Id":"repeat","Type":"Movie"}]});
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({})),
            (200, wrong.clone()),
            (200, wrong.clone()),
            (200, wrong.clone()),
            (200, wrong),
            (200, repeated.clone()),
            (200, repeated),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        assert!(server.by_tmdb(0, "Waves").unwrap().is_empty());
        assert!(server.by_tmdb(43, "Waves").unwrap().is_empty());
        let movies = server.by_tmdb(42, "Waves").unwrap();
        assert_eq!(movies.len(), 1);
        assert_eq!(movies[0].id, "movie");
        assert!(!server.has_series(42, "Waves").unwrap());
        assert!(server.has_series(43, "Waves").unwrap());
        assert!(server.person_movies("alex").is_err());
        let requests = worker.join().unwrap();
        assert!(requests[3].0.contains("SearchTerm=Waves"));
        assert!(requests[4].0.contains("IncludeItemTypes=Series"));
    }

    #[test]
    fn resume_uses_the_signed_in_account_and_normalizes_chapters() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
            (
                200,
                json!({"Items":[
                    {"Id":"abc","Type":"Movie","RunTimeTicks":600000000,
                        "UserData":{"PlaybackPositionTicks":140000000},
                        "Chapters":[
                            {"StartPositionTicks":120000000},
                            {"StartPositionTicks":0},
                            {"StartPositionTicks":120000000,"Name":"Departure"},
                            {"StartPositionTicks":600000000},
                            {"StartPositionTicks":-1},
                            {"Name":"Missing time"}
                        ]},
                    {"Id":"ep","Type":"Episode","Name":"In Perpetuity","SeriesId":"show",
                        "SeriesName":"Severance","ParentIndexNumber":1,"IndexNumber":3,
                        "RunTimeTicks":600000000,
                        "UserData":{"PlaybackPositionTicks":140000000,"Played":false}},
                    {"Id":"show","Type":"Series","RunTimeTicks":600000000,
                        "UserData":{"PlaybackPositionTicks":140000000}},
                    {"Id":"done","Type":"Movie","RunTimeTicks":600000000,
                        "UserData":{"PlaybackPositionTicks":600000000}}
                ]}),
            ),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let movies = server.resume_movies().unwrap();
        assert_eq!(movies.len(), 2);
        assert_eq!(movies[0].id, "abc");
        assert!(!movies[0].is_series());
        assert!(!movies[0].is_episode());
        assert_eq!(movies[0].resume, 14.);
        assert_eq!(
            movies[0].chapters,
            vec![
                (0., "Chapter 01".to_string()),
                (12., "Departure".to_string())
            ]
        );
        assert_eq!(movies[1].id, "ep");
        assert!(!movies[1].is_series());
        assert!(movies[1].is_episode());
        assert_eq!(movies[1].title, "Severance · S01E03 · In Perpetuity");
        assert_eq!(movies[1].series_id.as_deref(), Some("show"));
        assert_eq!(movies[1].season_number, Some(1));
        assert_eq!(movies[1].episode_number, Some(3));
        assert!(!movies[1].played);
        assert_eq!(movies[1].resume, 14.);
        let requests = worker.join().unwrap();
        assert!(requests[2].0.contains("/UserItems/Resume?"));
        assert!(requests[2].0.contains("UserId=me"));
        assert!(requests[2].0.contains("IncludeItemTypes=Movie%2CEpisode"));
        assert!(requests[2].0.contains("Chapters"));
    }

    #[test]
    fn matching_filters_unrelated_results_and_skips_ambiguous_items() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName":"Second"})),
            (
                200,
                json!({"Items":[
                    {"Id":"wrong","Name":"Film","ProviderIds":{"Tmdb":"99"}},
                    {"Id":"right","Name":"Film","ProviderIds":{"Tmdb":"42"}},
                    {"Id":"unknown","Name":"Film"}
                ]}),
            ),
            (
                200,
                json!({"Items":[{"Id":"other","Name":"Film","ProviderIds":{"Imdb":"tt1234567"}}]}),
            ),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let mut film = Movie::parse(&json!({"Id":"local","Name":"Film"}), "first").unwrap();
        assert!(server.matching(&film).unwrap().is_empty());
        film.key = "movie:tmdb:42".into();
        let copies = server.matching(&film).unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].id, "right");
        assert_eq!(copies[0].account, server.id);
        film.key = "movie:imdb:tt1234567".into();
        assert_eq!(server.matching(&film).unwrap()[0].id, "other");
        let requests = worker.join().unwrap();
        assert!(requests[2].0.contains("AnyProviderIdEquals=Tmdb.42"));
        assert!(requests[2].0.contains("SearchTerm=Film"));
        assert!(requests[3].0.contains("AnyProviderIdEquals=Imdb.tt1234567"));
    }

    #[test]
    fn quick_connect_requires_approval_and_handles_expiry() {
        let (address, worker) = mock(vec![
            (200, json!({"Code":"123456", "Secret":"nonce"})),
            (200, json!({"Authenticated":false})),
            (200, json!({"Authenticated":true})),
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
            (404, json!({})),
        ]);
        let pairing = Pairing::begin(&address).unwrap();
        assert_eq!(pairing.code, "123456");
        assert!(pairing.complete().unwrap().is_none());
        assert_eq!(pairing.complete().unwrap().unwrap().name, "Home");
        assert_eq!(pairing.complete().err().as_deref(), Some(EXPIRED));
        let requests = worker.join().unwrap();
        assert!(
            requests[1]
                .0
                .starts_with("GET /base/QuickConnect/Connect?secret=nonce ")
        );
        assert_eq!(requests[3].1["Secret"], "nonce");
    }

    #[test]
    fn password_login_direct_play_and_progress_remain_bound_to_the_account() {
        let (address, worker) = mock(vec![
            (401, json!("private error")),
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
            (
                200,
                json!({"Items":[{"Id":"movie", "Name":"Film", "MediaSources":[
                    {"Id":"edition", "Bitrate":7405457, "MediaStreams":[{"Type":"Video","Height":1080,"Codec":"h264"}]}
                ]}]}),
            ),
            (
                200,
                json!({"PlaySessionId":"play", "MediaSources":[{"Id":"edition","SupportsDirectPlay":false}]}),
            ),
            (
                200,
                json!({"PlaySessionId":"play", "MediaSources":[{"Id":"edition","SupportsDirectPlay":true}]}),
            ),
            (200, json!({})),
            (200, json!({})),
            (200, json!({})),
            (200, json!({})),
        ]);
        let error = Server::login(&address, "me", "secret").err().unwrap();
        assert!(!error.contains("private") && !error.contains("secret"));
        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = server.movies(60, "").unwrap().remove(0);
        let source = &movie.sources[0];
        assert_eq!(source.bitrate, "7.4 Mbps");
        assert!(source.quality.contains("1080p"));
        let mut other = server.clone();
        other.id = "main:other".into();
        assert!(other.stream(&movie, source).is_err());
        assert!(server.stream(&movie, source).is_err());
        let stream = server.stream(&movie, source).unwrap();
        assert!(stream.url.starts_with(&format!(
            "{address}/Videos/movie/stream?Static=true&MediaSourceId=edition"
        )));
        assert!(!stream.url.contains("fake-token"));
        assert!(stream.authorization.contains("fake-token"));
        stream.report("start", 0.0, false, false);
        stream.report("progress", 2.5, true, true);
        stream.report("stop", 3.0, true, true);
        server.logout();
        let requests = worker.join().unwrap();
        assert!(
            requests[1]
                .0
                .starts_with("POST /base/Users/AuthenticateByName ")
        );
        assert_eq!(requests[1].1["Pw"], "secret");
        assert!(requests[3].0.contains("StartIndex=60"));
        assert!(requests[3].0.contains("fake-token"));
        assert_eq!(requests[7].1["PositionTicks"], 25000000);
        assert_eq!(requests[6].1["CanSeek"], false);
        assert_eq!(requests[7].1["CanSeek"], true);
        assert_eq!(requests[7].1["IsPaused"], true);
        assert_eq!(requests[8].1["MediaSourceId"], "edition");
        assert_eq!(requests[8].1["PlaySessionId"], "play");
        assert!(requests[9].0.starts_with("POST /base/Sessions/Logout "));
    }

    #[test]
    fn auto_and_original_negotiation_prevent_silent_transcode_and_sanitize_reasons() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName":"Home"})),
            (
                200,
                json!({"Items":[{"Id":"movie", "Name":"Film", "MediaSources":[
                    {"Id":"uhd", "Name":"Original", "Bitrate":120_000_000,
                     "MediaStreams":[{"Type":"Video","Height":2160,"Codec":"hevc","VideoRange":"HDR"}]}
                ]}]}),
            ),
            // 1. Auto with observed 33.75 Mbps cap: server offers transcode with safe + unsafe reasons.
            (
                200,
                json!({
                    "PlaySessionId":"sess1",
                    "MediaSources":[{
                        "Id":"uhd",
                        "Bitrate":120_000_000,
                        "SupportsDirectPlay":false,
                        "SupportsTranscoding":true,
                        "TranscodingUrl":"/base/videos/movie/stream.ts?VideoCodec=h264&api_key=leak&TranscodeReasons=ContainerBitrateExceedsLimit,https://evil.test/secret"
                    }]
                }),
            ),
            // 2. Auto with explicit conversion approval starts capped transcode with safe reason.
            (
                200,
                json!({
                    "PlaySessionId":"sess2",
                    "MediaSources":[{
                        "Id":"uhd",
                        "Bitrate":120_000_000,
                        "SupportsDirectPlay":false,
                        "SupportsTranscoding":true,
                        "TranscodingUrl":"/videos/movie/stream.ts?VideoCodec=h264&TranscodeReasons=ContainerBitrateExceedsLimit"
                    }]
                }),
            ),
            // 3. Original Quality overrides adaptive cap, receives Direct Play with no transcode_reason.
            (
                200,
                json!({
                    "PlaySessionId":"sess3",
                    "MediaSources":[{
                        "Id":"uhd",
                        "Bitrate":120_000_000,
                        "SupportsDirectPlay":true
                    }]
                }),
            ),
            // 4. Original Quality when server requires DirectStream remux explains limitation first.
            (
                200,
                json!({
                    "PlaySessionId":"sess4",
                    "MediaSources":[{
                        "Id":"uhd",
                        "Bitrate":120_000_000,
                        "SupportsDirectPlay":false,
                        "SupportsDirectStream":true,
                        "SupportsTranscoding":true,
                        "TranscodeReasons":["ContainerNotSupported","SecretTitleLeak"],
                        "TranscodingUrl":"/videos/movie/stream.mkv?VideoCodec=copy&AudioCodec=copy"
                    }]
                }),
            ),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = server.movies(0, "").unwrap().remove(0);
        let source = &movie.sources[0];
        assert_eq!(source.bitrate_bps, Some(120_000_000));
        assert_eq!(source.name, "Original");

        // Auto without allow_conversion refuses silent transcode and surfaces safe reason code.
        let offer = server
            .negotiate_stream(
                &movie,
                source,
                StreamRequest {
                    mode: QualityMode::Auto,
                    max_bitrate_bps: Some(33_750_000),
                    allow_conversion: false,
                },
            )
            .unwrap();
        match offer {
            StreamOffer::ConversionRequired {
                stream,
                explanation,
            } => {
                assert_eq!(stream.method, "Transcode");
                let resume = stream.playback_url(42.25);
                assert_eq!(resume.matches("StartTimeTicks=").count(), 1);
                assert!(resume.contains("StartTimeTicks=422500000"));
                assert_eq!(stream.playback_url(0.), stream.url);
                assert_eq!(
                    stream.transcode_reason.as_deref(),
                    Some("ContainerBitrateExceedsLimit")
                );
                assert_eq!(stream.capped_bitrate_bps, Some(33_750_000));
                assert!(!stream.url.contains("api_key"));
                assert!(
                    stream
                        .url
                        .starts_with(&format!("{address}/Videos/movie/stream.ts?"))
                );
                assert!(explanation.contains("ContainerBitrateExceedsLimit"));
                assert!(!explanation.contains("evil.test"));
            }
            StreamOffer::Ready(_) => panic!("Auto must not silently transcode"),
        }

        // Auto with explicit viewer approval proceeds cleanly.
        let approved = server
            .negotiate_stream(
                &movie,
                source,
                StreamRequest {
                    mode: QualityMode::Auto,
                    max_bitrate_bps: Some(33_750_000),
                    allow_conversion: true,
                },
            )
            .unwrap();
        match approved {
            StreamOffer::Ready(stream) => {
                assert_eq!(stream.method, "Transcode");
                assert_eq!(
                    stream.transcode_reason.as_deref(),
                    Some("ContainerBitrateExceedsLimit")
                );
                assert_eq!(stream.capped_bitrate_bps, Some(33_750_000));
            }
            StreamOffer::ConversionRequired { .. } => panic!("Approved conversion should start"),
        }

        // Original Quality ignores local bitrate cap and Direct Plays when server permits.
        let original_dp = server
            .negotiate_stream(
                &movie,
                source,
                StreamRequest {
                    mode: QualityMode::Original,
                    max_bitrate_bps: Some(1_000_000),
                    allow_conversion: false,
                },
            )
            .unwrap();
        match original_dp {
            StreamOffer::Ready(stream) => {
                assert_eq!(stream.method, "DirectPlay");
                assert_eq!(stream.transcode_reason, None);
                assert_eq!(stream.capped_bitrate_bps, None);
                assert_eq!(stream.quality, QualityMode::Original);
            }
            StreamOffer::ConversionRequired { .. } => panic!("Direct Play should start"),
        }

        // Original Quality when server requires remux returns DirectStream confirmation with safe code.
        let remux = server
            .negotiate_stream(
                &movie,
                source,
                StreamRequest {
                    mode: QualityMode::Original,
                    max_bitrate_bps: None,
                    allow_conversion: false,
                },
            )
            .unwrap();
        match remux {
            StreamOffer::ConversionRequired {
                stream,
                explanation,
            } => {
                assert_eq!(stream.method, "DirectStream");
                assert_eq!(
                    stream.transcode_reason.as_deref(),
                    Some("ContainerNotSupported")
                );
                assert!(
                    stream
                        .url
                        .starts_with(&format!("{address}/Videos/movie/stream.mkv?"))
                );
                assert!(explanation.contains("Original Quality"));
                assert!(explanation.contains("ContainerNotSupported"));
                assert!(!explanation.contains("SecretTitleLeak"));
            }
            StreamOffer::Ready(_) => panic!("Server-required remux must explain before playing"),
        }

        let requests = worker.join().unwrap();
        assert_eq!(requests[3].1["MaxStreamingBitrate"], 33_750_000);
        assert_eq!(
            requests[3].1["DeviceProfile"]["MaxStreamingBitrate"],
            33_750_000
        );
        assert_eq!(requests[5].1["MaxStreamingBitrate"], i32::MAX);
        assert_eq!(
            requests[5].1["DeviceProfile"]["MaxStreamingBitrate"],
            i32::MAX
        );
    }

    #[test]
    fn image_tags_parse_valid_tags_and_ignore_unsafe_ones() {
        let movie = Movie::parse(
            &json!({
                "Id": "m1",
                "Type": "Movie",
                "Name": "Film",
                "ImageTags": { "Primary": "pri-123", "Thumb": "thm-456" },
                "BackdropImageTags": ["bg-789", "bg-second"]
            }),
            "srv:user",
        )
        .unwrap();
        assert!(movie.has_poster && movie.has_backdrop && movie.has_thumb);
        assert_eq!(movie.poster_tag.as_deref(), Some("pri-123"));
        assert_eq!(movie.backdrop_tag.as_deref(), Some("bg-789"));
        assert_eq!(movie.thumb_tag.as_deref(), Some("thm-456"));
        assert_eq!(
            movie.landscape_art_with_tag(),
            Some(("m1", "Backdrop", Some("bg-789")))
        );

        let ep = Movie::parse(
            &json!({
                "Id": "ep1",
                "Type": "Episode",
                "Name": "Pilot",
                "SeriesId": "show1",
                "SeriesPrimaryImageTag": "series-tag-1",
                "ParentBackdropItemId": "show1",
                "ParentBackdropImageTags": ["../evil", "parent-bg-1"],
                "ImageTags": { "Primary": "../bad-tag" }
            }),
            "srv:user",
        )
        .unwrap();
        assert!(ep.has_poster);
        assert_eq!(ep.poster_tag, None);
        assert_eq!(ep.series_poster_tag.as_deref(), Some("series-tag-1"));
        assert_eq!(
            ep.landscape_art_with_tag(),
            Some(("show1", "Backdrop", Some("parent-bg-1")))
        );
    }

    #[test]
    fn art_sends_tag_query_param_and_disk_cache_serves_warm_revisits_without_http() {
        use crate::artwork::cache::{ArtworkDiskCache, CacheConfig};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let sample_v1 = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x11, 0x11];
        let sample_v2 = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x22, 0x22];
        let sample_untagged = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x33, 0x33];

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}/base");
        let stop = Arc::new(AtomicBool::new(false));
        let image_requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let image_hits = Arc::new(AtomicUsize::new(0));

        let stop_bg = Arc::clone(&stop);
        let reqs_bg = Arc::clone(&image_requests);
        let hits_bg = Arc::clone(&image_hits);
        let v1_bg = sample_v1.clone();
        let v2_bg = sample_v2.clone();
        let untagged_bg = sample_untagged.clone();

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
                if req_line.contains("/Images/") {
                    hits_bg.fetch_add(1, Ordering::AcqRel);
                    reqs_bg.lock().unwrap().push(req_line.clone());
                    let body = if req_line.contains("Tag=tag-v2") {
                        &v2_bg
                    } else if req_line.contains("Tag=tag-v1") {
                        &v1_bg
                    } else {
                        &untagged_bg
                    };
                    let _ = write!(
                        conn,
                        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = conn.write_all(body);
                } else {
                    let text = if req_line.contains("AuthenticateByName") {
                        credentials().to_string()
                    } else if req_line.contains("System/Info/Public") {
                        json!({"ServerName": "Home"}).to_string()
                    } else if req_line.contains("/Items?") {
                        json!({
                            "Items": [{
                                "Id": "film1",
                                "Type": "Movie",
                                "Name": "Cached Film",
                                "ImageTags": { "Primary": "tag-v1" },
                                "BackdropImageTags": ["bg-v1"]
                            }]
                        })
                        .to_string()
                    } else {
                        json!({}).to_string()
                    };
                    let _ = write!(
                        conn,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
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

        let server = Server::login(&base_url, "me", "secret")
            .unwrap()
            .with_art_cache(Arc::clone(&cache));

        // Invalid tag rejected before any HTTP request.
        assert!(
            server
                .art_with_tag("film1", "Primary", 420, Some("../evil"))
                .is_err()
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 0);

        // Parsing library items records image tags on both Movie and Server.
        let items = server.library_titles(0, "", "movies").unwrap();
        assert_eq!(items[0].poster_tag.as_deref(), Some("tag-v1"));
        assert_eq!(items[0].backdrop_tag.as_deref(), Some("bg-v1"));

        let episode = json!({
            "Id": "ep1", "Type": "Episode", "Name": "Pilot",
            "ImageTags": { "Primary": "still-v1" },
            "SeriesPrimaryImageTag": "series-v1",
            "ParentBackdropItemId": "show1", "ParentBackdropImageTags": ["wide-v1"]
        });
        server.parse_episode(&episode, Some("show1")).unwrap();
        // TV artwork and sidebar workers use cloned clients and only carry IDs.
        let client = server.clone();
        for (id, kind, tag) in [
            ("film1", "Backdrop", "bg-v1"),
            ("ep1", "Primary", "still-v1"),
            ("show1", "Primary", "series-v1"),
            ("show1", "Backdrop", "wide-v1"),
        ] {
            assert_eq!(client.cached_image_tag(id, kind).as_deref(), Some(tag));
        }

        // First fetch hits server once and appends &Tag=tag-v1 automatically.
        assert_eq!(server.poster("film1").unwrap(), sample_v1);
        assert_eq!(image_hits.load(Ordering::Acquire), 1);

        // Warm revisit on the same Server makes 0 extra HTTP requests.
        assert_eq!(
            server.poster_with_tag("film1", Some("tag-v1")).unwrap(),
            sample_v1
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 1);

        // Simulated restart (fresh Server + fresh ArtworkDiskCache over the same dir):
        // still 0 extra HTTP requests!
        let restarted_cache = Arc::new(ArtworkDiskCache::at(dir.path().to_path_buf()));
        let restarted_server = Server::login(&base_url, "me", "secret")
            .unwrap()
            .with_art_cache(restarted_cache);
        assert_eq!(
            restarted_server
                .poster_with_tag("film1", Some("tag-v1"))
                .unwrap(),
            sample_v1
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 1);

        // Changing tag invalidates the cache and fetches fresh artwork with &Tag=tag-v2.
        assert_eq!(
            restarted_server
                .poster_with_tag("film1", Some("tag-v2"))
                .unwrap(),
            sample_v2
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 2);
        assert_eq!(
            restarted_server
                .poster_with_tag("film1", Some("tag-v2"))
                .unwrap(),
            sample_v2
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 2);

        // Untagged item omits Tag= and caches for the short untagged TTL.
        assert_eq!(
            restarted_server.art("untagged1", "Primary", 420).unwrap(),
            sample_untagged
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 3);
        assert_eq!(
            restarted_server.art("untagged1", "Primary", 420).unwrap(),
            sample_untagged
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 3);

        // Once the untagged entry ages past UNTAGGED_JELLYFIN_TTL, Server::art refetches it.
        let untagged_key = crate::artwork::cache::jellyfin_key(
            &restarted_server.id,
            "untagged1",
            "Primary",
            420,
            None,
        );
        let untagged_path = dir.path().join(untagged_key.file_name());
        let expired = std::time::SystemTime::now()
            - crate::artwork::cache::UNTAGGED_JELLYFIN_TTL
            - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&untagged_path)
            .unwrap()
            .set_modified(expired)
            .unwrap();
        assert_eq!(
            restarted_server.art("untagged1", "Primary", 420).unwrap(),
            sample_untagged
        );
        assert_eq!(image_hits.load(Ordering::Acquire), 4);

        // Verify query strings on the wire.
        let reqs = image_requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 4);
        assert!(reqs[0].starts_with(
            "GET /base/Items/film1/Images/Primary?MaxWidth=420&MaxHeight=3840&Quality=88&Format=Jpg&Tag=tag-v1 "
        ));
        assert!(reqs[1].starts_with(
            "GET /base/Items/film1/Images/Primary?MaxWidth=420&MaxHeight=3840&Quality=88&Format=Jpg&Tag=tag-v2 "
        ));
        assert!(reqs[2].starts_with(
            "GET /base/Items/untagged1/Images/Primary?MaxWidth=420&MaxHeight=3840&Quality=88&Format=Jpg "
        ));
        assert!(reqs[3].starts_with(
            "GET /base/Items/untagged1/Images/Primary?MaxWidth=420&MaxHeight=3840&Quality=88&Format=Jpg "
        ));

        drop(_guard);
        let _ = worker.join();
    }
    #[test]
    fn throughput_probe_counts_actual_bytes_and_distinguishes_unknown_from_offline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut seen_sizes = Vec::new();
            for step in 0..5 {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&mut conn);
                let mut head = String::new();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut req_body = vec![0u8; length];
                reader.read_exact(&mut req_body).unwrap();
                match step {
                    0 => {
                        let text = credentials().to_string();
                        write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
                    }
                    1 => {
                        let text = json!({"ServerName":"Home"}).to_string();
                        write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
                    }
                    2 | 3 => {
                        // Record requested Size and return a different actual byte count (1 MiB)
                        // with a short delay so both probes run and total 2 MiB sustained.
                        seen_sizes.push(head);
                        thread::sleep(Duration::from_millis(40));
                        let payload = vec![0x55u8; 1024 * 1024];
                        write!(
                            conn,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        )
                        .unwrap();
                        conn.write_all(&payload).unwrap();
                    }
                    _ => {
                        write!(
                            conn,
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .unwrap();
                    }
                }
            }
            seen_sizes
        });

        let server = Server::login(&address, "me", "secret").unwrap();
        let samples = server.measure_throughput().unwrap();
        assert_eq!(samples.len(), 2);
        assert!(samples.iter().all(|s| s.bytes == 1024 * 1024));
        // HTTP 404 means endpoint unavailable (Unknown), not Offline.
        assert_eq!(server.measure_throughput().err(), Some(ProbeError::Unknown));

        let seen = worker.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].contains("/base/Playback/BitrateTest?Size=1048576"));
        assert!(seen[1].contains("/base/Playback/BitrateTest?Size="));
        assert!(!seen[1].contains("Size=1048576 "));

        // Listener has now stopped, so a subsequent probe reports Offline.
        assert_eq!(server.measure_throughput().err(), Some(ProbeError::Offline));
    }

    #[test]
    fn library_titles_page_forwards_server_filters_with_slim_fields_and_larger_page_size() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            (
                200,
                json!({
                    "Items": [{
                        "Id": "m-sci",
                        "Type": "Movie",
                        "Name": "Arrival",
                        "ProductionYear": 2016,
                        "CommunityRating": 7.9,
                        "RunTimeTicks": 69_600_000_000_u64,
                        "Genres": ["Science Fiction", "Drama"],
                        "ProviderIds": {"Tmdb": "329865"}
                    }]
                }),
            ),
            (200, json!({"Items": []})),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let filter = LibraryFilter {
            genres: vec!["Science Fiction".into(), "Sci-Fi".into()],
            years: vec![2015, 2016, 2017],
            min_rating_hundredths: Some(750),
        };
        let (items, raw_len) = server
            .library_titles_page(0, "Arr", "movies", &filter)
            .unwrap();
        assert_eq!(raw_len, 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "m-sci");
        assert_eq!(items[0].runtime, "1h 56m");
        assert!(!items[0].playback_hydrated);
        assert!(items[0].sources.is_empty());

        let (empty_items, empty_raw) = server
            .library_titles_page(PAGE_SIZE, "", "all", &LibraryFilter::default())
            .unwrap();
        assert!(empty_items.is_empty());
        assert_eq!(empty_raw, 0);

        let requests = worker.join().unwrap();
        let url_filtered = Url::parse(&format!(
            "http://localhost{}",
            requests[2]
                .0
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
        ))
        .unwrap();
        let params: Vec<(String, String)> = url_filtered.query_pairs().into_owned().collect();
        let get = |k: &str| {
            params
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("SearchTerm"), Some("Arr"));
        assert_eq!(get("Genres"), Some("Science Fiction|Sci-Fi"));
        assert_eq!(get("Years"), Some("2015,2016,2017"));
        assert_eq!(get("MinCommunityRating"), Some("7.5"));
        assert_eq!(get("Fields"), Some(LIST_FIELDS));
        assert_eq!(get("Limit"), Some("120"));
        assert_eq!(PAGE_SIZE, 120);

        let url_plain = Url::parse(&format!(
            "http://localhost{}",
            requests[3]
                .0
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
        ))
        .unwrap();
        let plain_params: Vec<(String, String)> = url_plain.query_pairs().into_owned().collect();
        assert!(!plain_params.iter().any(|(k, _)| k == "Genres"));
        assert!(!plain_params.iter().any(|(k, _)| k == "Years"));
        assert!(!plain_params.iter().any(|(k, _)| k == "MinCommunityRating"));
        assert!(
            plain_params
                .iter()
                .any(|(k, v)| k == "StartIndex" && v == "120")
        );
    }

    #[test]
    fn playback_item_hydrates_single_slim_movie_and_enforces_identity() {
        let (address, worker) = mock(vec![
            (200, credentials()),
            (200, json!({"ServerName": "Home"})),
            (
                200,
                json!({
                    "Id": "m-slim",
                    "Type": "Movie",
                    "Name": "Arrival",
                    "RunTimeTicks": 69_600_000_000_u64,
                    "ProviderIds": {"Tmdb": "329865"},
                    "MediaSources": [{
                        "Id": "src-4k",
                        "Name": "Remux",
                        "Bitrate": 64_000_000,
                        "MediaStreams": [
                            {"Type": "Video", "Height": 2160, "VideoRange": "HDR", "Codec": "hevc"},
                            {"Type": "Audio", "Codec": "truehd", "IsDefault": true}
                        ]
                    }],
                    "Chapters": [
                        {"StartPositionTicks": 0, "Name": "Prologue"},
                        {"StartPositionTicks": 6_000_000_000_u64, "Name": "First Contact"}
                    ]
                }),
            ),
            // Mismatched item ID must be rejected.
            (200, json!({"Id": "wrong-id", "Type": "Movie"})),
            // Mismatched type must be rejected.
            (200, json!({"Id": "m-slim", "Type": "Episode"})),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        let mut slim =
            Movie::parse(&json!({"Id": "m-slim", "Name": "Arrival"}), &server.id).unwrap();
        slim.playback_hydrated = false;
        slim.sources.clear();
        slim.chapters.clear();

        let hydrated = server.playback_item(&slim).unwrap();
        assert!(hydrated.playback_hydrated);
        assert_eq!(hydrated.sources.len(), 1);
        assert_eq!(hydrated.sources[0].id, "src-4k");
        assert!(hydrated.sources[0].quality.contains("2160p"));
        assert_eq!(
            hydrated.chapters,
            vec![(0.0, "Prologue".into()), (600.0, "First Contact".into())]
        );

        // Wrong ID and wrong Type fail safely.
        assert_eq!(server.playback_item(&slim).err().as_deref(), Some(INVALID));
        assert_eq!(server.playback_item(&slim).err().as_deref(), Some(INVALID));

        // Foreign account and Series are rejected without making HTTP requests.
        let foreign = Movie::parse(&json!({"Id": "m-slim"}), "other:user").unwrap();
        assert!(server.playback_item(&foreign).is_err());
        let series = Movie::parse(&json!({"Id": "s-1", "Type": "Series"}), &server.id).unwrap();
        assert!(server.playback_item(&series).is_err());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[2].0.contains("/base/Items/m-slim?"));
        assert!(requests[2].0.contains("UserId=me"));
        assert!(requests[2].0.contains("MediaSources"));
        assert!(requests[2].0.contains("Chapters"));
        assert!(requests[2].0.contains("EnableUserData=true"));
    }
}
