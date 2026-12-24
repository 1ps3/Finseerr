//! Native libmpv audio/subtitle track control, boxed-subtitle routing, and
//! in-memory virtual streams for externally downloaded text subtitles.
use super::{Core, Ptr, StreamInfo, Text, stats::AudioCodec};
use serde::Deserialize;
use std::{
    collections::HashMap,
    ffi::{CStr, CString},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub(super) const MIN_SPEED: f64 = 0.25;
pub(super) const MAX_SPEED: f64 = 3.0;
pub(super) const MIN_DELAY: f64 = -10.0;
pub(super) const MAX_DELAY: f64 = 10.0;

pub(super) const OBS_TRACKS: u64 = 1;
pub(super) const OBS_SUB_TEXT: u64 = 2;

const MAX_SUBTITLE_BYTES: usize = 8 * 1024 * 1024;
const MAX_STORED_SUBTITLES: usize = 32;
const MAX_TRACKS: usize = 256;
const MAX_LABEL_CHARS: usize = 96;
const MAX_SUB_TEXT_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub id: i64,
    pub language: String,
    pub label: String,
    pub english: bool,
    pub bitmap: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tracks {
    pub loaded: bool,
    pub subtitles: Vec<Track>,
    pub audio: Vec<Track>,
    pub speed: f64,
    pub delay: f64,
    pub text: String,
    pub boxed: bool,
}

impl Default for Tracks {
    fn default() -> Self {
        Self {
            loaded: false,
            subtitles: Vec::new(),
            audio: Vec::new(),
            speed: 1.0,
            delay: 0.0,
            text: String::new(),
            boxed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubtitleFormat {
    Srt,
    Ass,
    Vtt,
}

impl SubtitleFormat {
    fn ext(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::Vtt => "vtt",
        }
    }
}

pub(crate) struct PreparedSubtitle {
    label: String,
    language: String,
    format: SubtitleFormat,
    bytes: Arc<[u8]>,
}

pub(super) fn sanitize_track_id(id: i64) -> Option<i64> {
    (id > 0).then_some(id)
}

pub(super) fn sanitize_speed(speed: f64) -> Option<f64> {
    (speed.is_finite() && speed > 0.0).then(|| speed.clamp(MIN_SPEED, MAX_SPEED))
}

pub(super) fn sanitize_delay(seconds: f64) -> Option<f64> {
    seconds.is_finite().then(|| {
        let clamped = seconds.clamp(MIN_DELAY, MAX_DELAY);
        if clamped == 0.0 { 0.0 } else { clamped }
    })
}

fn looks_like_uri_or_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.contains("://")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\0')
    {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn sanitize_label_text(raw: &str) -> String {
    if looks_like_uri_or_path(raw) {
        return String::new();
    }
    let mut out = String::new();
    let mut last_space = true;
    let mut count = 0usize;
    for ch in raw.chars() {
        if ch.is_control() {
            if matches!(ch, '\t' | '\n' | '\r') && !last_space && count < MAX_LABEL_CHARS {
                out.push(' ');
                last_space = true;
                count += 1;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !last_space && count < MAX_LABEL_CHARS {
                out.push(' ');
                last_space = true;
                count += 1;
            }
            continue;
        }
        if count >= MAX_LABEL_CHARS {
            break;
        }
        out.push(ch);
        last_space = false;
        count += 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn sanitize_language_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 16 || looks_like_uri_or_path(trimmed) {
        return String::new();
    }
    if trimmed.eq_ignore_ascii_case("english") {
        return "eng".into();
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2
        || !bytes[0].is_ascii_alphabetic()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return String::new();
    }
    let normalized: String = trimmed
        .chars()
        .map(|c| {
            if c == '_' {
                '-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    if normalized == "und" || normalized.ends_with('-') || normalized.contains("--") {
        return String::new();
    }
    normalized
}

fn decode_subtitle_text(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_SUBTITLE_BYTES {
        return None;
    }
    let decoded = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let body = &bytes[2..];
        if !body.len().is_multiple_of(2) {
            return None;
        }
        let units = body
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes);
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .ok()?
    } else if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let body = &bytes[2..];
        if !body.len().is_multiple_of(2) {
            return None;
        }
        let units = body
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes);
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .ok()?
    } else {
        let text = std::str::from_utf8(bytes).ok()?;
        text.strip_prefix('\u{FEFF}').unwrap_or(text).to_owned()
    };
    if decoded.len() > MAX_SUBTITLE_BYTES || decoded.trim().is_empty() {
        return None;
    }
    if decoded
        .bytes()
        .any(|b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'))
    {
        return None;
    }
    Some(decoded)
}

fn is_srt_timestamp(token: &str) -> bool {
    let Some((hms, frac)) = token.split_once(',').or_else(|| token.split_once('.')) else {
        return false;
    };
    if !(1..=3).contains(&frac.len()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut parts = hms.split(':');
    let (Some(h), Some(m), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    (1..=3).contains(&h.len())
        && m.len() == 2
        && s.len() == 2
        && h.bytes().all(|b| b.is_ascii_digit())
        && m.bytes().all(|b| b.is_ascii_digit())
        && s.bytes().all(|b| b.is_ascii_digit())
        && m.parse::<u8>().is_ok_and(|v| v < 60)
        && s.parse::<u8>().is_ok_and(|v| v < 60)
}

fn is_srt_timing_line(line: &str) -> bool {
    let Some((left, right)) = line.split_once("-->") else {
        return false;
    };
    let start = left.trim();
    let Some(end) = right.split_whitespace().next() else {
        return false;
    };
    is_srt_timestamp(start) && is_srt_timestamp(end)
}

fn detect_subtitle_format(text: &str) -> Option<SubtitleFormat> {
    let trimmed = text.trim_start_matches(['\r', '\n']);
    if let Some(rest) = trimmed.strip_prefix("WEBVTT")
        && rest
            .chars()
            .next()
            .is_none_or(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    {
        return Some(SubtitleFormat::Vtt);
    }

    let mut has_events = false;
    let mut has_dialogue_or_format = false;
    for line in trimmed.lines().take(128) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("[script info]") {
            return Some(SubtitleFormat::Ass);
        }
        if line.eq_ignore_ascii_case("[events]") {
            has_events = true;
        } else if line
            .as_bytes()
            .get(..9)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"dialogue:"))
            || line
                .as_bytes()
                .get(..7)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"format:"))
        {
            has_dialogue_or_format = true;
        }
        if has_events && has_dialogue_or_format {
            return Some(SubtitleFormat::Ass);
        }
        if is_srt_timing_line(line) {
            return Some(SubtitleFormat::Srt);
        }
    }
    None
}

pub(crate) fn prepare_subtitle(
    label: String,
    language: String,
    bytes: Vec<u8>,
) -> Option<PreparedSubtitle> {
    let decoded = decode_subtitle_text(&bytes)?;
    let format = detect_subtitle_format(&decoded)?;
    Some(PreparedSubtitle {
        label: sanitize_label_text(&label),
        language: sanitize_language_tag(&language),
        format,
        bytes: Arc::<[u8]>::from(decoded.into_bytes()),
    })
}

type StoredSubtitle = (SubtitleFormat, Arc<[u8]>);
/// Session-scoped in-memory backing store for the read-only
/// libmpv stream callback. Never touches the network, headers, or disk.
#[derive(Default)]
pub(super) struct SubtitleStore {
    next_id: AtomicU64,
    entries: Mutex<HashMap<u64, StoredSubtitle>>,
}

impl SubtitleStore {
    fn insert(&self, format: SubtitleFormat, bytes: Arc<[u8]>) -> Option<(u64, CString)> {
        let mut entries = self.entries.lock().ok()?;
        if entries.len() >= MAX_STORED_SUBTITLES {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let uri = CString::new(format!("finseerr-sub://{id}.{}", format.ext())).ok()?;
        entries.insert(id, (format, bytes));
        Some((id, uri))
    }

    fn remove(&self, id: u64) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(&id);
        }
    }

    fn get_uri(&self, uri: &str) -> Option<Arc<[u8]>> {
        let rest = uri.strip_prefix("finseerr-sub://")?;
        let (id_part, ext) = rest.split_once('.')?;
        if !matches!(ext, "srt" | "ass" | "vtt") {
            return None;
        }
        let id: u64 = id_part.parse().ok()?;
        if id == 0 || format!("{id}.{ext}") != rest {
            return None;
        }
        let entries = self.entries.lock().ok()?;
        let (format, bytes) = entries.get(&id)?;
        (format.ext() == ext).then(|| Arc::clone(bytes))
    }
}

struct MemoryStream {
    data: Arc<[u8]>,
    pos: Mutex<usize>,
    cancelled: AtomicBool,
}

// SAFETY: libmpv calls open with the registered SubtitleStore and writable
// StreamInfo. Each success transfers a unique Box<MemoryStream> until close.
// The cancel callback may race read/seek, so it only touches the atomic flag.
pub(super) unsafe extern "C" fn open_subtitle_stream(
    data: Ptr,
    uri: Text,
    info: *mut StreamInfo,
) -> i32 {
    if data.is_null() || uri.is_null() || info.is_null() {
        return -13;
    }
    let store = unsafe { &*data.cast::<SubtitleStore>() };
    let Ok(uri) = unsafe { CStr::from_ptr(uri) }.to_str() else {
        return -13;
    };
    let Some(bytes) = store.get_uri(uri) else {
        return -13;
    };
    let stream = Box::new(MemoryStream {
        data: bytes,
        pos: Mutex::new(0),
        cancelled: AtomicBool::new(false),
    });
    unsafe {
        info.write(StreamInfo {
            cookie: Box::into_raw(stream).cast(),
            read: read_memory_stream,
            seek: seek_memory_stream,
            size: size_memory_stream,
            close: close_memory_stream,
            cancel: cancel_memory_stream,
        });
    }
    0
}

unsafe extern "C" fn read_memory_stream(data: Ptr, buffer: *mut u8, size: u64) -> i64 {
    if data.is_null() || (size > 0 && buffer.is_null()) {
        return -1;
    }
    let stream = unsafe { &*data.cast::<MemoryStream>() };
    if stream.cancelled.load(Ordering::Relaxed) {
        return -1;
    }
    if size == 0 {
        return 0;
    }
    let Ok(mut pos) = stream.pos.lock() else {
        return -1;
    };
    if *pos >= stream.data.len() {
        return 0;
    }
    let remaining = stream.data.len() - *pos;
    let n = size.min(remaining as u64).min(i64::MAX as u64) as usize;
    unsafe {
        ptr::copy_nonoverlapping(stream.data.as_ptr().add(*pos), buffer, n);
    }
    *pos += n;
    n as i64
}

unsafe extern "C" fn seek_memory_stream(data: Ptr, offset: i64) -> i64 {
    if data.is_null() {
        return -20;
    }
    let stream = unsafe { &*data.cast::<MemoryStream>() };
    if offset < 0 || stream.cancelled.load(Ordering::Relaxed) {
        return -20;
    }
    let Ok(target) = usize::try_from(offset) else {
        return -20;
    };
    if target > stream.data.len() {
        return -20;
    }
    let Ok(mut pos) = stream.pos.lock() else {
        return -20;
    };
    *pos = target;
    offset
}

unsafe extern "C" fn size_memory_stream(data: Ptr) -> i64 {
    if data.is_null() {
        return -18;
    }
    let stream = unsafe { &*data.cast::<MemoryStream>() };
    i64::try_from(stream.data.len()).unwrap_or(-18)
}

unsafe extern "C" fn cancel_memory_stream(data: Ptr) {
    if !data.is_null() {
        unsafe { &*data.cast::<MemoryStream>() }
            .cancelled
            .store(true, Ordering::Relaxed);
    }
}

unsafe extern "C" fn close_memory_stream(data: Ptr) {
    if !data.is_null() {
        unsafe {
            drop(Box::from_raw(data.cast::<MemoryStream>()));
        }
    }
}

#[derive(Default, Deserialize)]
struct RawTrack {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    codec: Option<String>,
    #[serde(default)]
    selected: Option<bool>,
    #[serde(default)]
    forced: Option<bool>,
    #[serde(default, rename = "hearing-impaired")]
    hearing_impaired: Option<bool>,
    #[serde(default)]
    external: Option<bool>,
    #[serde(default, rename = "demux-channel-count")]
    channels: Option<u32>,
    #[serde(default, rename = "demux-channels")]
    channel_layout: Option<String>,
}

fn is_undetermined_lang(lang: &str) -> bool {
    let trimmed = lang.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("und")
}

fn is_english_lang(lang: &str) -> bool {
    let trimmed = lang.trim();
    if trimmed.is_empty() {
        return false;
    }
    let base = trimmed.split(['-', '_']).next().unwrap_or(trimmed);
    base.eq_ignore_ascii_case("en")
        || base.eq_ignore_ascii_case("eng")
        || base.eq_ignore_ascii_case("english")
}

fn title_starts_with_word_ci(title: &str, word: &str) -> bool {
    let title = title.trim_start();
    if title.len() < word.len() || !title.is_char_boundary(word.len()) {
        return false;
    }
    if !title[..word.len()].eq_ignore_ascii_case(word) {
        return false;
    }
    title[word.len()..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric())
}

fn is_english_track(lang: Option<&str>, title: Option<&str>) -> bool {
    if let Some(lang) = lang.filter(|s| !is_undetermined_lang(s)) {
        return is_english_lang(lang);
    }
    title.is_some_and(|t| title_starts_with_word_ci(t, "english"))
}

fn is_bitmap_subtitle_codec(codec: &str) -> bool {
    let name = codec.trim().to_ascii_lowercase();
    matches!(
        name.as_str(),
        "hdmv_pgs_subtitle"
            | "pgssub"
            | "pgs"
            | "s_hdmv/pgs"
            | "dvd_subtitle"
            | "dvdsub"
            | "vobsub"
            | "s_vobsub"
            | "dvb_subtitle"
            | "dvbsub"
            | "xsub"
            | "dvb_teletext"
            | "teletext"
            | "bitmap"
    ) || name.starts_with("s_vobsub/")
        || name.starts_with("s_hdmv/pgs")
        || name.contains("pgs_subtitle")
        || name.contains("dvd_subtitle")
        || name.contains("dvb_subtitle")
}

fn bitmap_format_tag(codec: &str) -> &'static str {
    let name = codec.trim().to_ascii_lowercase();
    if name.contains("pgs") {
        "PGS"
    } else if name.contains("dvd") || name.contains("vobsub") {
        "DVD"
    } else if name.contains("dvb") || name.contains("teletext") {
        "DVB"
    } else {
        "Image"
    }
}

fn language_name(code: &str) -> Option<String> {
    let trimmed = code.trim();
    if is_undetermined_lang(trimmed) || looks_like_uri_or_path(trimmed) {
        return None;
    }
    let base = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let known = match base.as_str() {
        "en" | "eng" | "english" => Some("English"),
        "es" | "spa" => Some("Spanish"),
        "fr" | "fre" | "fra" => Some("French"),
        "de" | "ger" | "deu" => Some("German"),
        "it" | "ita" => Some("Italian"),
        "pt" | "por" => Some("Portuguese"),
        "ja" | "jpn" => Some("Japanese"),
        "ko" | "kor" => Some("Korean"),
        "zh" | "chi" | "zho" | "cmn" | "yue" => Some("Chinese"),
        "ru" | "rus" => Some("Russian"),
        "ar" | "ara" => Some("Arabic"),
        "hi" | "hin" => Some("Hindi"),
        "nl" | "dut" | "nld" => Some("Dutch"),
        "pl" | "pol" => Some("Polish"),
        "sv" | "swe" => Some("Swedish"),
        "no" | "nor" | "nob" | "nno" => Some("Norwegian"),
        "da" | "dan" => Some("Danish"),
        "fi" | "fin" => Some("Finnish"),
        "tr" | "tur" => Some("Turkish"),
        "he" | "heb" => Some("Hebrew"),
        "el" | "gre" | "ell" => Some("Greek"),
        "cs" | "cze" | "ces" => Some("Czech"),
        "hu" | "hun" => Some("Hungarian"),
        "ro" | "rum" | "ron" => Some("Romanian"),
        "th" | "tha" => Some("Thai"),
        "vi" | "vie" => Some("Vietnamese"),
        "id" | "ind" => Some("Indonesian"),
        "uk" | "ukr" => Some("Ukrainian"),
        "bg" | "bul" => Some("Bulgarian"),
        "hr" | "hrv" => Some("Croatian"),
        "sr" | "srp" => Some("Serbian"),
        "sk" | "slo" | "slk" => Some("Slovak"),
        "sl" | "slv" => Some("Slovenian"),
        "ca" | "cat" => Some("Catalan"),
        "ms" | "may" | "msa" => Some("Malay"),
        "fa" | "per" | "fas" => Some("Persian"),
        "ta" | "tam" => Some("Tamil"),
        "te" | "tel" => Some("Telugu"),
        _ => None,
    };
    if let Some(name) = known {
        return Some(name.into());
    }
    if (2..=3).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Some(base.to_ascii_uppercase());
    }
    None
}

fn contains_word_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hay = haystack.to_ascii_lowercase();
    let ned = needle.to_ascii_lowercase();
    let bytes = hay.as_bytes();
    let mut start = 0;
    while let Some(pos) = hay[start..].find(&ned) {
        let idx = start + pos;
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let end = idx + ned.len();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = hay[idx..]
            .chars()
            .next()
            .map_or(bytes.len(), |c| idx + c.len_utf8());
    }
    false
}

fn combine_lang_and_title(lang: Option<String>, title: String, fallback: String) -> String {
    match (lang, title.is_empty()) {
        (Some(lang), true) => lang,
        (Some(lang), false) => {
            if title.eq_ignore_ascii_case(&lang) || title_starts_with_word_ci(&title, &lang) {
                title
            } else {
                format!("{lang} · {title}")
            }
        }
        (None, false) => title,
        (None, true) => fallback,
    }
}

fn channel_label(layout: Option<&str>, count: Option<u32>) -> Option<&'static str> {
    if let Some(layout) = layout.map(str::trim) {
        let lower = layout.to_ascii_lowercase();
        if lower == "mono" {
            return Some("1.0");
        }
        if lower == "stereo" {
            return Some("2.0");
        }
        if lower.starts_with("7.1") {
            return Some("7.1");
        }
        if lower.starts_with("6.1") {
            return Some("6.1");
        }
        if lower.starts_with("5.1") {
            return Some("5.1");
        }
        if lower.starts_with("5.0") {
            return Some("5.0");
        }
        if lower.starts_with("4.0") || lower == "quad" {
            return Some("4.0");
        }
        if lower.starts_with("2.1") {
            return Some("2.1");
        }
    }
    match count {
        Some(1) => Some("1.0"),
        Some(2) => Some("2.0"),
        Some(3) => Some("2.1"),
        Some(4) => Some("4.0"),
        Some(5) => Some("5.0"),
        Some(6) => Some("5.1"),
        Some(7) => Some("6.1"),
        Some(8) => Some("7.1"),
        _ => None,
    }
}

fn format_audio_label(raw: &RawTrack, id: i64) -> String {
    let lang = raw.lang.as_deref().and_then(language_name);
    let title = raw
        .title
        .as_deref()
        .map(sanitize_label_text)
        .unwrap_or_default();
    let mut label = combine_lang_and_title(lang, title, format!("Audio {id}"));

    let codec = raw
        .codec
        .as_deref()
        .map(AudioCodec::parse)
        .filter(|&c| c != AudioCodec::Unknown)
        .map(AudioCodec::label)
        .filter(|tag| !contains_word_ci(&label, tag));
    let channels = channel_label(raw.channel_layout.as_deref(), raw.channels)
        .filter(|ch| !contains_word_ci(&label, ch));

    match (codec, channels) {
        (Some(c), Some(ch)) => {
            label.push_str(" · ");
            label.push_str(c);
            label.push(' ');
            label.push_str(ch);
        }
        (Some(c), None) => {
            label.push_str(" · ");
            label.push_str(c);
        }
        (None, Some(ch)) => {
            label.push_str(" · ");
            label.push_str(ch);
        }
        (None, None) => {}
    }
    label
}

fn format_subtitle_label(raw: &RawTrack, id: i64, bitmap: bool) -> String {
    let lang = raw.lang.as_deref().and_then(language_name);
    let title = raw
        .title
        .as_deref()
        .map(sanitize_label_text)
        .unwrap_or_default();
    let mut label = combine_lang_and_title(lang, title, format!("Subtitle {id}"));

    if raw.forced == Some(true) && !contains_word_ci(&label, "forced") {
        label.push_str(" · Forced");
    }
    if raw.hearing_impaired == Some(true)
        && !contains_word_ci(&label, "sdh")
        && !contains_word_ci(&label, "cc")
    {
        label.push_str(" · SDH");
    }
    if bitmap {
        let tag = raw
            .codec
            .as_deref()
            .map(bitmap_format_tag)
            .unwrap_or("Image");
        if !contains_word_ci(&label, tag) {
            label.push_str(" · ");
            label.push_str(tag);
        }
    }
    label
}

fn build_track_lists(raw: &[RawTrack]) -> (Vec<Track>, Vec<Track>) {
    let mut audio = Vec::new();
    let mut subtitles = Vec::new();

    for entry in raw.iter().take(MAX_TRACKS) {
        let Some(id) = entry.id.and_then(sanitize_track_id) else {
            continue;
        };
        let Some(kind) = entry.kind.as_deref() else {
            continue;
        };
        let english = is_english_track(entry.lang.as_deref(), entry.title.as_deref());
        let selected = entry.selected == Some(true);
        match kind {
            "audio" => audio.push(Track {
                id,
                language: sanitize_language_tag(entry.lang.as_deref().unwrap_or_default()),
                label: format_audio_label(entry, id),
                english,
                bitmap: false,
                selected,
            }),
            "sub" => {
                let bitmap = entry.external != Some(true)
                    && entry.codec.as_deref().is_some_and(is_bitmap_subtitle_codec);
                subtitles.push(Track {
                    id,
                    language: sanitize_language_tag(entry.lang.as_deref().unwrap_or_default()),
                    label: format_subtitle_label(entry, id, bitmap),
                    english,
                    bitmap,
                    selected,
                });
            }
            _ => {}
        }
    }

    audio.sort_by(|a, b| b.english.cmp(&a.english).then_with(|| a.id.cmp(&b.id)));
    subtitles.sort_by(|a, b| b.english.cmp(&a.english).then_with(|| a.id.cmp(&b.id)));
    (audio, subtitles)
}

fn parse_track_list_json(json: &str) -> Option<Vec<RawTrack>> {
    serde_json::from_str(json).ok()
}

/// Boxed mode hides mpv native rendering ONLY while a text subtitle track is
/// active. Bitmap tracks (PGS/DVD/DVB) always render natively through mpv.
pub(super) fn should_hide_mpv_subtitles(boxed: bool, subtitles: &[Track]) -> bool {
    boxed && subtitles.iter().any(|t| t.selected && !t.bitmap)
}

fn sanitize_sub_text(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        let mapped = match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                '\n'
            }
            '\n' => '\n',
            '\t' => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        if out.len() + mapped.len_utf8() > MAX_SUB_TEXT_BYTES {
            break;
        }
        out.push(mapped);
    }
    let mut cleaned = String::with_capacity(out.len());
    for line in out.lines() {
        let trimmed = line.trim_end();
        if cleaned.is_empty() && trimmed.is_empty() {
            continue;
        }
        if !cleaned.is_empty() {
            cleaned.push('\n');
        }
        cleaned.push_str(trimmed);
    }
    while cleaned.ends_with('\n') {
        cleaned.pop();
    }
    if cleaned.trim().is_empty() {
        cleaned.clear();
    }
    cleaned
}

fn sample_raw_tracks_fallback(core: &Core) -> Vec<RawTrack> {
    let Some(count) = core.count(c"track-list/count") else {
        return Vec::new();
    };
    let count = (count as usize).min(MAX_TRACKS);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let Ok(kind_key) = CString::new(format!("track-list/{i}/type")) else {
            continue;
        };
        let Some(kind) = core.with_text(&kind_key, str::to_owned) else {
            continue;
        };
        if !matches!(kind.as_str(), "audio" | "sub") {
            continue;
        }
        let prop_text = |suffix: &str| {
            CString::new(format!("track-list/{i}/{suffix}"))
                .ok()
                .and_then(|key| core.with_text(&key, str::to_owned))
        };
        let prop_flag = |suffix: &str| {
            CString::new(format!("track-list/{i}/{suffix}"))
                .ok()
                .map(|key| core.flag(&key))
        };
        let prop_u64 = |suffix: &str| {
            CString::new(format!("track-list/{i}/{suffix}"))
                .ok()
                .and_then(|key| core.count(&key))
        };
        out.push(RawTrack {
            id: prop_u64("id").and_then(|v| i64::try_from(v).ok()),
            kind: Some(kind),
            title: prop_text("title"),
            lang: prop_text("lang"),
            codec: prop_text("codec"),
            selected: prop_flag("selected"),
            forced: prop_flag("forced"),
            hearing_impaired: prop_flag("hearing-impaired"),
            external: prop_flag("external"),
            channels: prop_u64("demux-channel-count").and_then(|v| u32::try_from(v).ok()),
            channel_layout: prop_text("demux-channels"),
        });
    }
    out
}

fn sample_raw_tracks(core: &Core) -> Vec<RawTrack> {
    core.with_text(c"track-list", parse_track_list_json)
        .flatten()
        .unwrap_or_else(|| sample_raw_tracks_fallback(core))
}

fn sample_sub_text(core: &Core) -> String {
    core.with_text(c"sub-text", sanitize_sub_text)
        .unwrap_or_default()
}

fn sidecar_offset(tracks: &[RawTrack], offset: f64) -> f64 {
    if tracks.iter().any(|t| {
        t.kind.as_deref() == Some("sub") && t.selected == Some(true) && t.external == Some(true)
    }) {
        offset
    } else {
        0.
    }
}

#[test]
fn resume_offset_follows_only_the_selected_sidecar() {
    let mut tracks:Vec<RawTrack>=serde_json::from_str(r#"[{"type":"sub","selected":true},{"type":"sub","external":true},{"type":"audio","external":true,"selected":true}]"#).unwrap();
    assert_eq!(sidecar_offset(&tracks, 1800.), 0.);
    tracks[0].selected = Some(false);
    tracks[1].selected = Some(true);
    assert_eq!(sidecar_offset(&tracks, 1800.), 1800.);
    assert_eq!(sidecar_offset(&tracks, 0.), 0.);
}

pub(super) struct Tracker {
    current: Arc<Tracks>,
    boxed: bool,
    file_loaded: bool,
    pub(super) timeline_offset: f64,
    applied_offset: f64,
    tracks_dirty: bool,
    text_dirty: bool,
    sub_hidden: bool,
    observing_sub_text: bool,
    pending_subtitles: Vec<PreparedSubtitle>,
}

impl Tracker {
    pub(super) fn new() -> Self {
        Self {
            current: Arc::new(Tracks::default()),
            boxed: false,
            file_loaded: false,
            timeline_offset: 0.,
            applied_offset: 0.,
            tracks_dirty: false,
            text_dirty: false,
            sub_hidden: false,
            observing_sub_text: false,
            pending_subtitles: Vec::new(),
        }
    }

    pub(super) fn attach(&self, core: &Core) {
        for name in [c"track-list", c"sid", c"aid", c"speed", c"sub-delay"] {
            let _ = core.observe(OBS_TRACKS, name);
        }
    }

    pub(super) fn on_file_loaded(&mut self, core: &Core, store: &SubtitleStore) {
        self.file_loaded = true;
        self.tracks_dirty = true;
        self.text_dirty = true;
        let pending = std::mem::take(&mut self.pending_subtitles);
        for sub in pending {
            self.apply_add_subtitle(core, store, sub);
        }
    }

    pub(super) fn on_property_change(&mut self, userdata: u64) {
        match userdata {
            OBS_TRACKS => {
                self.tracks_dirty = true;
                self.text_dirty = true;
            }
            OBS_SUB_TEXT if should_hide_mpv_subtitles(self.boxed, &self.current.subtitles) => {
                self.text_dirty = true;
            }
            _ => {}
        }
    }

    pub(super) fn on_queue_overflow(&mut self) {
        self.tracks_dirty = true;
        self.text_dirty = true;
    }

    pub(super) fn mark_tracks_dirty(&mut self) {
        self.tracks_dirty = true;
    }

    pub(super) fn mark_text_dirty(&mut self) {
        if should_hide_mpv_subtitles(self.boxed, &self.current.subtitles) {
            self.text_dirty = true;
        }
    }

    pub(super) fn on_resume(&mut self, core: &Core) {
        self.tracks_dirty = true;
        self.text_dirty = true;
        let hide = should_hide_mpv_subtitles(self.boxed, &self.current.subtitles);
        if hide {
            let _ = core.command(&[c"set", c"sub-visibility", c"no"]);
            self.sub_hidden = true;
            if !self.observing_sub_text && core.observe(OBS_SUB_TEXT, c"sub-text") {
                self.observing_sub_text = true;
            }
        }
    }

    fn set_sub_hidden(&mut self, core: &Core, hidden: bool) {
        if self.sub_hidden == hidden {
            return;
        }
        let val = if hidden { c"no" } else { c"yes" };
        if core.command(&[c"set", c"sub-visibility", val]) {
            self.sub_hidden = hidden;
        }
    }

    fn set_sub_text_observed(&mut self, core: &Core, observe: bool) {
        if self.observing_sub_text == observe {
            return;
        }
        if observe {
            if core.observe(OBS_SUB_TEXT, c"sub-text") {
                self.observing_sub_text = true;
            }
        } else if core.unobserve(OBS_SUB_TEXT) {
            self.observing_sub_text = false;
        }
    }

    pub(super) fn select_subtitle(&mut self, core: &Core, id: Option<i64>) {
        match id {
            None => {
                self.set_sub_hidden(core, false);
                core.command(&[c"set", c"sid", c"no"]);
            }
            Some(id) => {
                let Some(id) = sanitize_track_id(id) else {
                    return;
                };
                if let Some(track) = self.current.subtitles.iter().find(|t| t.id == id) {
                    self.set_sub_hidden(core, self.boxed && !track.bitmap);
                }
                if let Ok(val) = CString::new(id.to_string()) {
                    core.command(&[c"set", c"sid", &val]);
                }
            }
        }
        self.tracks_dirty = true;
        self.text_dirty = true;
    }

    pub(super) fn select_audio(&mut self, core: &Core, id: i64) -> bool {
        let Some(id) = sanitize_track_id(id) else {
            return false;
        };
        let ok = CString::new(id.to_string())
            .ok()
            .is_some_and(|val| core.command(&[c"set", c"aid", &val]));
        self.tracks_dirty = true;
        ok
    }

    pub(super) fn set_speed(&mut self, core: &Core, speed: f64) {
        let Some(speed) = sanitize_speed(speed) else {
            return;
        };
        if let Ok(val) = CString::new(format!("{speed:.4}")) {
            core.command(&[c"set", c"speed", &val]);
            self.tracks_dirty = true;
        }
    }

    pub(super) fn set_delay(&mut self, core: &Core, seconds: f64) {
        let Some(seconds) = sanitize_delay(seconds) else {
            return;
        };
        let seconds = seconds - self.applied_offset;
        if let Ok(val) = CString::new(format!("{seconds:.3}")) {
            core.command(&[c"set", c"sub-delay", &val]);
            self.tracks_dirty = true;
            self.text_dirty = true;
        }
    }

    pub(super) fn set_boxed(&mut self, core: &Core, boxed: bool) {
        if self.boxed == boxed {
            return;
        }
        self.boxed = boxed;
        let hide = should_hide_mpv_subtitles(self.boxed, &self.current.subtitles);
        self.set_sub_hidden(core, hide);
        self.set_sub_text_observed(core, hide);
        self.text_dirty = true;
    }

    pub(super) fn add_subtitle(
        &mut self,
        core: &Core,
        store: &SubtitleStore,
        sub: PreparedSubtitle,
    ) {
        if !self.file_loaded {
            if self.pending_subtitles.len() < MAX_STORED_SUBTITLES {
                self.pending_subtitles.push(sub);
            }
            return;
        }
        self.apply_add_subtitle(core, store, sub);
    }

    fn apply_add_subtitle(&mut self, core: &Core, store: &SubtitleStore, sub: PreparedSubtitle) {
        let Some((id, uri)) = store.insert(sub.format, sub.bytes) else {
            return;
        };
        if self.boxed {
            self.set_sub_hidden(core, true);
        }
        let title = CString::new(sub.label).unwrap_or_default();
        let lang = CString::new(sub.language).unwrap_or_default();
        let added = if !lang.as_bytes().is_empty() {
            core.command(&[c"sub-add", &uri, c"select", &title, &lang])
        } else if !title.as_bytes().is_empty() {
            core.command(&[c"sub-add", &uri, c"select", &title])
        } else {
            core.command(&[c"sub-add", &uri, c"select"])
        };
        if added {
            self.tracks_dirty = true;
            self.text_dirty = true;
        } else {
            store.remove(id);
            let hide = should_hide_mpv_subtitles(self.boxed, &self.current.subtitles);
            self.set_sub_hidden(core, hide);
            self.set_sub_text_observed(core, hide);
        }
    }

    pub(super) fn refresh(&mut self, core: &Core, playing: bool) -> Option<Arc<Tracks>> {
        let poll_text = playing && should_hide_mpv_subtitles(self.boxed, &self.current.subtitles);
        if !self.tracks_dirty && !self.text_dirty && !poll_text && self.current.boxed == self.boxed
        {
            return None;
        }
        if self.tracks_dirty {
            self.tracks_dirty = false;
            let raw = sample_raw_tracks(core);
            let (audio, subtitles) = build_track_lists(&raw);
            let speed = core
                .signed_number(c"speed")
                .and_then(sanitize_speed)
                .unwrap_or(self.current.speed);
            let delay = core
                .signed_number(c"sub-delay")
                .map(|d| d + self.applied_offset)
                .and_then(sanitize_delay)
                .unwrap_or(self.current.delay);
            // Embedded tracks share the rebased video clock. Only sidecars
            // delivered from tick zero need the resume offset.
            let offset = sidecar_offset(&raw, self.timeline_offset);
            if self.applied_offset != offset {
                self.applied_offset = offset;
                self.set_delay(core, delay);
            }
            let hide = should_hide_mpv_subtitles(self.boxed, &subtitles);
            self.set_sub_hidden(core, hide);
            self.set_sub_text_observed(core, hide);
            self.text_dirty = false;
            let text = if hide {
                sample_sub_text(core)
            } else {
                String::new()
            };
            let next = Tracks {
                loaded: self.file_loaded,
                subtitles,
                audio,
                speed,
                delay,
                text,
                boxed: self.boxed,
            };
            if next != *self.current {
                let arc = Arc::new(next);
                self.current = Arc::clone(&arc);
                return Some(arc);
            }
            return None;
        }

        self.text_dirty = false;
        let hide = should_hide_mpv_subtitles(self.boxed, &self.current.subtitles);
        self.set_sub_hidden(core, hide);
        self.set_sub_text_observed(core, hide);
        let text = if hide {
            sample_sub_text(core)
        } else {
            String::new()
        };
        if text != self.current.text || self.boxed != self.current.boxed {
            let mut next = (*self.current).clone();
            next.text = text;
            next.boxed = self.boxed;
            let arc = Arc::new(next);
            self.current = Arc::clone(&arc);
            return Some(arc);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn tracks_default_uses_neutral_speed_and_empty_state() {
        let tracks = Tracks::default();
        assert!(tracks.subtitles.is_empty());
        assert!(tracks.audio.is_empty());
        assert_eq!(tracks.speed, 1.0);
        assert_eq!(tracks.delay, 0.0);
        assert!(tracks.text.is_empty());
        assert!(!tracks.boxed);
        assert_eq!(tracks.clone(), tracks);
    }

    #[test]
    fn sanitizers_reject_invalid_values_and_clamp_ranges() {
        assert_eq!(sanitize_track_id(1), Some(1));
        assert_eq!(sanitize_track_id(0), None);
        assert_eq!(sanitize_track_id(-3), None);

        assert_eq!(sanitize_speed(f64::NAN), None);
        assert_eq!(sanitize_speed(f64::INFINITY), None);
        assert_eq!(sanitize_speed(f64::NEG_INFINITY), None);
        assert_eq!(sanitize_speed(0.0), None);
        assert_eq!(sanitize_speed(-1.5), None);
        assert_eq!(sanitize_speed(0.1), Some(0.25));
        assert_eq!(sanitize_speed(0.25), Some(0.25));
        assert_eq!(sanitize_speed(1.5), Some(1.5));
        assert_eq!(sanitize_speed(3.0), Some(3.0));
        assert_eq!(sanitize_speed(9.0), Some(3.0));

        assert_eq!(sanitize_delay(f64::NAN), None);
        assert_eq!(sanitize_delay(f64::INFINITY), None);
        assert_eq!(sanitize_delay(f64::NEG_INFINITY), None);
        assert_eq!(sanitize_delay(-15.0), Some(-10.0));
        assert_eq!(sanitize_delay(-10.0), Some(-10.0));
        assert_eq!(sanitize_delay(10.0), Some(10.0));
        assert_eq!(sanitize_delay(25.0), Some(10.0));
        let zero = sanitize_delay(-0.0).unwrap();
        assert_eq!(zero, 0.0);
        assert!(zero.is_sign_positive());
    }

    #[test]
    fn english_first_sorting_bitmap_detection_and_privacy_safe_labels() {
        let json = r#"[
            {"id":1,"type":"video","codec":"hevc","selected":true},
            {"id":1,"type":"audio","lang":"jpn","codec":"flac","demux-channels":"stereo","selected":false},
            {"id":2,"type":"audio","lang":"en-US","title":"Director's Commentary","codec":"ac3","demux-channel-count":6,"selected":true},
            {"id":3,"type":"audio","lang":"eng","title":"English","codec":"truehd","demux-channels":"7.1","selected":false},
            {"id":4,"type":"audio","lang":"fre","title":"https://secret.example/audio.mka","codec":"aac","demux-channel-count":2,"selected":false},
            {"id":0,"type":"audio","lang":"eng","selected":false},
            {"id":1,"type":"sub","lang":"spa","title":"English","codec":"subrip","selected":false},
            {"id":2,"type":"sub","lang":"eng","title":"SDH","hearing-impaired":true,"codec":"hdmv_pgs_subtitle","selected":false},
            {"id":3,"type":"sub","lang":"en","forced":true,"codec":"ass","selected":true},
            {"id":4,"type":"sub","lang":"fre","codec":"dvd_subtitle","selected":false},
            {"id":5,"type":"sub","lang":"und","title":"English (External)","external":true,"external-filename":"finseerr-sub://1.srt","codec":"subrip","selected":false},
            {"id":6,"type":"sub","lang":"deu","codec":"microdvd","selected":false}
        ]"#;

        let raw = parse_track_list_json(json).unwrap();
        let (audio, subs) = build_track_lists(&raw);

        assert_eq!(audio.len(), 4);
        assert_eq!(audio[0].id, 2);
        assert!(audio[0].english && audio[0].selected && !audio[0].bitmap);
        assert_eq!(audio[0].label, "English · Director's Commentary · AC-3 5.1");
        assert_eq!(audio[1].id, 3);
        assert!(audio[1].english && !audio[1].selected);
        assert_eq!(audio[1].label, "English · TrueHD 7.1");
        assert_eq!(audio[2].id, 1);
        assert!(!audio[2].english);
        assert_eq!(audio[2].label, "Japanese · FLAC 2.0");
        assert_eq!(audio[3].id, 4);
        assert!(!audio[3].english);
        assert_eq!(audio[3].label, "French · AAC 2.0");
        assert!(!audio[3].label.contains("secret.example"));

        assert_eq!(subs.len(), 6);
        // English tracks come first, preserving track ID order.
        assert_eq!(
            subs.iter()
                .map(|t| (t.id, t.english, t.bitmap))
                .collect::<Vec<_>>(),
            vec![
                (2, true, true),
                (3, true, false),
                (5, true, false),
                (1, false, false),
                (4, false, true),
                (6, false, false),
            ]
        );
        assert_eq!(subs[0].label, "English · SDH · PGS");
        assert_eq!(subs[1].label, "English · Forced");
        assert!(subs[1].selected);
        assert_eq!(subs[2].label, "English (External)");
        assert!(!subs[2].label.contains("finseerr-sub"));
        assert_eq!(subs[3].label, "Spanish · English");
        assert_eq!(subs[4].label, "French · DVD");
        assert_eq!(subs[5].label, "German");
    }

    #[test]
    fn boxed_mode_hides_mpv_subtitles_only_for_active_text_tracks() {
        let text_selected = vec![
            Track {
                id: 1,
                label: "English".into(),
                language: "eng".into(),
                english: true,
                bitmap: false,
                selected: true,
            },
            Track {
                id: 2,
                label: "English · PGS".into(),
                language: "eng".into(),
                english: true,
                bitmap: true,
                selected: false,
            },
        ];
        let bitmap_selected = vec![
            Track {
                id: 1,
                label: "English".into(),
                language: "eng".into(),
                english: true,
                bitmap: false,
                selected: false,
            },
            Track {
                id: 2,
                label: "English · PGS".into(),
                language: "eng".into(),
                english: true,
                bitmap: true,
                selected: true,
            },
        ];
        let none_selected = vec![Track {
            id: 1,
            language: "eng".into(),
            label: "English".into(),
            english: true,
            bitmap: false,
            selected: false,
        }];

        // Text mode never hides mpv subtitles.
        assert!(!should_hide_mpv_subtitles(false, &text_selected));
        assert!(!should_hide_mpv_subtitles(false, &bitmap_selected));
        assert!(!should_hide_mpv_subtitles(false, &none_selected));

        // Boxed mode hides mpv ONLY for selected text tracks; bitmap falls back natively.
        assert!(should_hide_mpv_subtitles(true, &text_selected));
        assert!(!should_hide_mpv_subtitles(true, &bitmap_selected));
        assert!(!should_hide_mpv_subtitles(true, &none_selected));
    }

    #[test]
    fn prepare_subtitle_accepts_srt_ass_vtt_and_rejects_untrusted_or_binary_data() {
        let srt = b"\xEF\xBB\xBF1\r\n00:00:01,000 --> 00:00:03,500\r\nHello world\r\n".to_vec();
        let prepared = prepare_subtitle("English (SDH)".into(), "en_US".into(), srt).unwrap();
        assert_eq!(prepared.format, SubtitleFormat::Srt);
        assert_eq!(prepared.label, "English (SDH)");
        assert_eq!(prepared.language, "en-us");
        assert!(!prepared.bytes.starts_with(b"\xEF\xBB\xBF"));

        let vtt = b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nLine\n".to_vec();
        let prepared =
            prepare_subtitle("https://evil.example/sub.vtt".into(), "English".into(), vtt).unwrap();
        assert_eq!(prepared.format, SubtitleFormat::Vtt);
        assert_eq!(prepared.label, "");
        assert_eq!(prepared.language, "eng");

        let ass = b"[Script Info]\nScriptType: v4.00+\n[Events]\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,Hi\n".to_vec();
        let prepared = prepare_subtitle("Anime\nTitle".into(), "jpn".into(), ass).unwrap();
        assert_eq!(prepared.format, SubtitleFormat::Ass);
        assert_eq!(prepared.label, "Anime Title");
        assert_eq!(prepared.language, "jpn");

        // UTF-16 LE BOM SRT is normalized to UTF-8 without NUL bytes.
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "1\n00:00:01,000 --> 00:00:02,000\nHi\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let prepared = prepare_subtitle("UTF16".into(), "eng".into(), utf16).unwrap();
        assert_eq!(prepared.format, SubtitleFormat::Srt);
        assert!(!prepared.bytes.contains(&0));

        // Reject empty, HTML, URLs, binary/PGS, NUL bytes, and oversized payloads.
        assert!(prepare_subtitle("Empty".into(), "eng".into(), vec![]).is_none());
        assert!(
            prepare_subtitle(
                "Url".into(),
                "eng".into(),
                b"https://example.com/sub.srt".to_vec()
            )
            .is_none()
        );
        assert!(
            prepare_subtitle(
                "Html".into(),
                "eng".into(),
                b"<!DOCTYPE html><html><body>404</body></html>".to_vec()
            )
            .is_none()
        );
        assert!(
            prepare_subtitle(
                "Binary".into(),
                "eng".into(),
                vec![0x50, 0x47, 0x00, 0x01, 0x02]
            )
            .is_none()
        );
        assert!(
            prepare_subtitle(
                "Nul".into(),
                "eng".into(),
                b"WEBVTT\n\x0000:00:01.000 --> 00:00:02.000\nHi\n".to_vec()
            )
            .is_none()
        );
        assert!(
            prepare_subtitle(
                "Huge".into(),
                "eng".into(),
                vec![b'a'; MAX_SUBTITLE_BYTES + 1]
            )
            .is_none()
        );
    }

    #[test]
    fn virtual_subtitle_stream_reads_seeks_and_rejects_untrusted_uris() {
        let store = SubtitleStore::default();
        let payload =
            Arc::<[u8]>::from(b"WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello\n".as_slice());
        let (_id, uri) = store
            .insert(SubtitleFormat::Vtt, Arc::clone(&payload))
            .unwrap();
        assert_eq!(uri.to_str().unwrap(), "finseerr-sub://1.vtt");

        let mut info = MaybeUninit::<StreamInfo>::uninit();
        unsafe {
            // Reject non-matching schemes, wrong extensions, traversal, and unknown IDs.
            for bad in [
                c"https://example.com/1.vtt",
                c"finseerr://video",
                c"finseerr-sub://1.srt",
                c"finseerr-sub://2.vtt",
                c"finseerr-sub://01.vtt",
                c"finseerr-sub://../1.vtt",
            ] {
                assert_eq!(
                    open_subtitle_stream(
                        ptr::from_ref(&store).cast_mut().cast(),
                        bad.as_ptr(),
                        info.as_mut_ptr()
                    ),
                    -13
                );
            }

            // Open valid virtual stream and verify size, read, seek, EOF, and cancel.
            assert_eq!(
                open_subtitle_stream(
                    ptr::from_ref(&store).cast_mut().cast(),
                    uri.as_ptr(),
                    info.as_mut_ptr()
                ),
                0
            );
            let info = info.assume_init();
            assert_eq!((info.size)(info.cookie), payload.len() as i64);

            let mut buf = vec![0u8; 6];
            assert_eq!((info.read)(info.cookie, buf.as_mut_ptr(), 6), 6);
            assert_eq!(&buf, b"WEBVTT");

            // Seek back to start and read full body.
            assert_eq!((info.seek)(info.cookie, 0), 0);
            assert_eq!((info.seek)(info.cookie, -1), -20);
            assert_eq!((info.seek)(info.cookie, payload.len() as i64 + 1), -20);

            let mut full = vec![0u8; payload.len() + 8];
            assert_eq!(
                (info.read)(info.cookie, full.as_mut_ptr(), full.len() as u64),
                payload.len() as i64
            );
            assert_eq!(&full[..payload.len()], &*payload);
            assert_eq!((info.read)(info.cookie, full.as_mut_ptr(), 8), 0);

            (info.cancel)(info.cookie);
            assert_eq!((info.read)(info.cookie, full.as_mut_ptr(), 8), -1);
            (info.close)(info.cookie);
        }
    }

    #[test]
    fn sub_text_sanitizes_newlines_controls_and_whitespace() {
        assert_eq!(sanitize_sub_text("   \r\n  \t "), "");
        assert_eq!(
            sanitize_sub_text("\r\n- Hello!\x07  \r\n- World\t \r\n\r\n"),
            "- Hello!\n- World"
        );
        // Multibyte UTF-8 text is handled safely without panicking on byte boundaries.
        let utf8_srt = "1\n00:00:01,000 --> 00:00:02,000\n日本語テスト字幕\n"
            .as_bytes()
            .to_vec();
        assert!(prepare_subtitle("日本語".into(), "jpn".into(), utf8_srt).is_some());
        assert!(prepare_subtitle("日本語".into(), "jpn".into(), "日本語テスト".into()).is_none());
    }
}
