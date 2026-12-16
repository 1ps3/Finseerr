//! Authenticated on-demand Jellyfin external text subtitle discovery and delivery.
//! Never follow arbitrary URLs, read local file paths, write to disk, or leak
//! credentials, URLs or server bodies in UI errors.
use super::{INVALID, Method, Stream, bytes, field, response, strip_ascii_prefix, valid_id};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;

const MAX_SUBTITLE_BYTES: u64 = 8 * 1024 * 1024;
const SUBTITLE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LABEL_CHARS: usize = 120;
const MAX_LANGUAGE_CHARS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subtitle {
    pub index: i32,
    pub label: String,
    pub language: String,
    pub english: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Srt,
    Ass,
    Vtt,
}

impl Format {
    fn ext(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::Vtt => "vtt",
        }
    }

    fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "srt" | "subrip" => Some(Self::Srt),
            "ass" | "ssa" => Some(Self::Ass),
            "vtt" | "webvtt" => Some(Self::Vtt),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Delivery {
    index: i32,
    format: Format,
    with_zero_ticks: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeliveryMethod {
    External,
    Unspecified,
}

/// Advertise container-embedded subtitles first (so DirectPlay never forces
/// transcoding or duplicates embedded tracks) followed by external text formats
/// so sidecar tracks and stripped transcode text tracks can be fetched on demand.
pub(super) fn device_profiles() -> Value {
    let mut profiles = Vec::with_capacity(16);
    for format in [
        "srt", "subrip", "ass", "ssa", "pgssub", "pgs", "dvdsub", "vtt", "webvtt", "mov_text",
    ] {
        let containers = match format {
            "mov_text" => "mp4,m4v,mov",
            "pgssub" | "pgs" | "dvdsub" => "mkv,matroska",
            "vtt" | "webvtt" => "mkv,matroska,webm",
            _ => "mkv,matroska",
        };
        profiles.push(json!({"Format":format,"Method":"Embed","Container":containers}));
    }
    for format in ["srt", "subrip", "ass", "ssa", "vtt", "webvtt"] {
        profiles.push(json!({"Format": format, "Method": "External"}));
    }
    Value::Array(profiles)
}

/// Discover eligible external text subtitle tracks for the selected `PlaybackInfo`
/// `MediaSource`. Never includes tracks from other editions, bitmap tracks,
/// embedded tracks that are already carried in the stream, or tracks with
/// off-server URLs or local file paths.
pub(super) fn discover(
    media: &Value,
    base_path: &str,
    item: &str,
    source: &str,
    method: &'static str,
    excluded_index: Option<i32>,
) -> (Vec<Subtitle>, Vec<Delivery>) {
    if !valid_id(item) || !valid_id(source) {
        return (Vec::new(), Vec::new());
    }
    let Some(streams) = media["MediaStreams"].as_array() else {
        return (Vec::new(), Vec::new());
    };
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for stream in streams {
        if !field(stream, "Type").eq_ignore_ascii_case("Subtitle") {
            continue;
        }
        let Some(index) = stream["Index"]
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .filter(|&value| value >= 0)
        else {
            continue;
        };
        if seen.contains(&index) || excluded_index == Some(index) {
            continue;
        }
        if stream["IsTextSubtitleStream"].as_bool() == Some(false)
            || stream["IsExternalUrl"].as_bool() == Some(true)
            || stream["SupportsExternalStream"].as_bool() == Some(false)
        {
            continue;
        }
        let delivery_method = match field(stream, "DeliveryMethod")
            .to_ascii_lowercase()
            .as_str()
        {
            "" => DeliveryMethod::Unspecified,
            "external" => DeliveryMethod::External,
            // Embed, Encode (burn-in), Drop, Hls or unknown methods are never fetched externally.
            _ => continue,
        };
        let is_external = stream["IsExternal"].as_bool();
        let eligible = if method == "DirectPlay" {
            // DirectPlay feeds the original container directly to libmpv, which
            // already surfaces every embedded track (IsExternal == false).
            match (is_external, delivery_method) {
                (Some(true), _) => true,
                (Some(false), _) => false,
                (None, DeliveryMethod::External) => true,
                (None, DeliveryMethod::Unspecified) => false,
            }
        } else {
            // DirectStream / Transcode: sidecar files remain external unless
            // embedded/encoded above; originally embedded tracks are only offered
            // when Jellyfin explicitly negotiated DeliveryMethod == External.
            match (is_external, delivery_method) {
                (Some(true), _) => true,
                (Some(false), DeliveryMethod::External) => true,
                (Some(false), DeliveryMethod::Unspecified) => false,
                (None, DeliveryMethod::External) => true,
                (None, DeliveryMethod::Unspecified) => false,
            }
        };
        if !eligible {
            continue;
        }
        let codec = field(stream, "Codec");
        if is_bitmap_codec(codec) {
            continue;
        }
        let is_text = stream["IsTextSubtitleStream"].as_bool() == Some(true);
        let raw_delivery_url = stream["DeliveryUrl"].as_str().unwrap_or_default();
        let (format, with_zero_ticks) = if !raw_delivery_url.is_empty() {
            let Some((url_format, has_ticks)) =
                parse_delivery_url(base_path, raw_delivery_url, item, source, index)
            else {
                continue;
            };
            (url_format, has_ticks)
        } else {
            let Some(codec_format) = format_from_codec(codec, is_text) else {
                continue;
            };
            (codec_format, false)
        };
        let language = normalize_language(field(stream, "Language"));
        let display_language = clean_text(field(stream, "DisplayLanguage"));
        let display_title = clean_text(field(stream, "DisplayTitle"));
        let title = clean_text(field(stream, "Title"));
        let english = is_english(&language, &display_language, &display_title, &title);
        let label = build_label(
            index,
            &language,
            &display_language,
            &display_title,
            &title,
            stream["IsForced"].as_bool() == Some(true),
            stream["IsHearingImpaired"].as_bool() == Some(true),
        );
        seen.insert(index);
        entries.push((
            Subtitle {
                index,
                label,
                language,
                english,
            },
            Delivery {
                index,
                format,
                with_zero_ticks,
            },
        ));
    }
    entries.sort_by(|(a, _), (b, _)| {
        b.english
            .cmp(&a.english)
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.index.cmp(&b.index))
    });
    let mut subtitles = Vec::with_capacity(entries.len());
    let mut deliveries = Vec::with_capacity(entries.len());
    for (subtitle, delivery) in entries {
        subtitles.push(subtitle);
        deliveries.push(delivery);
    }
    (subtitles, deliveries)
}

/// Fetch a single negotiated external text subtitle on demand from the same
/// authenticated Jellyfin server, returning validated UTF-8 SRT, ASS or WebVTT
/// bytes strictly in memory.
pub(super) fn fetch(stream: &Stream, index: i32) -> Result<Vec<u8>, String> {
    if !valid_id(&stream.item) || !valid_id(&stream.source) {
        return Err(INVALID.into());
    }
    let delivery = stream
        .subtitle_routes
        .iter()
        .find(|route| route.index == index)
        .ok_or_else(|| "This subtitle track is not available for this stream.".to_string())?;
    // Always request from tick 0 so the complete subtitle timeline matches both
    // DirectPlay and FinSeerr's stripped-StartTimeTicks progressive transcodes.
    let path = if delivery.with_zero_ticks {
        format!(
            "Videos/{}/{}/Subtitles/{}/0/Stream.{}",
            stream.item,
            stream.source,
            delivery.index,
            delivery.format.ext()
        )
    } else {
        format!(
            "Videos/{}/{}/Subtitles/{}/Stream.{}",
            stream.item,
            stream.source,
            delivery.index,
            delivery.format.ext()
        )
    };
    let reply = response(
        stream
            .api
            .request(Method::GET, &path)
            .timeout(SUBTITLE_TIMEOUT),
    )?;
    let raw = bytes(reply, MAX_SUBTITLE_BYTES)?;
    validate_subtitle_bytes(raw)
}

fn is_bitmap_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "pgs"
            | "pgssub"
            | "hdmv_pgs_subtitle"
            | "dvdsub"
            | "dvd_subtitle"
            | "vobsub"
            | "dvbsub"
            | "dvb_subtitle"
            | "xsub"
            | "sup"
            | "idx"
    )
}

fn format_from_codec(codec: &str, is_text: bool) -> Option<Format> {
    if is_bitmap_codec(codec) {
        return None;
    }
    if let Some(format) = Format::from_extension(codec) {
        return Some(format);
    }
    is_text.then_some(Format::Srt)
}

fn id_matches(segment: &str, expected: &str) -> bool {
    if segment.eq_ignore_ascii_case(expected) {
        return true;
    }
    match (Uuid::parse_str(segment), Uuid::parse_str(expected)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Strictly validate a server-supplied `DeliveryUrl` against Jellyfin's
/// `SubtitleController` routes for this exact item, source edition and index.
/// Rejects schemes, hosts, local file paths, traversal, mismatched IDs and
/// non-text extensions. Returns the normalized format and whether the route
/// included a ticks segment; no bytes from `delivery_url` are forwarded.
fn parse_delivery_url(
    base_path: &str,
    delivery_url: &str,
    item: &str,
    source: &str,
    index: i32,
) -> Option<(Format, bool)> {
    if delivery_url.is_empty()
        || !delivery_url.starts_with('/')
        || delivery_url.starts_with("//")
        || delivery_url.contains("://")
        || delivery_url.contains('#')
        || delivery_url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return None;
    }
    let path = delivery_url
        .split_once('?')
        .map_or(delivery_url, |(path, _)| path);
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
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() != 7 && parts.len() != 8 {
        return None;
    }
    if !parts[0].is_empty()
        || !parts[1].eq_ignore_ascii_case("Videos")
        || !id_matches(parts[2], item)
        || !id_matches(parts[3], source)
        || !parts[4].eq_ignore_ascii_case("Subtitles")
        || parts[5] != index.to_string()
    {
        return None;
    }
    let (stream_segment, has_ticks) = if parts.len() == 8 {
        let ticks_seg = parts[6];
        if ticks_seg.is_empty()
            || ticks_seg.len() > 20
            || !ticks_seg.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        (parts[7], true)
    } else {
        (parts[6], false)
    };
    let ext = strip_ascii_prefix(stream_segment, "Stream.")?;
    let format = Format::from_extension(ext)?;
    Some((format, has_ticks))
}

fn clean_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                space = true;
            }
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn normalize_language(raw: &str) -> String {
    let cleaned = clean_text(raw);
    if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("und") {
        return String::new();
    }
    truncate_chars(&cleaned.to_ascii_lowercase(), MAX_LANGUAGE_CHARS)
}

fn is_english_code(language: &str) -> bool {
    matches!(language, "en" | "eng" | "english")
        || language.starts_with("en-")
        || language.starts_with("en_")
        || language.starts_with("eng-")
        || language.starts_with("eng_")
}

fn mentions_english_name(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.strip_prefix("english").is_some_and(|rest| {
        rest.is_empty() || !rest.chars().next().is_some_and(char::is_alphabetic)
    })
}

fn is_english(language: &str, display_language: &str, display_title: &str, title: &str) -> bool {
    if !language.is_empty() {
        return is_english_code(language);
    }
    mentions_english_name(display_language)
        || mentions_english_name(display_title)
        || mentions_english_name(title)
}

fn language_name(language: &str, display_language: &str) -> String {
    if !display_language.is_empty()
        && !display_language.eq_ignore_ascii_case("und")
        && !display_language.eq_ignore_ascii_case("unknown")
    {
        return display_language.to_owned();
    }
    if language.is_empty() {
        return String::new();
    }
    let primary = language.split(['-', '_']).next().unwrap_or(language);
    let known = match primary {
        "en" | "eng" | "english" => Some("English"),
        "es" | "spa" => Some("Spanish"),
        "fr" | "fre" | "fra" => Some("French"),
        "de" | "ger" | "deu" => Some("German"),
        "it" | "ita" => Some("Italian"),
        "pt" | "por" => Some("Portuguese"),
        "ja" | "jpn" => Some("Japanese"),
        "ko" | "kor" => Some("Korean"),
        "zh" | "chi" | "zho" => Some("Chinese"),
        "ru" | "rus" => Some("Russian"),
        "ar" | "ara" => Some("Arabic"),
        "hi" | "hin" => Some("Hindi"),
        "nl" | "dut" | "nld" => Some("Dutch"),
        "pl" | "pol" => Some("Polish"),
        "sv" | "swe" => Some("Swedish"),
        "no" | "nor" | "nb" | "nob" | "nn" | "nno" => Some("Norwegian"),
        "da" | "dan" => Some("Danish"),
        "fi" | "fin" => Some("Finnish"),
        "tr" | "tur" => Some("Turkish"),
        "vi" | "vie" => Some("Vietnamese"),
        "th" | "tha" => Some("Thai"),
        "id" | "ind" => Some("Indonesian"),
        "cs" | "cze" | "ces" => Some("Czech"),
        "el" | "gre" | "ell" => Some("Greek"),
        "he" | "heb" => Some("Hebrew"),
        "hu" | "hun" => Some("Hungarian"),
        "ro" | "rum" | "ron" => Some("Romanian"),
        "uk" | "ukr" => Some("Ukrainian"),
        "bg" | "bul" => Some("Bulgarian"),
        "hr" | "hrv" => Some("Croatian"),
        "sr" | "srp" => Some("Serbian"),
        "sk" | "slo" | "slk" => Some("Slovak"),
        "sl" | "slv" => Some("Slovenian"),
        "ms" | "may" | "msa" => Some("Malay"),
        "fa" | "per" | "fas" => Some("Persian"),
        "ta" | "tam" => Some("Tamil"),
        "te" | "tel" => Some("Telugu"),
        "bn" | "ben" => Some("Bengali"),
        "tl" | "tgl" | "fil" => Some("Filipino"),
        "ca" | "cat" => Some("Catalan"),
        _ => None,
    };
    known.map_or_else(|| language.to_ascii_uppercase(), str::to_owned)
}

fn is_display_noise(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().as_str(),
        "srt"
            | "subrip"
            | "ass"
            | "ssa"
            | "vtt"
            | "webvtt"
            | "mov_text"
            | "ttml"
            | "dfxp"
            | "smi"
            | "sami"
            | "external"
            | "default"
            | "und"
    )
}

fn contains_word(haystack_lower: &str, word: &str) -> bool {
    haystack_lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|token| token == word)
}

fn has_sdh_tag(lower: &str) -> bool {
    contains_word(lower, "sdh")
        || contains_word(lower, "cc")
        || lower.contains("hearing impaired")
        || lower.contains("closed caption")
}

fn build_label(
    index: i32,
    language: &str,
    display_language: &str,
    display_title: &str,
    title: &str,
    is_forced: bool,
    is_hearing_impaired: bool,
) -> String {
    let lang = language_name(language, display_language);
    let mut parts: Vec<String> = Vec::new();
    if !title.is_empty() {
        if !lang.is_empty() && !title.to_lowercase().contains(&lang.to_lowercase()) {
            parts.push(lang.clone());
        }
        parts.push(title.to_owned());
    } else if !display_title.is_empty() {
        for segment in display_title.split(" - ") {
            let segment = segment.trim();
            if segment.is_empty() || is_display_noise(segment) {
                continue;
            }
            if !parts
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(segment))
            {
                parts.push(segment.to_owned());
            }
        }
        if parts.is_empty() && !lang.is_empty() {
            parts.push(lang);
        }
    } else if !lang.is_empty() {
        parts.push(lang);
    }
    if parts.is_empty() {
        parts.push(format!("Subtitle {index}"));
    }
    let mut label = parts.join(" · ");
    let lower = label.to_lowercase();
    if is_forced && !contains_word(&lower, "forced") {
        label.push_str(" · Forced");
    }
    if is_hearing_impaired && !has_sdh_tag(&lower) {
        label.push_str(" · SDH");
    }
    truncate_chars(&label, MAX_LABEL_CHARS)
}

fn validate_subtitle_bytes(raw: Vec<u8>) -> Result<Vec<u8>, String> {
    if raw.is_empty() || raw.contains(&0) {
        return Err("Jellyfin returned an invalid subtitle file.".into());
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| "Jellyfin returned invalid subtitle text.".to_string())?;
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if !(is_valid_vtt(body) || is_valid_ass(body) || is_valid_srt(body)) {
        return Err("Jellyfin returned an unsupported or invalid subtitle file.".into());
    }
    Ok(if body.len() == raw.len() {
        raw
    } else {
        body.as_bytes().to_vec()
    })
}

fn is_two_digit_below_60(part: &str) -> bool {
    part.len() == 2
        && part.bytes().all(|b| b.is_ascii_digit())
        && part.parse::<u8>().is_ok_and(|n| n < 60)
}

fn is_vtt_timestamp(ts: &str) -> bool {
    let Some((time, millis)) = ts.split_once('.') else {
        return false;
    };
    if millis.len() != 3 || !millis.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut parts = time.split(':');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(m), Some(s), None, None) => is_two_digit_below_60(m) && is_two_digit_below_60(s),
        (Some(h), Some(m), Some(s), None) => {
            (2..=4).contains(&h.len())
                && h.bytes().all(|b| b.is_ascii_digit())
                && is_two_digit_below_60(m)
                && is_two_digit_below_60(s)
        }
        _ => false,
    }
}

fn is_vtt_timing_line(line: &str) -> bool {
    let Some((left, right)) = line.split_once("-->") else {
        return false;
    };
    let start = left.trim();
    let end = right.split_whitespace().next().unwrap_or_default();
    is_vtt_timestamp(start) && is_vtt_timestamp(end)
}

fn is_valid_vtt(text: &str) -> bool {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    let valid_header = first
        .strip_prefix("WEBVTT")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']));
    valid_header && lines.any(is_vtt_timing_line)
}

fn is_srt_timestamp(ts: &str) -> bool {
    let Some((time, millis)) = ts.split_once(',').or_else(|| ts.split_once('.')) else {
        return false;
    };
    if millis.len() != 3 || !millis.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut parts = time.split(':');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(h), Some(m), Some(s), None) => {
            (1..=4).contains(&h.len())
                && h.bytes().all(|b| b.is_ascii_digit())
                && is_two_digit_below_60(m)
                && is_two_digit_below_60(s)
        }
        _ => false,
    }
}

fn is_srt_timing_line(line: &str) -> bool {
    let Some((left, right)) = line.split_once("-->") else {
        return false;
    };
    let start = left.trim();
    let end = right.split_whitespace().next().unwrap_or_default();
    is_srt_timestamp(start) && is_srt_timestamp(end)
}

fn is_valid_srt(text: &str) -> bool {
    let mut non_empty = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(first) = non_empty.next() else {
        return false;
    };
    if is_srt_timing_line(first) {
        return true;
    }
    if first.len() <= 10 && first.bytes().all(|b| b.is_ascii_digit()) {
        return non_empty.next().is_some_and(is_srt_timing_line);
    }
    false
}

fn is_valid_ass(text: &str) -> bool {
    let mut saw_script_info = false;
    let mut in_events = false;
    let mut has_event_content = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with("!:") {
            continue;
        }
        if !saw_script_info {
            if line.eq_ignore_ascii_case("[Script Info]") {
                saw_script_info = true;
                continue;
            }
            return false;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if in_events {
            if let Some(rest) = strip_ascii_prefix(line, "Dialogue:") {
                if rest.split(',').count() >= 10 {
                    has_event_content = true;
                }
            } else if let Some(rest) = strip_ascii_prefix(line, "Format:") {
                let lower = rest.to_ascii_lowercase();
                if lower.contains("start") && lower.contains("end") && lower.contains("text") {
                    has_event_content = true;
                }
            }
        }
    }
    saw_script_info && has_event_content
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::{QualityMode, Server, StreamOffer, StreamRequest, tests::credentials};
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    struct RawReply {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    }

    impl RawReply {
        fn json(status: u16, value: Value) -> Self {
            Self {
                status,
                headers: vec![("Content-Type", "application/json".into())],
                body: value.to_string().into_bytes(),
            }
        }

        fn bytes(status: u16, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                headers: vec![],
                body: body.into(),
            }
        }

        fn redirect(location: String) -> Self {
            Self {
                status: 302,
                headers: vec![("Location", location)],
                body: Vec::new(),
            }
        }
    }

    fn mock_raw(replies: Vec<RawReply>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&mut conn);
                let mut length = 0usize;
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(val) = line.to_lowercase().strip_prefix("content-length:") {
                        length = val.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut req_body = vec![0u8; length];
                reader.read_exact(&mut req_body).unwrap();
                requests.push((head, serde_json::from_slice(&req_body).unwrap_or_default()));
                write!(conn, "HTTP/1.1 {} Mock\r\n", reply.status).unwrap();
                for (name, value) in &reply.headers {
                    write!(conn, "{name}: {value}\r\n").unwrap();
                }
                write!(
                    conn,
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.body.len()
                )
                .unwrap();
                conn.write_all(&reply.body).unwrap();
            }
            requests
        });
        (address, worker)
    }

    const SAMPLE_SRT: &str = "1\r\n00:00:01,000 --> 00:00:04,250\r\nHello from Jellyfin.\r\n";
    const SAMPLE_ASS: &str = "\
[Script Info]
ScriptType: v4.00+

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,2,2,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:04.00,Default,,0,0,0,,Styled subtitle
";
    const SAMPLE_VTT: &str = "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nWebVTT line\n";

    #[test]
    fn direct_play_discovers_only_selected_edition_external_tracks_sorted_and_fetches_authenticated()
     {
        let mut bom_srt = vec![0xEF, 0xBB, 0xBF];
        bom_srt.extend_from_slice(SAMPLE_SRT.as_bytes());

        let (address, worker) = mock_raw(vec![
            RawReply::json(200, credentials()),
            RawReply::json(200, json!({"ServerName": "Home"})),
            RawReply::json(
                200,
                json!({"Items": [{
                    "Id": "movie",
                    "Name": "Film",
                    "RunTimeTicks": 600_000_000,
                    "UserData": {"PlaybackPositionTicks": 140_000_000},
                    "MediaSources": [
                        {"Id": "edition-a", "Name": "1080p", "MediaStreams": [{"Type": "Video", "Height": 1080, "Codec": "h264"}]},
                        {"Id": "edition-b", "Name": "4K", "MediaStreams": [{"Type": "Video", "Height": 2160, "Codec": "hevc"}]}
                    ]
                }]}),
            ),
            RawReply::json(
                200,
                json!({
                    "PlaySessionId": "play",
                    "MediaSources": [
                        {
                            "Id": "edition-a",
                            "SupportsDirectPlay": true,
                            "MediaStreams": [
                                {"Type": "Subtitle", "Index": 9, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "srt", "Language": "eng", "DeliveryMethod": "External"}
                            ]
                        },
                        {
                            "Id": "edition-b",
                            "SupportsDirectPlay": true,
                            "MediaStreams": [
                                {"Type": "Video", "Index": 0, "Codec": "hevc"},
                                {"Type": "Audio", "Index": 1, "Codec": "aac"},
                                // Embedded track (must not be duplicated on DirectPlay).
                                {"Type": "Subtitle", "Index": 2, "IsExternal": false, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "eng", "DeliveryMethod": "Embed"},
                                // Embedded track even if server marked External (still inside container on DirectPlay).
                                {"Type": "Subtitle", "Index": 3, "IsExternal": false, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "fre", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/edition-b/Subtitles/3/0/Stream.srt"},
                                // External image subtitle (not text).
                                {"Type": "Subtitle", "Index": 4, "IsExternal": true, "IsTextSubtitleStream": false, "Codec": "pgssub", "Language": "eng", "DeliveryMethod": "External"},
                                // Valid external Spanish SRT with non-zero resume ticks and leaked api_key.
                                {"Type": "Subtitle", "Index": 5, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "spa", "DeliveryMethod": "External", "DeliveryUrl": "/base/Videos/movie/edition-b/Subtitles/5/140000000/Stream.srt?api_key=leak"},
                                // Valid external English SDH ASS without DeliveryUrl and with local server Path (must be ignored).
                                {"Type": "Subtitle", "Index": 6, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "ass", "Language": "eng", "IsHearingImpaired": true, "DeliveryMethod": "External", "Path": "C:\\Media\\Film.en.sdh.ass"},
                                // Valid external English WebVTT.
                                {"Type": "Subtitle", "Index": 7, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "webvtt", "Language": "en-US", "DisplayTitle": "English - Default - VTT", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/edition-b/Subtitles/7/Stream.vtt?api_key=leak"},
                                // Valid external Arabic SRT.
                                {"Type": "Subtitle", "Index": 8, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "srt", "Language": "ara", "DeliveryMethod": "External"}
                            ]
                        }
                    ]
                }),
            ),
            RawReply::bytes(200, bom_srt),
            RawReply::bytes(200, SAMPLE_ASS.as_bytes().to_vec()),
            RawReply::bytes(200, SAMPLE_VTT.as_bytes().to_vec()),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = server.movies(0, "").unwrap().remove(0);
        let edition_b = &movie.sources[1];
        let stream = server.stream(&movie, edition_b).unwrap();
        assert_eq!(stream.method, "DirectPlay");
        assert_eq!(stream.playback_url(55.), stream.url);
        assert_eq!(
            stream.external_subtitles,
            vec![
                Subtitle {
                    index: 7,
                    label: "English".into(),
                    language: "en-us".into(),
                    english: true,
                },
                Subtitle {
                    index: 6,
                    label: "English · SDH".into(),
                    language: "eng".into(),
                    english: true,
                },
                Subtitle {
                    index: 8,
                    label: "Arabic".into(),
                    language: "ara".into(),
                    english: false,
                },
                Subtitle {
                    index: 5,
                    label: "Spanish".into(),
                    language: "spa".into(),
                    english: false,
                },
            ]
        );

        // Embedded, bitmap, and wrong-edition indices are rejected locally without network calls.
        for disallowed in [2, 3, 4, 9, -1, 99] {
            assert!(stream.subtitle(disallowed).is_err());
        }

        // Fetching returns validated UTF-8 bytes (BOM stripped on SRT).
        assert_eq!(stream.subtitle(5).unwrap(), SAMPLE_SRT.as_bytes());
        assert_eq!(stream.subtitle(6).unwrap(), SAMPLE_ASS.as_bytes());
        assert_eq!(stream.subtitle(7).unwrap(), SAMPLE_VTT.as_bytes());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 7);

        // PlaybackInfo advertises both Embed and External subtitle profiles.
        let profiles = requests[3].1["DeviceProfile"]["SubtitleProfiles"]
            .as_array()
            .unwrap();
        assert!(profiles.iter().any(|p| p["Format"] == "srt"
            && p["Method"] == "Embed"
            && p["Container"] == "mkv,matroska"));
        assert!(
            profiles
                .iter()
                .any(|p| p["Format"] == "srt" && p["Method"] == "External")
        );
        assert!(
            profiles
                .iter()
                .any(|p| p["Format"] == "ass" && p["Method"] == "External")
        );
        assert!(
            profiles
                .iter()
                .any(|p| p["Format"] == "vtt" && p["Method"] == "External")
        );

        // Requests rebuild canonical routes with 0 ticks, no api_key, and Authorization header.
        assert!(
            requests[4]
                .0
                .starts_with("GET /base/Videos/movie/edition-b/Subtitles/5/0/Stream.srt ")
        );
        assert!(!requests[4].0.contains("api_key"));
        assert!(!requests[4].0.contains("140000000"));
        assert!(requests[4].0.contains("fake-token"));

        assert!(
            requests[5]
                .0
                .starts_with("GET /base/Videos/movie/edition-b/Subtitles/6/Stream.ass ")
        );
        assert!(requests[5].0.contains("fake-token"));

        assert!(
            requests[6]
                .0
                .starts_with("GET /base/Videos/movie/edition-b/Subtitles/7/Stream.vtt ")
        );
        assert!(!requests[6].0.contains("api_key"));
        assert!(requests[6].0.contains("fake-token"));
    }

    #[test]
    fn transcode_and_direct_stream_handle_external_and_embedded_tracks_accurately() {
        let (address, worker) = mock_raw(vec![
            RawReply::json(200, credentials()),
            RawReply::json(200, json!({"ServerName": "Home"})),
            RawReply::json(
                200,
                json!({"Items": [{
                    "Id": "movie",
                    "Name": "Film",
                    "MediaSources": [
                        {"Id": "uhd", "Name": "Original", "Bitrate": 80_000_000, "MediaStreams": [{"Type": "Video", "Height": 2160, "Codec": "hevc"}]}
                    ]
                }]}),
            ),
            // 1. Transcode to MPEG-TS: embedded text track explicitly marked External is delivered;
            // burned-in (Encode), unspecified embedded, and TranscodingUrl-burned tracks are skipped.
            RawReply::json(
                200,
                json!({
                    "PlaySessionId": "sess-ts",
                    "MediaSources": [{
                        "Id": "uhd",
                        "SupportsDirectPlay": false,
                        "SupportsTranscoding": true,
                        "TranscodingUrl": "/videos/movie/stream.ts?VideoCodec=h264&SubtitleStreamIndex=5&SubtitleMethod=Encode",
                        "MediaStreams": [
                            {"Type": "Subtitle", "Index": 2, "IsExternal": false, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "eng", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/uhd/Subtitles/2/0/Stream.srt"},
                            {"Type": "Subtitle", "Index": 3, "IsExternal": false, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "fre", "DeliveryMethod": "Encode"},
                            {"Type": "Subtitle", "Index": 4, "IsExternal": false, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "deu"},
                            {"Type": "Subtitle", "Index": 5, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "ass", "Language": "jpn", "DeliveryMethod": "External"},
                            {"Type": "Subtitle", "Index": 6, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "srt", "Language": "kor", "DeliveryMethod": "External"}
                        ]
                    }]
                }),
            ),
            RawReply::bytes(200, SAMPLE_SRT.as_bytes().to_vec()),
            // 2. DirectStream MKV remux: embedded track kept as Embed is not duplicated; sidecar is included.
            RawReply::json(
                200,
                json!({
                    "PlaySessionId": "sess-mkv",
                    "MediaSources": [{
                        "Id": "uhd",
                        "SupportsDirectPlay": false,
                        "SupportsDirectStream": true,
                        "SupportsTranscoding": true,
                        "TranscodingUrl": "/videos/movie/stream.mkv?VideoCodec=copy&AudioCodec=copy",
                        "MediaStreams": [
                            {"Type": "Subtitle", "Index": 2, "IsExternal": false, "IsTextSubtitleStream": true, "Codec": "subrip", "Language": "eng", "DeliveryMethod": "Embed"},
                            {"Type": "Subtitle", "Index": 3, "IsExternal": true, "IsTextSubtitleStream": true, "Codec": "vtt", "Language": "fre", "DeliveryMethod": "External"}
                        ]
                    }]
                }),
            ),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = server.movies(0, "").unwrap().remove(0);
        let source = &movie.sources[0];

        let StreamOffer::Ready(ts_stream) = server
            .negotiate_stream(
                &movie,
                source,
                StreamRequest {
                    mode: QualityMode::Auto,
                    max_bitrate_bps: Some(15_000_000),
                    allow_conversion: true,
                },
            )
            .unwrap()
        else {
            panic!("expected approved transcode stream");
        };
        assert_eq!(ts_stream.method, "Transcode");
        assert_eq!(
            ts_stream.external_subtitles,
            vec![
                Subtitle {
                    index: 2,
                    label: "English".into(),
                    language: "eng".into(),
                    english: true,
                },
                Subtitle {
                    index: 6,
                    label: "Korean".into(),
                    language: "kor".into(),
                    english: false,
                },
            ]
        );
        assert!(ts_stream.subtitle(3).is_err());
        assert!(ts_stream.subtitle(4).is_err());
        assert!(ts_stream.subtitle(5).is_err());
        assert_eq!(ts_stream.subtitle(2).unwrap(), SAMPLE_SRT.as_bytes());

        let StreamOffer::Ready(mkv_stream) = server
            .negotiate_stream(
                &movie,
                source,
                StreamRequest {
                    mode: QualityMode::Original,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        else {
            panic!("expected approved direct stream");
        };
        assert_eq!(mkv_stream.method, "DirectStream");
        assert_eq!(
            mkv_stream.external_subtitles,
            vec![Subtitle {
                index: 3,
                label: "French".into(),
                language: "fre".into(),
                english: false,
            }]
        );
        assert!(mkv_stream.subtitle(2).is_err());

        let requests = worker.join().unwrap();
        assert!(
            requests[4]
                .0
                .starts_with("GET /base/Videos/movie/uhd/Subtitles/2/0/Stream.srt ")
        );
        assert!(requests[4].0.contains("fake-token"));
    }

    #[test]
    fn rejects_arbitrary_urls_file_paths_redirects_and_invalid_subtitle_payloads() {
        // Second loopback listener verifies credentials are never sent off-server.
        let trap = TcpListener::bind("127.0.0.1:0").unwrap();
        trap.set_nonblocking(true).unwrap();
        let trap_addr = trap.local_addr().unwrap();
        let trap_hits = Arc::new(AtomicUsize::new(0));
        let trap_hits_ref = trap_hits.clone();
        let trap_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let trap_stop_ref = trap_stop.clone();
        let trap_worker = thread::spawn(move || {
            while !trap_stop_ref.load(Ordering::Acquire) {
                if trap.accept().is_ok() {
                    trap_hits_ref.fetch_add(1, Ordering::AcqRel);
                }
                thread::sleep(Duration::from_millis(5));
            }
        });

        let (address, worker) = mock_raw(vec![
            RawReply::json(200, credentials()),
            RawReply::json(200, json!({"ServerName": "Home"})),
            RawReply::json(
                200,
                json!({"Items": [{
                    "Id": "movie",
                    "Name": "Film",
                    "MediaSources": [{"Id": "edition", "MediaStreams": [{"Type": "Video", "Height": 1080, "Codec": "h264"}]}]
                }]}),
            ),
            RawReply::json(
                200,
                json!({
                    "PlaySessionId": "play",
                    "MediaSources": [{
                        "Id": "edition",
                        "SupportsDirectPlay": true,
                        "MediaStreams": [
                            {"Type": "Subtitle", "Index": 10, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": format!("http://{trap_addr}/Videos/movie/edition/Subtitles/10/Stream.srt")},
                            {"Type": "Subtitle", "Index": 11, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "https://evil.example/sub.srt"},
                            {"Type": "Subtitle", "Index": 12, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "//evil.example/sub.srt"},
                            {"Type": "Subtitle", "Index": 13, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "file:///C:/Windows/win.ini"},
                            {"Type": "Subtitle", "Index": 14, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "C:\\Media\\movie.en.srt"},
                            {"Type": "Subtitle", "Index": 15, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/media/movies/movie.en.srt"},
                            {"Type": "Subtitle", "Index": 16, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/other-movie/edition/Subtitles/16/Stream.srt"},
                            {"Type": "Subtitle", "Index": 17, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/other-edition/Subtitles/17/Stream.srt"},
                            {"Type": "Subtitle", "Index": 18, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/edition/Subtitles/99/Stream.srt"},
                            {"Type": "Subtitle", "Index": 19, "IsExternal": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/edition/Subtitles/19/Stream.sup"},
                            {"Type": "Subtitle", "Index": 20, "IsExternal": true, "IsExternalUrl": true, "Codec": "srt", "DeliveryMethod": "External", "DeliveryUrl": "/Videos/movie/edition/Subtitles/20/Stream.srt"},
                            {"Type": "Subtitle", "Index": 21, "IsExternal": true, "Codec": "srt", "Language": "eng", "DeliveryMethod": "External"}
                        ]
                    }]
                }),
            ),
            // 1. Redirect to second loopback server must be refused without following.
            RawReply::redirect(format!("http://{trap_addr}/steal.srt")),
            // 2. HTML login page disguised as 200 OK.
            RawReply::bytes(
                200,
                b"<!DOCTYPE html><html><body>PrivateLogin</body></html>".to_vec(),
            ),
            // 3. JSON body disguised as 200 OK.
            RawReply::bytes(200, b"{\"error\":\"secret-detail\"}".to_vec()),
            // 4. Invalid UTF-8 bytes.
            RawReply::bytes(200, vec![0xFF, 0xFE, 0x31, 0x0A]),
            // 5. Embedded NUL byte inside otherwise valid SRT.
            RawReply::bytes(
                200,
                b"1\n00:00:01,000 --> 00:00:02,000\nHi\0there\n".to_vec(),
            ),
        ]);

        let server = Server::login(&address, "me", "secret").unwrap();
        let movie = server.movies(0, "").unwrap().remove(0);
        let stream = server.stream(&movie, &movie.sources[0]).unwrap();

        assert_eq!(stream.external_subtitles.len(), 1);
        assert_eq!(stream.external_subtitles[0].index, 21);

        // Redirect refused, trap server untouched.
        let redirect_err = stream.subtitle(21).unwrap_err();
        assert!(!redirect_err.contains(&trap_addr.to_string()));
        assert!(!redirect_err.contains("fake-token"));

        // Malformed payloads rejected without leaking body content.
        let html_err = stream.subtitle(21).unwrap_err();
        assert!(!html_err.contains("PrivateLogin"));
        let json_err = stream.subtitle(21).unwrap_err();
        assert!(!json_err.contains("secret-detail"));
        assert!(stream.subtitle(21).is_err());
        assert!(stream.subtitle(21).is_err());

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 9);
        trap_stop.store(true, Ordering::Release);
        trap_worker.join().unwrap();
        assert_eq!(trap_hits.load(Ordering::Acquire), 0);
    }

    #[test]
    fn delivery_url_matching_and_text_subtitle_validators_cover_edge_cases() {
        let item = "0123456789abcdef0123456789abcdef";
        let source = "fedcba9876543210fedcba9876543210";
        assert_eq!(
            parse_delivery_url(
                "/media/jellyfin",
                "/media/jellyfin/Videos/01234567-89ab-cdef-0123-456789abcdef/fedcba98-7654-3210-fedc-ba9876543210/Subtitles/3/0/Stream.subrip?api_key=x",
                item,
                source,
                3,
            ),
            Some((Format::Srt, true))
        );
        assert_eq!(
            parse_delivery_url(
                "/media/jellyfin",
                "/Videos/0123456789abcdef0123456789abcdef/fedcba9876543210fedcba9876543210/Subtitles/4/Stream.ssa",
                item,
                source,
                4,
            ),
            Some((Format::Ass, false))
        );
        for bad in [
            "/Videos/0123456789abcdef0123456789abcdef/fedcba9876543210fedcba9876543210/Subtitles/3/../3/Stream.srt",
            "/Videos/0123456789abcdef0123456789abcdef/fedcba9876543210fedcba9876543210/Subtitles/3/abc/Stream.srt",
            "/Videos/0123456789abcdef0123456789abcdef/fedcba9876543210fedcba9876543210/Subtitles/3/Stream.srt#frag",
            "Videos/0123456789abcdef0123456789abcdef/fedcba9876543210fedcba9876543210/Subtitles/3/Stream.srt",
        ] {
            assert_eq!(
                parse_delivery_url("/media/jellyfin", bad, item, source, 3),
                None
            );
        }

        // Valid formats: SRT (comma & dot), ASS, SSA, WebVTT (short & long + BOM).
        assert!(validate_subtitle_bytes(SAMPLE_SRT.as_bytes().to_vec()).is_ok());
        assert!(
            validate_subtitle_bytes(b"00:00:01.000 --> 00:00:02.500\nDirect cue\n".to_vec())
                .is_ok()
        );
        assert!(validate_subtitle_bytes(SAMPLE_ASS.as_bytes().to_vec()).is_ok());
        assert!(
            validate_subtitle_bytes(
                b"; comment\n[Script Info]\nScriptType: v4.00\n[Events]\nDialogue: Marked=0,0:00:01.00,0:00:04.00,Default,NTP,0,0,0,,SSA\n"
                    .to_vec()
            )
            .is_ok()
        );
        assert!(
            validate_subtitle_bytes(
                b"\xEF\xBB\xBFWEBVTT - En\n\n00:01.000 --> 00:02.000\nHi\n".to_vec()
            )
            .is_ok()
        );

        // Invalid payloads: empty, HLS playlist, fake timestamps in HTML, header-only VTT, bad timestamps.
        for invalid in [
            b"".as_slice(),
            b"#EXTM3U\n#EXT-X-TARGETDURATION:10\n",
            b"<html>00:00:01,000 --> 00:00:02,000</html>",
            b"WEBVTT\n\nno cues here\n",
            b"WEBVTT\n\n99:99.000 --> 99:99.500\nbad\n",
            b"[Script Info]\nTitle: Missing events\n",
            b"1\nnot a timestamp\n",
        ] {
            assert!(validate_subtitle_bytes(invalid.to_vec()).is_err());
        }
    }
}
