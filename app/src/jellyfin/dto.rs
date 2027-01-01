//! Typed, zero-DOM `serde::Deserialize` structs for hot Jellyfin `Items` list responses.
//! Serde skips unrequested or unused fields directly in the streaming JSON parser
//! without allocating intermediate `serde_json::Value` trees, while matching
//! `Movie::parse` semantics on nulls, negative ticks, and malformed entries.
use super::{
    INVALID, Movie, Source, TICKS, build_item_key, format_mbps_from_bps, format_ratings,
    format_runtime, format_source_quality, normalize_chapters, parse_tmdb_str, valid_id,
};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use std::{fmt, marker::PhantomData};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ItemsPageDto<T> {
    pub(super) items: Vec<T>,
    #[serde(default, deserialize_with = "lossy_u64")]
    pub(super) total_record_count: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ProviderIdsDto {
    #[serde(default, deserialize_with = "lossy_string")]
    tmdb: String,
    #[serde(default, deserialize_with = "lossy_string")]
    imdb: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UserDataDto {
    #[serde(default, deserialize_with = "lossy_bool")]
    played: bool,
    #[serde(default, deserialize_with = "lossy_u64")]
    playback_position_ticks: Option<u64>,
    #[serde(default, deserialize_with = "lossy_string")]
    last_played_date: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ImageTagsDto {
    #[serde(default, deserialize_with = "nonempty_str")]
    primary: bool,
    #[serde(default, deserialize_with = "nonempty_str")]
    thumb: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MediaStreamDto {
    #[serde(default, rename = "Type", deserialize_with = "lossy_string")]
    stream_type: String,
    #[serde(default, deserialize_with = "lossy_u64")]
    height: Option<u64>,
    #[serde(default, deserialize_with = "lossy_string")]
    video_range: String,
    #[serde(default, deserialize_with = "lossy_string")]
    codec: String,
    #[serde(default, deserialize_with = "lossy_bool")]
    is_default: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MediaSourceDto {
    #[serde(default, deserialize_with = "lossy_string")]
    id: String,
    #[serde(default, deserialize_with = "lossy_string")]
    name: String,
    #[serde(default, deserialize_with = "lossy_u64")]
    bitrate: Option<u64>,
    #[serde(default, deserialize_with = "lossy_vec")]
    media_streams: Vec<MediaStreamDto>,
}

impl MediaSourceDto {
    fn into_source(self) -> Option<Source> {
        let id = self.id.trim();
        if !valid_id(id) {
            return None;
        }
        let mut detail = Vec::new();
        if let Some(video) = self.media_streams.iter().find(|s| s.stream_type == "Video") {
            if let Some(height) = video.height.filter(|&h| h > 0) {
                detail.push(format!("{height}p"));
            }
            detail.push(video.video_range.trim().to_owned());
            detail.push(video.codec.trim().to_uppercase());
        }
        if let Some(audio) = self
            .media_streams
            .iter()
            .filter(|s| s.stream_type == "Audio")
            .max_by_key(|s| s.is_default)
        {
            detail.push(audio.codec.trim().to_uppercase());
        }
        detail.retain(|s| !s.is_empty());
        let name = self.name.trim();
        let quality = format_source_quality(name, &detail);
        let bitrate_bps = self.bitrate.filter(|&b| b > 0);
        let bitrate = bitrate_bps
            .map(format_mbps_from_bps)
            .unwrap_or_else(|| "Unknown".into());
        Some(Source {
            id: id.into(),
            quality,
            bitrate,
            bitrate_bps,
            name: name.into(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChapterDto {
    #[serde(default, deserialize_with = "lossy_u64")]
    start_position_ticks: Option<u64>,
    #[serde(default, deserialize_with = "lossy_string")]
    name: String,
}

/// Typed `BaseItemDto` subset for `Items` list pages (`library_titles_page`,
/// `matching`, `favorite_items`). On slim list queries (`LIST_FIELDS`),
/// `media_sources` and `chapters` are absent and stay zero-allocation empty `Vec`s.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ItemDto {
    #[serde(default, deserialize_with = "lossy_string")]
    id: String,
    #[serde(default, rename = "Type", deserialize_with = "lossy_string")]
    item_type: String,
    #[serde(default, deserialize_with = "lossy_opt_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lossy_string")]
    series_id: String,
    #[serde(default, deserialize_with = "lossy_u64")]
    parent_index_number: Option<u64>,
    #[serde(default, deserialize_with = "lossy_u64")]
    index_number: Option<u64>,
    #[serde(default, deserialize_with = "lossy_string")]
    premiere_date: String,
    #[serde(default, deserialize_with = "lossy_u64")]
    production_year: Option<u64>,
    #[serde(default, deserialize_with = "lossy_string")]
    overview: String,
    #[serde(default, deserialize_with = "lossy_string_vec")]
    genres: Vec<String>,
    #[serde(default, deserialize_with = "lossy_f64")]
    community_rating: Option<f64>,
    #[serde(default, deserialize_with = "lossy_f64")]
    critic_rating: Option<f64>,
    #[serde(default, deserialize_with = "lossy_string")]
    official_rating: String,
    #[serde(default, deserialize_with = "lossy_u64")]
    run_time_ticks: Option<u64>,
    #[serde(default, deserialize_with = "lossy_string")]
    date_created: String,
    #[serde(default, deserialize_with = "null_as_default")]
    provider_ids: ProviderIdsDto,
    #[serde(default, deserialize_with = "null_as_default")]
    user_data: UserDataDto,
    #[serde(default, deserialize_with = "null_as_default")]
    image_tags: ImageTagsDto,
    #[serde(default, deserialize_with = "has_nonempty_str_in_seq")]
    backdrop_image_tags: bool,
    #[serde(default, deserialize_with = "has_nonempty_str_in_seq")]
    parent_backdrop_image_tags: bool,
    #[serde(default, deserialize_with = "lossy_string")]
    parent_backdrop_item_id: String,
    #[serde(default, deserialize_with = "lossy_vec")]
    media_sources: Vec<MediaSourceDto>,
    #[serde(default, deserialize_with = "lossy_vec")]
    chapters: Vec<ChapterDto>,
}

impl ItemDto {
    pub(super) fn id(&self) -> &str {
        self.id.trim()
    }

    pub(super) fn item_type(&self) -> &str {
        self.item_type.trim()
    }

    pub(super) fn into_movie(self, account: &str, full_fields: bool) -> Result<Movie, String> {
        let id = self.id.trim();
        if !valid_id(id) {
            return Err(INVALID.into());
        }
        let item_type = self.item_type.trim();
        let series = item_type == "Series";
        let episode = item_type == "Episode";
        let tmdb = parse_tmdb_str(&self.provider_ids.tmdb);
        let imdb = self.provider_ids.imdb.trim();
        let key = build_item_key(series, episode, tmdb, imdb, account, id);
        let series_id = if episode {
            let sid = self.series_id.trim();
            valid_id(sid).then(|| sid.to_owned())
        } else {
            None
        };
        let season_number = if episode {
            self.parent_index_number.and_then(|n| u32::try_from(n).ok())
        } else {
            None
        };
        let episode_number = if episode {
            self.index_number.and_then(|n| u32::try_from(n).ok())
        } else {
            None
        };
        let score = self.community_rating.filter(|s| (0.0..=10.0).contains(s));
        let critic_score = self.critic_rating.filter(|s| (0.0..=100.0).contains(s));
        let rating = format_ratings(score, critic_score, self.official_rating.trim());
        let seconds = self.run_time_ticks.unwrap_or(0) as f64 / TICKS;
        let resume = self.user_data.playback_position_ticks.unwrap_or(0) as f64 / TICKS;
        // A slim response can still contain source IDs, without the streams or
        // chapters needed for quality selection and Cinema Mode. Only expose
        // playable versions after a full request.
        let sources = if full_fields {
            self.media_sources
                .into_iter()
                .filter_map(MediaSourceDto::into_source)
                .collect()
        } else {
            Vec::new()
        };
        let raw_chapters: Vec<(f64, String)> = self
            .chapters
            .into_iter()
            .filter_map(|chapter| {
                let start = chapter.start_position_ticks? as f64 / TICKS;
                if seconds > 0. && start >= seconds {
                    return None;
                }
                Some((start, chapter.name.trim().to_owned()))
            })
            .collect();
        let chapters = normalize_chapters(raw_chapters);
        let parent_backdrop_id = self
            .parent_backdrop_image_tags
            .then(|| self.parent_backdrop_item_id.trim())
            .filter(|pid| valid_id(pid))
            .map(str::to_owned);

        Ok(Movie {
            id: id.into(),
            series,
            series_id,
            season_number,
            episode_number,
            played: self.user_data.played,
            title: self.name.unwrap_or_else(|| "Untitled".into()),
            premiere: self
                .premiere_date
                .trim()
                .get(..10)
                .unwrap_or_default()
                .into(),
            year: self
                .production_year
                .map(|y| y.to_string())
                .unwrap_or_default(),
            overview: self.overview.trim().into(),
            genres: self.genres,
            rating,
            critic_score,
            runtime: format_runtime(seconds),
            added: self.date_created.trim().into(),
            key,
            sources,
            resume: if resume < seconds { resume } else { 0.0 },
            last_played: self.user_data.last_played_date.trim().into(),
            local_playback: None,
            duration: seconds,
            chapters,
            has_poster: self.image_tags.primary,
            has_backdrop: self.backdrop_image_tags,
            parent_backdrop_id,
            has_thumb: self.image_tags.thumb,
            episode,
            score,
            credit: None,
            account: account.into(),
            playback_hydrated: full_fields,
        })
    }
}

/// Ultra-minimal DTO for background Jellyfin Favorites -> Watchlist sync,
/// which only needs `(id, title, tmdb, tv, key, year)` and skips every other field.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct FavoriteSyncItemDto {
    #[serde(default, deserialize_with = "lossy_string")]
    id: String,
    #[serde(default, rename = "Type", deserialize_with = "lossy_string")]
    item_type: String,
    #[serde(default, deserialize_with = "lossy_opt_string")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lossy_u64")]
    production_year: Option<u64>,
    #[serde(default, deserialize_with = "null_as_default")]
    provider_ids: ProviderIdsDto,
}

impl FavoriteSyncItemDto {
    pub(super) fn id(&self) -> &str {
        self.id.trim()
    }

    pub(super) fn item_type(&self) -> &str {
        self.item_type.trim()
    }

    pub(super) fn into_movie(self, account: &str) -> Result<Movie, String> {
        let id = self.id.trim();
        if !valid_id(id) {
            return Err(INVALID.into());
        }
        let item_type = self.item_type.trim();
        let series = item_type == "Series";
        let episode = item_type == "Episode";
        let tmdb = parse_tmdb_str(&self.provider_ids.tmdb);
        let imdb = self.provider_ids.imdb.trim();
        let key = build_item_key(series, episode, tmdb, imdb, account, id);
        Ok(Movie {
            id: id.into(),
            series,
            series_id: None,
            season_number: None,
            episode_number: None,
            played: false,
            title: self.name.unwrap_or_else(|| "Untitled".into()),
            year: self
                .production_year
                .map(|y| y.to_string())
                .unwrap_or_default(),
            premiere: String::new(),
            overview: String::new(),
            genres: Vec::new(),
            rating: String::new(),
            critic_score: None,
            runtime: String::new(),
            added: String::new(),
            key,
            sources: Vec::new(),
            resume: 0.0,
            last_played: String::new(),
            local_playback: None,
            duration: 0.0,
            chapters: Vec::new(),
            has_poster: false,
            has_backdrop: false,
            parent_backdrop_id: None,
            has_thumb: false,
            episode,
            score: None,
            credit: None,
            account: account.into(),
            playback_hydrated: false,
        })
    }
}

fn drain_seq<'de, A: SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
    while seq.next_element::<IgnoredAny>()?.is_some() {}
    Ok(())
}

fn drain_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
    Ok(())
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn lossy_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    struct LossyU64;
    impl<'de> Visitor<'de> for LossyU64 {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional u64")
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(u64::try_from(v).ok())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq)?;
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(None)
        }
    }
    deserializer.deserialize_any(LossyU64)
}

fn lossy_f64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    struct LossyF64;
    impl<'de> Visitor<'de> for LossyF64 {
        type Value = Option<f64>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional f64")
        }
        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
            Ok(v.is_finite().then_some(v))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq)?;
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(None)
        }
    }
    deserializer.deserialize_any(LossyF64)
}

fn lossy_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    struct LossyBool;
    impl<'de> Visitor<'de> for LossyBool {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional bool")
        }
        fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq)?;
            Ok(false)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(false)
        }
    }
    deserializer.deserialize_any(LossyBool)
}

fn lossy_opt_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    struct LossyOptStr;
    impl<'de> Visitor<'de> for LossyOptStr {
        type Value = Option<String>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional string")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_owned()))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq)?;
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(None)
        }
    }
    deserializer.deserialize_any(LossyOptStr)
}

fn lossy_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(lossy_opt_string(deserializer)?.unwrap_or_default())
}

struct LossyOptStringElem(Option<String>);
impl<'de> Deserialize<'de> for LossyOptStringElem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        lossy_opt_string(deserializer).map(Self)
    }
}

fn lossy_string_vec<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    struct LossyStrVec;
    impl<'de> Visitor<'de> for LossyStrVec {
        type Value = Vec<String>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional string sequence")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(LossyOptStringElem(item)) = seq.next_element()? {
                if let Some(s) = item {
                    out.push(s);
                }
            }
            Ok(out)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(Vec::new())
        }
    }
    deserializer.deserialize_any(LossyStrVec)
}

fn nonempty_str<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    struct NonEmptyStr;
    impl<'de> Visitor<'de> for NonEmptyStr {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional non-empty string")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(!v.trim().is_empty())
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(seq)?;
            Ok(false)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(false)
        }
    }
    deserializer.deserialize_any(NonEmptyStr)
}

struct NonEmptyStrElem(bool);
impl<'de> Deserialize<'de> for NonEmptyStrElem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        nonempty_str(deserializer).map(Self)
    }
}

fn has_nonempty_str_in_seq<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    struct HasNonEmptyStr;
    impl<'de> Visitor<'de> for HasNonEmptyStr {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional sequence of tag strings")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut found = false;
            while let Some(NonEmptyStrElem(nonempty)) = seq.next_element()? {
                found |= nonempty;
            }
            Ok(found)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(false)
        }
    }
    deserializer.deserialize_any(HasNonEmptyStr)
}

fn lossy_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct LossyVec<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for LossyVec<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("optional sequence")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element::<Option<T>>()? {
                if let Some(item) = item {
                    out.push(item);
                }
            }
            Ok(out)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            drain_map(map)?;
            Ok(Vec::new())
        }
    }
    deserializer.deserialize_any(LossyVec(PhantomData))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn assert_movie_parity(item: &Value, account: &str) {
        let from_value = Movie::parse(item, account).unwrap();
        let bytes = serde_json::to_vec(&json!({"Items": [item]})).unwrap();
        let page: ItemsPageDto<ItemDto> = serde_json::from_slice(&bytes).unwrap();
        let from_dto = page
            .items
            .into_iter()
            .next()
            .unwrap()
            .into_movie(account, true)
            .unwrap();

        assert_eq!(from_dto.id, from_value.id);
        assert_eq!(from_dto.series, from_value.series);
        assert_eq!(from_dto.series_id, from_value.series_id);
        assert_eq!(from_dto.season_number, from_value.season_number);
        assert_eq!(from_dto.episode_number, from_value.episode_number);
        assert_eq!(from_dto.played, from_value.played);
        assert_eq!(from_dto.title, from_value.title);
        assert_eq!(from_dto.year, from_value.year);
        assert_eq!(from_dto.premiere, from_value.premiere);
        assert_eq!(from_dto.overview, from_value.overview);
        assert_eq!(from_dto.genres, from_value.genres);
        assert_eq!(from_dto.rating, from_value.rating);
        assert_eq!(from_dto.critic_score, from_value.critic_score);
        assert_eq!(from_dto.score(), from_value.score());
        assert_eq!(from_dto.runtime, from_value.runtime);
        assert_eq!(from_dto.added, from_value.added);
        assert_eq!(from_dto.key, from_value.key);
        assert_eq!(from_dto.resume, from_value.resume);
        assert_eq!(from_dto.last_played, from_value.last_played);
        assert_eq!(from_dto.duration, from_value.duration);
        assert_eq!(from_dto.chapters, from_value.chapters);
        assert_eq!(from_dto.has_poster, from_value.has_poster);
        assert_eq!(from_dto.has_backdrop, from_value.has_backdrop);
        assert_eq!(from_dto.parent_backdrop_id, from_value.parent_backdrop_id);
        assert_eq!(from_dto.has_thumb, from_value.has_thumb);
        assert_eq!(from_dto.is_episode(), from_value.is_episode());
        assert_eq!(from_dto.account(), from_value.account());
        assert_eq!(from_dto.sources.len(), from_value.sources.len());
        for (a, b) in from_dto.sources.iter().zip(&from_value.sources) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.quality, b.quality);
            assert_eq!(a.bitrate, b.bitrate);
            assert_eq!(a.bitrate_bps, b.bitrate_bps);
            assert_eq!(a.name, b.name);
        }
    }

    #[test]
    fn typed_item_dto_matches_movie_parse_across_full_slim_and_malformed_payloads() {
        let cases = [
            // Rich movie with MediaSources, HDR video, multiple audio tracks, chapters, and unused noise.
            json!({
                "Id": "mov-42",
                "Type": "Movie",
                "Name": "  Dune: Part Two  ",
                "PremiereDate": "2024-03-01T00:00:00.0000000Z",
                "ProductionYear": 2024,
                "Overview": "  Arrakis awaits.  ",
                "Genres": ["Science Fiction", null, 123, "Adventure"],
                "CommunityRating": 8.45,
                "CriticRating": 92,
                "OfficialRating": "PG-13",
                "RunTimeTicks": 99_600_000_000_u64,
                "DateCreated": "2026-12-20T04:00:00Z",
                "ProviderIds": {"Tmdb": "693134", "Imdb": "tt15239678", "Extra": 999},
                "UserData": {"Played": true, "PlaybackPositionTicks": 12_000_000_000_u64, "LastPlayedDate": "2026-12-25T10:00:00Z"},
                "ImageTags": {"Primary": "p1", "Thumb": "t1", "Logo": "ignored"},
                "BackdropImageTags": [" ", "bg1"],
                "ParentBackdropImageTags": ["pbg1"],
                "ParentBackdropItemId": "parent-1",
                "MediaSources": [
                    null,
                    {"Id": "../bad"},
                    {
                        "Id": "uhd-1",
                        "Name": "Remux",
                        "Bitrate": 85_000_000,
                        "MediaStreams": [
                            {"Type": "Video", "Height": 2160, "VideoRange": "HDR", "Codec": "hevc"},
                            {"Type": "Audio", "Codec": "aac", "IsDefault": false},
                            {"Type": "Audio", "Codec": "truehd", "IsDefault": true},
                            {"Type": "Subtitle", "Codec": "pgssub"}
                        ]
                    },
                    {"Id": "fallback", "Name": "", "Bitrate": 0, "MediaStreams": []}
                ],
                "Chapters": [
                    {"StartPositionTicks": 600_000_000_u64},
                    {"StartPositionTicks": 0},
                    {"StartPositionTicks": 600_000_000_u64, "Name": "Opening"},
                    {"StartPositionTicks": 99_600_000_000_u64, "Name": "AtEnd"},
                    {"StartPositionTicks": -5, "Name": "Negative"},
                    {"Name": "NoTicks"}
                ],
                "People": [{"Id": "p1", "Name": "Ignored Nested Tree", "Deep": [1, 2, {"a": true}]}],
                "ExternalUrls": [{"Name": "IMDb", "Url": "https://example.invalid"}]
            }),
            // Series with IMDB fallback and null optional fields.
            json!({
                "Id": "show-9",
                "Type": "Series",
                "Name": null,
                "PremiereDate": "2022",
                "ProductionYear": null,
                "Overview": null,
                "Genres": null,
                "CommunityRating": 11.0,
                "CriticRating": -1,
                "RunTimeTicks": -10,
                "ProviderIds": {"Tmdb": "0", "Imdb": "tt11280740"},
                "UserData": null,
                "ImageTags": null,
                "BackdropImageTags": [null, "  "],
                "ParentBackdropImageTags": null,
                "MediaSources": null,
                "Chapters": null
            }),
            // Episode with season/episode numbers and resume >= duration clamped to 0.
            json!({
                "Id": "ep-3",
                "Type": "Episode",
                "Name": "In Perpetuity",
                "SeriesId": "show-9",
                "ParentIndexNumber": 1,
                "IndexNumber": 3,
                "RunTimeTicks": 3_000_000_000_u64,
                "UserData": {"PlaybackPositionTicks": 4_000_000_000_u64, "Played": false}
            }),
        ];

        for item in &cases {
            assert_movie_parity(item, "srv:me");
        }

        // Slim list items without MediaSources mark playback_hydrated = false.
        let slim_bytes = serde_json::to_vec(&json!({
            "Items": [{
                "Id": "slim-1",
                "Type": "Movie",
                "Name": "Arrival",
                "ProductionYear": 2016,
                "RunTimeTicks": 69_600_000_000_u64,
                "Genres": ["Science Fiction", "Drama"],
                "ProviderIds": {"Tmdb": "329865"}
            }]
        }))
        .unwrap();
        let slim_page: ItemsPageDto<ItemDto> = serde_json::from_slice(&slim_bytes).unwrap();
        let slim_movie = slim_page
            .items
            .into_iter()
            .next()
            .unwrap()
            .into_movie("srv:me", false)
            .unwrap();
        assert!(!slim_movie.playback_hydrated);
        assert!(slim_movie.sources.is_empty());
        assert!(slim_movie.chapters.is_empty());
        assert_eq!(slim_movie.runtime, "1h 56m");
        assert_eq!(slim_movie.duration, 6960.0);

        // Missing or null Items must fail deserialization cleanly.
        assert!(
            serde_json::from_slice::<ItemsPageDto<ItemDto>>(br#"{"Unexpected":true}"#).is_err()
        );
        assert!(serde_json::from_slice::<ItemsPageDto<ItemDto>>(br#"{"Items":null}"#).is_err());
    }

    #[test]
    fn favorite_sync_dto_extracts_watchlist_fields_and_skips_heavy_blobs() {
        let raw = json!({
            "TotalRecordCount": 2,
            "Items": [
                {
                    "Id": "fav-m",
                    "Type": "Movie",
                    "Name": "Arrival",
                    "ProductionYear": 2016,
                    "ProviderIds": {"Tmdb": "329865"},
                    "Overview": "Huge overview ignored",
                    "MediaSources": [{"Id": "src", "MediaStreams": [{"Type": "Video"}]}],
                    "Chapters": [{"StartPositionTicks": 0, "Name": "Intro"}]
                },
                {
                    "Id": "fav-s",
                    "Type": "Series",
                    "Name": "Severance",
                    "ProductionYear": 2022,
                    "ProviderIds": {"Imdb": "tt11280740"}
                }
            ]
        });
        let page: ItemsPageDto<FavoriteSyncItemDto> =
            serde_json::from_slice(&serde_json::to_vec(&raw).unwrap()).unwrap();
        assert_eq!(page.total_record_count, Some(2));
        let movies: Vec<Movie> = page
            .items
            .into_iter()
            .map(|dto| dto.into_movie("srv:me").unwrap())
            .collect();
        assert_eq!(movies[0].id, "fav-m");
        assert!(!movies[0].is_series());
        assert_eq!(movies[0].title, "Arrival");
        assert_eq!(movies[0].year, "2016");
        assert_eq!(movies[0].tmdb(), Some(329865));
        assert_eq!(movies[0].key, "movie:tmdb:329865");
        assert!(movies[0].sources.is_empty());
        assert!(movies[0].overview.is_empty());
        assert!(!movies[0].playback_hydrated);

        assert_eq!(movies[1].id, "fav-s");
        assert!(movies[1].is_series());
        assert_eq!(movies[1].year, "2022");
        assert_eq!(movies[1].key, "series:imdb:tt11280740");
    }
}
