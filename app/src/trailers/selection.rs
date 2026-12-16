//! Rank only after checking the actual YouTube upload, since a clean Seerr
//! label can point at a signed or promotional variant.
use super::{Cut, Day, Film, Trailer};
use reqwest::Url;
use serde_json::Value;

pub(super) fn valid_key(key: &str) -> bool {
    key.len() == 11
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn words(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn unwanted(title: &str, desc: &str) -> bool {
    let raw = title.to_ascii_lowercase();
    let title = words(title);
    let description = words(&desc.chars().take(320).collect::<String>());
    let variant = |v: &str| {
        v.split_whitespace()
            .any(|s| matches!(s, "asl" | "bsl" | "auslan" | "nzsl" | "dvs"))
            || [
                "sign language",
                "signed trailer",
                "signed version",
                "audio description",
                "audio described",
                "descriptive audio",
                "described video",
                "dubbed trailer",
                "fan made",
                "fanmade",
                "concept trailer",
                "ai trailer",
                "anniversary trailer",
                "re release trailer",
            ]
            .iter()
            .any(|s| v.contains(s))
    };
    raw.contains("(ad)")
        || raw.contains("[ad]")
        || raw.contains("#shorts")
        || variant(&title)
        || variant(&description)
        || title.split_whitespace().any(|s| {
            matches!(
                s,
                "vertical"
                    | "recap"
                    | "reaction"
                    | "breakdown"
                    | "explained"
                    | "parody"
                    | "anniversary"
                    | "reissue"
                    | "rerelease"
                    | "recut"
                    | "teaser"
                    | "dubbed"
                    | "dublado"
                    | "legendado"
                    | "hindi"
                    | "tamil"
                    | "telugu"
                    | "shorts"
            )
        })
        || [
            "fan trailer",
            "honest trailer",
            "pitch meeting",
            "trailer mashup",
            "tv spot",
            "re release",
            "with ad ",
            "bande annonce",
        ]
        .iter()
        .any(|s| title.contains(s))
}

fn has_word_token(low: &str, token: &str) -> bool {
    low.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w == token)
}
pub fn classify_youtube_channel_tier(channel: &str, uploader_id: &str, is_verified: bool) -> u8 {
    let ch = channel.trim().to_ascii_lowercase();
    let up = uploader_id
        .trim()
        .trim_start_matches('@')
        .to_ascii_lowercase();

    const OFFICIAL_STUDIOS: &[&str] = &[
        "warner bros",
        "warnerbros",
        "universal pictures",
        "universalpictures",
        "sony pictures",
        "sonypictures",
        "walt disney",
        "disney",
        "pixar",
        "marvel entertainment",
        "marvel",
        "20th century studios",
        "20thcenturystudios",
        "foxsearchlight",
        "searchlight pictures",
        "searchlightpictures",
        "paramount pictures",
        "paramountmovies",
        "paramount plus",
        "a24",
        "lionsgate",
        "neon",
        "focus features",
        "focusfeatures",
        "amazon mgm",
        "metro-goldwyn-mayer",
        "mgm",
        "netflix",
        "apple tv",
        "appletv",
        "prime video",
        "primevideo",
        "peacock",
        "hulu",
        "max",
        "hbo",
        "dreamworks",
        "illumination",
        "blumhouse",
        "lucasfilm",
        "star wars",
        "dc",
        "dcofficial",
        "studiocanal",
        "ifc films",
        "bleecker street",
        "mubi",
        "gkids",
        "toho",
        "crunchyroll",
        "miramax",
        "annapurna",
        "stxfilms",
        "legendary",
        "angel studios",
        "britannia",
        "pathé",
        "pathe",
        "eone",
        "elevation pictures",
        "madman",
        "roadshow",
        "transmission films",
    ];

    // Check Trusted Aggregators BEFORE Official Studios if channel name mixes words (e.g. "Rotten Tomatoes")
    const TRUSTED_AGGREGATORS: &[&str] = &[
        "rotten tomatoes",
        "rottentomatoes",
        "movieclips",
        "fandango",
        "kinocheck",
        "ign",
        "joblo",
        "filmselect",
        "one media",
        "onemedia",
        "imdb",
        "amc theatres",
        "regal",
        "odeon",
        "flicks and the city",
        "hdcliptrailers",
        "fresh movie trailers",
    ];

    for agg in TRUSTED_AGGREGATORS {
        if ch.contains(agg) || up.contains(&agg.replace(' ', "")) {
            return 2;
        }
    }

    for st in OFFICIAL_STUDIOS {
        let compact = st.replace(' ', "");
        if *st == "dc"
            || *st == "max"
            || *st == "mgm"
            || *st == "a24"
            || *st == "hbo"
            || *st == "neon"
        {
            if ch == *st || up == *st || has_word_token(&ch, st) {
                return 1;
            }
        } else if ch.contains(st) || (!compact.is_empty() && up.contains(&compact)) {
            return 1;
        }
    }

    if is_verified
        && (ch.contains("pictures")
            || ch.contains("studios")
            || ch.contains("films")
            || ch.contains("entertainment")
            || ch.contains("cinema"))
    {
        return 1;
    }

    if is_verified || ch.contains("trailers") {
        return 2;
    }

    3
}
pub(super) fn channel(data: &Value) -> u8 {
    let name = data["channel"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| data["uploader"].as_str())
        .unwrap_or("");
    let tier = classify_youtube_channel_tier(
        name,
        data["uploader_id"].as_str().unwrap_or(""),
        data["channel_is_verified"] == true,
    );
    match tier {
        1 => 3,
        2 => 2,
        _ if !name.trim().is_empty() => 1,
        _ => 0,
    }
}
fn public_video(format: &Value) -> Option<String> {
    let raw = format["url"].as_str()?;
    let u = Url::parse(raw).ok()?;
    (u.scheme() == "https"
        && u.host_str()?.ends_with(".googlevideo.com")
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && (u.path() == "/videoplayback" || u.path().starts_with("/api/manifest/"))
        && u.fragment().is_none()
        && !raw.chars().any(char::is_control))
    .then(|| u.into())
}

fn codec(f: &Value, key: &str) -> bool {
    f[key]
        .as_str()
        .is_some_and(|s| s != "none" && !s.is_empty())
}

pub(super) fn resolve(
    data: &Value,
    film: &Film,
    cut: &Cut,
    opening: Day,
) -> Option<((u8, u64), Trailer)> {
    if data["id"] != cut.key || data["is_live"] == true {
        return None;
    }
    let title = data["title"].as_str()?;
    let desc = data["description"].as_str().unwrap_or_default();
    let source = channel(data);
    let normalized = words(title);
    // Require an independent title match as well as the catalogue link.
    // Ignore punctuation and spacing, including variations like Spider-Man.
    let expected = words(&film.title).replace(' ', "");
    if source == 0
        || unwanted(title, desc)
        // The uploader's label can identify a re-release even when the
        // catalogue lists this clip as the original theatrical trailer.
        || super::reel::reissue_cut(title, &film.title, film.release.year)
        || expected.is_empty()
        || !normalized.replace(' ', "").contains(&expected)
        || !normalized.split_whitespace().any(|s| s == "trailer")
        || !(30.0..=300.0).contains(&data["duration"].as_f64()?)
    {
        return None;
    }
    let upload = Day::parse(data["upload_date"].as_str()?)?;
    if upload > opening {
        // A later transfer needs evidence that this was the original cut.
        // An "official" label alone cannot date a later promo.
        let label = words(&format!("{} {title}", cut.name));
        let original =
            label.contains("original theatrical trailer") || label.contains("original trailer");
        let dated = label.contains("theatrical trailer")
            && label
                .split_whitespace()
                .any(|s| s.parse::<i32>().ok() == Some(film.release.year));
        let classic = source >= 2
            && label.contains(&film.release.year.to_string())
            && label.contains("trailer");
        if source < 2 || !(original || dated || classic) {
            return None;
        }
    }
    let (video, audio) = if let Some(formats) = data["requested_formats"].as_array() {
        (
            formats.iter().find(|f| codec(f, "vcodec"))?,
            formats
                .iter()
                .find(|f| !codec(f, "vcodec") && codec(f, "acodec"))?,
        )
    } else {
        (data, data)
    };
    if !codec(video, "vcodec")
        || !codec(audio, "acodec")
        || unwanted(audio["format_note"].as_str().unwrap_or_default(), "")
    {
        return None;
    }
    let height = video["height"].as_u64()?;
    if height < 360 || video["width"].as_u64()? <= height {
        return None;
    }
    for item in [data, audio] {
        if let Some(lang) = item["language"].as_str()
            && !matches!(lang, "" | "und" | "en" | "eng")
            && !lang.starts_with("en-")
        {
            return None;
        }
    }
    let url = public_video(video)?;
    let sound = public_video(audio)?;
    let user_agent = video["http_headers"]["User-Agent"]
        .as_str()
        .or_else(|| data["http_headers"]["User-Agent"].as_str())
        .filter(|agent| {
            agent.len() <= 512 && agent.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        })
        .map(str::to_owned);
    Some((
        (source, height),
        Trailer {
            title: film.title.clone(),
            audio: (sound != url).then_some(sound),
            url,
            user_agent,
            local_path: None,
        },
    ))
}
