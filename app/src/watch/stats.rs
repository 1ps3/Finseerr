//! Opt-in Stats for Nerds overlay, state gating, and redacted metric export.
//! Every stored field is a closed enum, bitmask, or validated number so server
//! addresses, titles, credentials, and arbitrary libmpv strings never enter
//! telemetry state or troubleshooting exports.
use super::*;
use crate::player::{Telemetry, VideoCodec};
use gpui::{Role, rgba};
use reqwest::Url;

const CLOSE_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/x.svg");

// Official Jellyfin `TranscodeReason` enum values mapped to reviewed labels.
const TRANSCODE_REASONS: [(&str, &str); 27] = [
    ("ContainerNotSupported", "Container not supported"),
    ("VideoCodecNotSupported", "Video codec not supported"),
    ("AudioCodecNotSupported", "Audio codec not supported"),
    ("SubtitleCodecNotSupported", "Subtitle codec not supported"),
    ("AudioIsExternal", "External audio"),
    (
        "SecondaryAudioNotSupported",
        "Secondary audio not supported",
    ),
    ("VideoProfileNotSupported", "Video profile not supported"),
    ("VideoLevelNotSupported", "Video level not supported"),
    (
        "VideoResolutionNotSupported",
        "Video resolution not supported",
    ),
    ("VideoBitDepthNotSupported", "Video bit depth not supported"),
    (
        "VideoFramerateNotSupported",
        "Video frame rate not supported",
    ),
    ("RefFramesNotSupported", "Reference frames not supported"),
    (
        "AnamorphicVideoNotSupported",
        "Anamorphic video not supported",
    ),
    (
        "InterlacedVideoNotSupported",
        "Interlaced video not supported",
    ),
    ("AudioChannelsNotSupported", "Audio channels not supported"),
    ("AudioProfileNotSupported", "Audio profile not supported"),
    (
        "AudioSampleRateNotSupported",
        "Audio sample rate not supported",
    ),
    ("AudioBitDepthNotSupported", "Audio bit depth not supported"),
    ("ContainerBitrateExceedsLimit", "Bitrate exceeds limit"),
    ("VideoBitrateNotSupported", "Video bitrate not supported"),
    ("AudioBitrateNotSupported", "Audio bitrate not supported"),
    ("UnknownVideoStreamInfo", "Unknown video stream info"),
    ("UnknownAudioStreamInfo", "Unknown audio stream info"),
    ("DirectPlayError", "Direct Play error"),
    ("VideoRangeTypeNotSupported", "Dynamic range not supported"),
    ("VideoCodecTagNotSupported", "Video codec tag not supported"),
    ("StreamCountExceedsLimit", "Stream count exceeds limit"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PlayMethod {
    #[default]
    Unknown,
    DirectPlay,
    DirectStream,
    Transcode,
}

impl PlayMethod {
    fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::DirectPlay => "Direct Play",
            Self::DirectStream => "Direct Stream",
            Self::Transcode => "Transcode",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TranscodeReasons(u32);

impl TranscodeReasons {
    fn parse_tokens(raw: &str) -> Self {
        let mut mask = 0u32;
        for token in raw.split(',') {
            let token = token.trim();
            if let Some(index) = TRANSCODE_REASONS
                .iter()
                .position(|&(name, _)| name.eq_ignore_ascii_case(token))
            {
                mask |= 1u32 << index;
            }
        }
        Self(mask)
    }

    fn parse_url(raw_url: &str) -> Self {
        let Ok(url) = Url::parse(raw_url) else {
            return Self::default();
        };
        let mut mask = 0u32;
        for (key, value) in url.query_pairs() {
            if !key.eq_ignore_ascii_case("transcodereasons")
                && !key.eq_ignore_ascii_case("transcodereason")
            {
                continue;
            }
            mask |= Self::parse_tokens(&value).0;
        }
        Self(mask)
    }

    fn format(self) -> Option<String> {
        if self.0 == 0 {
            return None;
        }
        let labels: Vec<&'static str> = TRANSCODE_REASONS
            .iter()
            .enumerate()
            .filter_map(|(index, &(_, label))| (self.0 & (1u32 << index) != 0).then_some(label))
            .collect();
        Some(labels.join(", "))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct SourceInfo {
    pub(super) method: PlayMethod,
    pub(super) transcode_reasons: TranscodeReasons,
    pub(super) capped_bitrate_mbps: Option<f64>,
    pub(super) source_bitrate_mbps: Option<f64>,
}

fn parse_strict_mbps(segment: &str) -> Option<f64> {
    let trimmed = segment.trim();
    if let Some(num) = trimmed.strip_suffix(" Mbps")
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && let Ok(val) = num.parse::<f64>()
        && val.is_finite()
        && val > 0.0
        && val <= 10_000.0
    {
        return Some(val);
    }
    if let Some(num) = trimmed.strip_suffix(" Kbps")
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && let Ok(val) = num.parse::<f64>()
        && val.is_finite()
        && val > 0.0
        && val <= 10_000_000.0
    {
        return Some(val / 1000.0);
    }
    None
}

fn parse_metadata(metadata: &str) -> (PlayMethod, Option<f64>) {
    let parts: Vec<&str> = metadata.split("  ·  ").map(str::trim).collect();
    let mut method = PlayMethod::Unknown;
    let mut method_index = None;
    for (index, &part) in parts.iter().enumerate() {
        if part == "DirectPlay" || part.starts_with("Direct Play") {
            method = PlayMethod::DirectPlay;
            method_index = Some(index);
            break;
        }
        if part == "DirectStream" || part.starts_with("Direct Stream") {
            method = PlayMethod::DirectStream;
            method_index = Some(index);
            break;
        }
        if part.starts_with("Transcode") {
            method = PlayMethod::Transcode;
            method_index = Some(index);
            break;
        }
    }
    let bitrate = if let Some(i) = method_index {
        match parts.get(i + 1).copied() {
            Some("Unknown") => None,
            Some(next) => parse_strict_mbps(next).or_else(|| {
                let end = parts.len().saturating_sub(1);
                parts
                    .get(i + 2..end)
                    .into_iter()
                    .flatten()
                    .find_map(|&part| parse_strict_mbps(part))
            }),
            None => None,
        }
    } else {
        parts.iter().find_map(|&part| parse_strict_mbps(part))
    };
    (method, bitrate)
}

impl SourceInfo {
    fn from_stream_parts(
        method: Option<&str>,
        url: Option<&str>,
        reason_codes: Option<&str>,
        bitrate_bps: Option<u64>,
        capped_bitrate_bps: Option<u64>,
        metadata: &str,
    ) -> Self {
        let (meta_method, meta_bitrate) = parse_metadata(metadata);
        let source_bitrate_mbps = meta_bitrate.or_else(|| {
            bitrate_bps
                .filter(|&b| b > 0)
                .map(|b| b as f64 / 1_000_000.0)
        });
        let capped_bitrate_mbps = capped_bitrate_bps
            .filter(|&b| b > 0)
            .map(|b| b as f64 / 1_000_000.0);
        let parsed_reasons = || {
            let from_field = reason_codes
                .map(TranscodeReasons::parse_tokens)
                .unwrap_or_default();
            if from_field.0 != 0 {
                from_field
            } else {
                url.map(TranscodeReasons::parse_url).unwrap_or_default()
            }
        };
        let (method, transcode_reasons) = match method {
            Some("DirectPlay") => (PlayMethod::DirectPlay, TranscodeReasons::default()),
            Some("DirectStream") => (PlayMethod::DirectStream, parsed_reasons()),
            Some("Transcode") => (PlayMethod::Transcode, parsed_reasons()),
            _ => (meta_method, TranscodeReasons::default()),
        };
        Self {
            method,
            transcode_reasons,
            capped_bitrate_mbps: capped_bitrate_mbps.filter(|_| method == PlayMethod::Transcode),
            source_bitrate_mbps,
        }
    }

    pub(super) fn from_parts(stream: Option<&jellyfin::Stream>, metadata: &str) -> Self {
        match stream {
            Some(stream) => Self::from_stream_parts(
                Some(stream.method),
                Some(&stream.url),
                stream.transcode_reason.as_deref(),
                stream.bitrate_bps,
                stream.capped_bitrate_bps,
                metadata,
            ),
            None => Self::from_stream_parts(None, None, None, None, None, metadata),
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pref_stats: bool,
    overlay_override: Option<bool>,
    sampling: bool,
    source: SourceInfo,
    source_latched: bool,
    telemetry: Option<Telemetry>,
}

impl State {
    pub(super) fn reset(&mut self) {
        self.overlay_override = None;
        self.sampling = false;
        self.source = SourceInfo::default();
        self.source_latched = false;
        self.telemetry = None;
    }

    pub(super) fn overlay_visible(&self, pref_stats: bool) -> bool {
        if pref_stats != self.pref_stats {
            pref_stats
        } else {
            self.overlay_override.unwrap_or(pref_stats)
        }
    }

    pub(super) fn sampling_active(&self) -> bool {
        self.sampling
    }

    pub(super) fn sync_preferences(
        &mut self,
        pref_stats: bool,
        pref_logging: bool,
        compact: bool,
        overlay_allowed: bool,
    ) -> (bool, bool) {
        let prev_visible = self.overlay_visible(self.pref_stats);
        let prev_telemetry = self.telemetry;
        if pref_stats != self.pref_stats {
            self.pref_stats = pref_stats;
            self.overlay_override = None;
        }
        let visible = self.overlay_visible(pref_stats);
        let want_sampling = (overlay_allowed && !compact && visible) || pref_logging;
        self.sampling = want_sampling;
        if !want_sampling {
            self.telemetry = None;
        }
        let changed = prev_visible != visible || prev_telemetry != self.telemetry;
        (want_sampling, changed)
    }

    pub(super) fn toggle_overlay(&mut self, pref_stats: bool) {
        let next = !self.overlay_visible(pref_stats);
        self.pref_stats = pref_stats;
        self.overlay_override = Some(next);
    }

    pub(super) fn hide_overlay(&mut self, pref_stats: bool) {
        self.pref_stats = pref_stats;
        self.overlay_override = Some(false);
    }

    pub(super) fn pause_sampling(&mut self, pref_logging: bool) -> bool {
        if !pref_logging {
            self.sampling = false;
            self.telemetry = None;
            return true;
        }
        false
    }

    pub(super) fn observe_source(&mut self, stream: Option<&jellyfin::Stream>, metadata: &str) {
        if stream.is_some() {
            self.source = SourceInfo::from_parts(stream, metadata);
            self.source_latched = true;
        } else if !self.source_latched && !metadata.is_empty() {
            self.source = SourceInfo::from_parts(None, metadata);
        } else if self.source_latched && self.source.source_bitrate_mbps.is_none() {
            let (_, bitrate) = parse_metadata(metadata);
            self.source.source_bitrate_mbps = bitrate;
        }
    }

    pub(super) fn resolved_source(
        &self,
        stream: Option<&jellyfin::Stream>,
        metadata: &str,
    ) -> SourceInfo {
        if stream.is_some() {
            SourceInfo::from_parts(stream, metadata)
        } else if self.source_latched {
            let mut source = self.source;
            if source.source_bitrate_mbps.is_none() {
                source.source_bitrate_mbps = parse_metadata(metadata).1;
            }
            source
        } else {
            SourceInfo::from_parts(None, metadata)
        }
    }

    pub(super) fn update_telemetry(&mut self, incoming: Option<Telemetry>) -> bool {
        let next = if self.sampling { incoming } else { None };
        if self.telemetry == next {
            false
        } else {
            self.telemetry = next;
            true
        }
    }
}

fn format_transcode_reason(source: SourceInfo) -> String {
    match source.method {
        PlayMethod::DirectPlay => "None".into(),
        PlayMethod::DirectStream => source
            .transcode_reasons
            .format()
            .unwrap_or_else(|| "Container remux".into()),
        PlayMethod::Transcode => {
            let cap = source
                .capped_bitrate_mbps
                .filter(|&v| v.is_finite() && v > 0.0);
            match (source.transcode_reasons.format(), cap) {
                (Some(reasons), Some(cap)) => format!("{reasons} (Auto cap {cap:.1} Mbps)"),
                (Some(reasons), None) => reasons,
                (None, Some(cap)) => format!("Auto bandwidth cap ({cap:.1} Mbps)"),
                (None, None) => "Unknown".into(),
            }
        }
        PlayMethod::Unknown => "Unknown".into(),
    }
}

fn format_video_codec(telemetry: Option<Telemetry>) -> String {
    let Some(t) = telemetry else {
        return "Unknown".into();
    };
    if t.video_codec == VideoCodec::Unknown {
        return "Unknown".into();
    }
    match t.video_bit_depth {
        Some(bits) => format!("{} ({bits}-bit)", t.video_codec.label()),
        None => t.video_codec.label().into(),
    }
}

fn format_frame_rate(fps: Option<f64>) -> String {
    let Some(fps) = fps.filter(|&v| v.is_finite() && v > 0.0 && v <= 1000.0) else {
        return "Unknown".into();
    };
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.005 {
        format!("{rounded:.0} fps")
    } else if (fps * 100.0 - (fps * 100.0).round()).abs() < 0.05 {
        format!("{fps:.2} fps")
    } else {
        format!("{fps:.3} fps")
    }
}

fn format_throughput(bps: Option<f64>) -> String {
    let Some(bps) = bps.filter(|&v| v.is_finite() && v >= 0.0) else {
        return "Unknown".into();
    };
    if bps >= 1_000_000.0 {
        format!("{:.1} Mbps", bps / 1_000_000.0)
    } else if bps > 0.0 {
        format!("{:.0} Kbps", (bps / 1_000.0).max(1.0))
    } else {
        "0.0 Mbps".into()
    }
}

fn format_source_bitrate(mbps: Option<f64>) -> String {
    match mbps.filter(|&v| v.is_finite() && v > 0.0) {
        Some(v) => format!("{v:.1} Mbps"),
        None => "Unknown".into(),
    }
}

fn format_buffered(telemetry: Option<Telemetry>) -> String {
    let Some(t) = telemetry else {
        return "Unknown".into();
    };
    let Some(secs) = t
        .buffered_duration_secs
        .filter(|&v| v.is_finite() && v >= 0.0)
    else {
        return "Unknown".into();
    };
    if t.paused_for_cache {
        format!("{secs:.1} s (buffering)")
    } else {
        format!("{secs:.1} s")
    }
}

fn format_dropped_frames(telemetry: Option<Telemetry>) -> String {
    let Some(t) = telemetry else {
        return "Unknown".into();
    };
    match (t.decoder_dropped_frames, t.output_dropped_frames) {
        (Some(dec), Some(vo)) => {
            format!("{} (decoder {dec}, output {vo})", dec.saturating_add(vo))
        }
        (Some(dec), None) => format!("{dec} (decoder {dec}, output unknown)"),
        (None, Some(vo)) => format!("{vo} (decoder unknown, output {vo})"),
        (None, None) => "Unknown".into(),
    }
}

fn format_av_sync(secs: Option<f64>) -> String {
    let Some(secs) = secs.filter(|v| v.is_finite()) else {
        return "Unknown".into();
    };
    let ms = secs * 1000.0;
    if ms.abs() < 0.05 {
        "0.0 ms".into()
    } else {
        format!("{ms:+.1} ms")
    }
}

pub(super) fn rows(
    source: SourceInfo,
    telemetry: Option<Telemetry>,
) -> [(&'static str, String); 14] {
    [
        ("Playback method", source.method.label().into()),
        ("Transcode reason", format_transcode_reason(source)),
        ("Video codec", format_video_codec(telemetry)),
        (
            "Audio codec",
            telemetry
                .map_or("Unknown", |t| t.audio_codec.label())
                .into(),
        ),
        (
            "Hardware decoder",
            telemetry.map_or("Unknown", |t| t.hwdec.label()).into(),
        ),
        (
            "Resolution",
            telemetry
                .and_then(|t| t.resolution)
                .map_or_else(|| "Unknown".into(), |(w, h)| format!("{w} × {h}")),
        ),
        (
            "Frame rate",
            format_frame_rate(telemetry.and_then(|t| t.frame_rate)),
        ),
        (
            "Source HDR",
            telemetry.map_or("Unknown", |t| t.source_hdr.label()).into(),
        ),
        (
            "Display output",
            telemetry
                .map_or("Unknown", |t| t.display_output.label())
                .into(),
        ),
        (
            "Network throughput",
            format_throughput(telemetry.and_then(|t| t.network_throughput_bps)),
        ),
        (
            "Source bitrate",
            format_source_bitrate(source.source_bitrate_mbps),
        ),
        ("Buffered duration", format_buffered(telemetry)),
        ("Dropped frames", format_dropped_frames(telemetry)),
        (
            "A/V sync",
            format_av_sync(telemetry.and_then(|t| t.av_sync_secs)),
        ),
    ]
}

pub(super) fn format_redacted(source: SourceInfo, telemetry: Option<Telemetry>) -> String {
    rows(source, telemetry)
        .into_iter()
        .map(|(label, value)| format!("{label}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Playback {
    /// Returns a redacted, non-identifying playback diagnostics summary for
    /// manual troubleshooting export, or `None` when diagnostics are off or
    /// nothing is playing.
    pub fn redacted_stats(&self) -> Option<String> {
        if !self.stats.sampling_active() {
            return None;
        }
        if self.engine.is_none() && self.stats.telemetry.is_none() {
            return None;
        }
        let source = self
            .stats
            .resolved_source(self.stream.as_ref(), &self.metadata);
        Some(format_redacted(source, self.stats.telemetry))
    }

    pub(super) fn stats_visible(&self, pref_stats: bool) -> bool {
        self.stats.overlay_visible(pref_stats)
    }

    pub(super) fn sync_stats(
        &mut self,
        pref_stats: bool,
        pref_logging: bool,
        compact: bool,
    ) -> bool {
        let overlay_allowed = !self.screening.pre_show() && !self.screening.in_break();
        let (want_sampling, changed) =
            self.stats
                .sync_preferences(pref_stats, pref_logging, compact, overlay_allowed);
        if let Some(engine) = &self.engine {
            engine.set_stats_enabled(want_sampling);
        }
        changed
    }

    pub(super) fn pause_stats_sampling(&mut self, pref_logging: bool) {
        if self.stats.pause_sampling(pref_logging)
            && let Some(engine) = &self.engine
        {
            engine.set_stats_enabled(false);
        }
    }
}

impl Session {
    pub(super) fn sync_watch_stats(&mut self) -> bool {
        let prefs = self.preferences.snapshot();
        let compact = self.shell.is_compact();
        self.watch
            .sync_stats(prefs.stats_enabled, prefs.logging_enabled, compact)
    }

    pub(super) fn toggle_stats_overlay(&mut self, cx: &mut Context<Self>) {
        let pref_stats = self.preferences.snapshot().stats_enabled;
        self.watch.stats.toggle_overlay(pref_stats);
        self.sync_watch_stats();
        self.watch.show();
        cx.notify();
    }

    pub(super) fn hide_stats_overlay(&mut self, cx: &mut Context<Self>) {
        let pref_stats = self.preferences.snapshot().stats_enabled;
        self.watch.stats.hide_overlay(pref_stats);
        self.sync_watch_stats();
        cx.notify();
    }

    pub(super) fn stats_overlay(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let watch = &self.watch;
        let source = watch
            .stats
            .resolved_source(watch.stream.as_ref(), &watch.metadata);
        let wide = w.viewport_size().width >= px(840.);
        let (panel_width, label_width) = if wide { (340., 128.) } else { (232., 104.) };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .pb(px(4.))
            .border_b_1()
            .border_color(rgba(0xffffff1a))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .child("Stats for Nerds"),
            )
            .child(
                transport::icon("hide-stats", "Hide Stats for Nerds", CLOSE_ICON)
                    .on_click(cx.listener(|v, _, _, cx| v.hide_stats_overlay(cx))),
            );

        let mut list = div().flex().flex_col().gap(px(2.));
        for (index, (label, value)) in rows(source, watch.stats.telemetry).into_iter().enumerate() {
            list = list.child(
                div()
                    .id(("stats-row", index))
                    .role(Role::Group)
                    .aria_label(format!("{label}: {value}"))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .child(
                        div()
                            .w(px(label_width))
                            .flex_none()
                            .text_color(white().opacity(0.68))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family("Geist Mono")
                            .text_color(white().opacity(0.95))
                            .child(value),
                    ),
            );
        }

        div()
            .id("stats-for-nerds")
            .debug_selector(|| "stats-for-nerds".into())
            .accessibility_id("stats-for-nerds")
            .role(Role::Group)
            .aria_label("Stats for Nerds")
            .absolute()
            .top(px(64.))
            .left(px(18.))
            .w(px(panel_width))
            .rounded(px(10.))
            .bg(rgba(0x0d0f15db))
            .border_1()
            .border_color(rgba(0xffffff26))
            .px(px(12.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_color(white())
            .block_mouse_except_scroll()
            .child(header)
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{AudioCodec, DisplayOutput, HwDec, SourceHdr};

    #[test]
    fn source_info_extracts_method_allowlisted_reasons_and_bitrate_without_leaks() {
        let direct = SourceInfo::from_stream_parts(
            Some("DirectPlay"),
            Some("https://home.example.internal/Videos/abc/stream?Static=true&api_key=SECRET"),
            None,
            Some(24_500_000),
            None,
            "2024  ·  Direct Play · Original  ·  24.5 Mbps  ·  Alice Private NAS",
        );
        assert_eq!(direct.method, PlayMethod::DirectPlay);
        assert_eq!(direct.transcode_reasons, TranscodeReasons::default());
        assert_eq!(direct.source_bitrate_mbps, Some(24.5));
        let direct_text = format_redacted(direct, None);
        assert!(direct_text.contains("Playback method: Direct Play"));
        assert!(direct_text.contains("Transcode reason: None"));
        assert!(direct_text.contains("Source bitrate: 24.5 Mbps"));
        for forbidden in [
            "Alice Private NAS",
            "home.example.internal",
            "SECRET",
            "2024",
        ] {
            assert!(!direct_text.contains(forbidden));
        }

        let remux = SourceInfo::from_stream_parts(
            Some("DirectStream"),
            Some("https://private.lan/Videos/123/stream.ts"),
            None,
            Some(19_200_000),
            None,
            "2024  ·  Direct Stream · Remux  ·  Unknown  ·  Bob Server",
        );
        assert_eq!(remux.method, PlayMethod::DirectStream);
        assert_eq!(remux.source_bitrate_mbps, Some(19.2));
        let remux_text = format_redacted(remux, None);
        assert!(remux_text.contains("Playback method: Direct Stream"));
        assert!(remux_text.contains("Transcode reason: Container remux"));
        assert!(remux_text.contains("Source bitrate: 19.2 Mbps"));

        let transcode = SourceInfo::from_stream_parts(
            Some("Transcode"),
            Some(
                "https://private.lan/Videos/123/stream.ts?TranscodeReasons=ContainerBitrateExceedsLimit,AudioCodecNotSupported,CustomSecretReason&Token=XYZ",
            ),
            None,
            None,
            Some(12_000_000),
            "2025  ·  Transcode · Auto 12.0 Mbps  ·  58.4 Mbps  ·  Bob Server",
        );
        assert_eq!(transcode.method, PlayMethod::Transcode);
        assert_eq!(transcode.source_bitrate_mbps, Some(58.4));
        let transcode_text = format_redacted(transcode, None);
        assert!(transcode_text.contains("Playback method: Transcode"));
        assert!(transcode_text.contains(
            "Transcode reason: Audio codec not supported, Bitrate exceeds limit (Auto cap 12.0 Mbps)"
        ));
        for forbidden in ["CustomSecretReason", "private.lan", "XYZ", "Bob Server"] {
            assert!(!transcode_text.contains(forbidden));
        }

        // Server reason_codes field is allowlisted independently from URL parsing.
        let field_reason = SourceInfo::from_stream_parts(
            Some("Transcode"),
            None,
            Some("VideoCodecNotSupported,InjectedServerHost"),
            None,
            None,
            "2025  ·  Transcode · Source  ·  14.0 Mbps  ·  Bob Server",
        );
        let field_text = format_redacted(field_reason, None);
        assert!(field_text.contains("Transcode reason: Video codec not supported"));
        assert!(!field_text.contains("InjectedServerHost"));

        // Unknown transcode reason displays Unknown instead of raw query text.
        let unlabelled = SourceInfo::from_stream_parts(
            Some("Transcode"),
            Some("https://private.lan/Videos/123/stream.ts?TranscodeReasons=ArbitraryInternalText"),
            None,
            None,
            None,
            "2025  ·  Transcode · Source  ·  Unknown  ·  99.9 Mbps",
        );
        assert_eq!(unlabelled.source_bitrate_mbps, None);
        let unlabelled_text = format_redacted(unlabelled, None);
        assert!(unlabelled_text.contains("Transcode reason: Unknown"));
        assert!(unlabelled_text.contains("Source bitrate: Unknown"));
        assert!(!unlabelled_text.contains("ArbitraryInternalText"));
        assert!(!unlabelled_text.contains("99.9 Mbps"));

        // Metadata fallback parses Direct Play · Original and Direct Stream · Remux.
        let with_quality = SourceInfo::from_parts(
            None,
            "2023  ·  Direct Play · Original  ·  31.2 Mbps  ·  Living Room",
        );
        assert_eq!(with_quality.method, PlayMethod::DirectPlay);
        assert_eq!(with_quality.source_bitrate_mbps, Some(31.2));

        let meta_remux = SourceInfo::from_parts(
            None,
            "2023  ·  Direct Stream · Remux  ·  16.4 Mbps  ·  Living Room",
        );
        assert_eq!(meta_remux.method, PlayMethod::DirectStream);
        assert_eq!(meta_remux.source_bitrate_mbps, Some(16.4));
    }

    #[test]
    fn formatting_covers_all_design_system_fields_and_unknown_fallbacks() {
        let empty = format_redacted(SourceInfo::default(), None);
        for label in [
            "Playback method: Unknown",
            "Transcode reason: Unknown",
            "Video codec: Unknown",
            "Audio codec: Unknown",
            "Hardware decoder: Unknown",
            "Resolution: Unknown",
            "Frame rate: Unknown",
            "Source HDR: Unknown",
            "Display output: Unknown",
            "Network throughput: Unknown",
            "Source bitrate: Unknown",
            "Buffered duration: Unknown",
            "Dropped frames: Unknown",
            "A/V sync: Unknown",
        ] {
            assert!(empty.contains(label), "missing fallback line: {label}");
        }

        let source = SourceInfo {
            method: PlayMethod::DirectPlay,
            transcode_reasons: TranscodeReasons::default(),
            capped_bitrate_mbps: None,
            source_bitrate_mbps: Some(58.4),
        };
        let telemetry = Telemetry {
            video_codec: VideoCodec::Hevc,
            video_bit_depth: Some(10),
            audio_codec: AudioCodec::TrueHd,
            hwdec: HwDec::D3d11vaCopy,
            resolution: Some((3840, 2160)),
            frame_rate: Some(23.976023976),
            source_hdr: SourceHdr::Hdr10PqBt2020,
            display_output: DisplayOutput::SdrToneMapped,
            network_throughput_bps: Some(64_200_000.0),
            buffered_duration_secs: Some(14.2),
            paused_for_cache: false,
            decoder_dropped_frames: Some(1),
            output_dropped_frames: Some(2),
            av_sync_secs: Some(-0.0024),
        };
        let full = format_redacted(source, Some(telemetry));
        for expected in [
            "Playback method: Direct Play",
            "Transcode reason: None",
            "Video codec: HEVC (10-bit)",
            "Audio codec: TrueHD",
            "Hardware decoder: D3D11VA (copy)",
            "Resolution: 3840 × 2160",
            "Frame rate: 23.976 fps",
            "Source HDR: HDR (PQ / BT.2020)",
            "Display output: SDR (tone-mapped)",
            "Network throughput: 64.2 Mbps",
            "Source bitrate: 58.4 Mbps",
            "Buffered duration: 14.2 s",
            "Dropped frames: 3 (decoder 1, output 2)",
            "A/V sync: -2.4 ms",
        ] {
            assert!(full.contains(expected), "missing line: {expected}\n{full}");
        }

        assert_eq!(format_frame_rate(Some(24.0)), "24 fps");
        assert_eq!(format_frame_rate(Some(29.97)), "29.97 fps");
        assert_eq!(format_throughput(Some(640_000.0)), "640 Kbps");
        assert_eq!(format_throughput(Some(0.0)), "0.0 Mbps");
        assert_eq!(format_av_sync(Some(-0.00001)), "0.0 ms");
        assert_eq!(format_av_sync(Some(0.0015)), "+1.5 ms");
        assert_eq!(
            format_buffered(Some(Telemetry {
                buffered_duration_secs: Some(0.4),
                paused_for_cache: true,
                ..Default::default()
            })),
            "0.4 s (buffering)"
        );
    }

    #[test]
    fn state_sync_enforces_opt_in_and_stops_sampling_when_hidden_or_compact() {
        let mut state = State::default();
        assert!(!state.overlay_visible(false));
        assert!(!state.sampling_active());

        // Off by default: no sampling.
        let (sampling, _) = state.sync_preferences(false, false, false, true);
        assert!(!sampling && !state.sampling_active());

        // Enabling Stats for Nerds enables sampling in normal player.
        let (sampling, changed) = state.sync_preferences(true, false, false, true);
        assert!(sampling && changed && state.overlay_visible(true));
        assert!(state.update_telemetry(Some(Telemetry {
            video_codec: VideoCodec::Av1,
            ..Default::default()
        })));

        // Switching to Compact hides overlay and stops sampling when logging is off.
        let (sampling, _) = state.sync_preferences(true, false, true, true);
        assert!(!sampling && !state.sampling_active() && state.telemetry.is_none());

        // Expanding back to Normal resumes sampling.
        let (sampling, _) = state.sync_preferences(true, false, false, true);
        assert!(sampling && state.sampling_active());

        // Hiding the overlay stops extra sampling immediately.
        state.hide_overlay(true);
        let (sampling, _) = state.sync_preferences(true, false, false, true);
        assert!(!state.overlay_visible(true) && !sampling && !state.sampling_active());

        // Opt-in logging keeps sampling active without showing the overlay.
        let (sampling, _) = state.sync_preferences(false, true, true, true);
        assert!(!state.overlay_visible(false) && sampling && state.sampling_active());

        // Disabling logging stops sampling and clears telemetry.
        assert!(state.update_telemetry(Some(Telemetry {
            video_codec: VideoCodec::H264,
            ..Default::default()
        })));
        let (sampling, _) = state.sync_preferences(false, false, false, true);
        assert!(!sampling && state.telemetry.is_none());

        // Settings change overrides prior local hide.
        state.hide_overlay(false);
        assert!(state.overlay_visible(true));
        let (sampling, _) = state.sync_preferences(true, false, false, true);
        assert!(sampling && state.overlay_visible(true));

        state.reset();
        assert!(!state.sampling_active() && state.telemetry.is_none());
    }

    #[gpui::test]
    fn redacted_stats_is_none_by_default_and_never_exports_identifying_fields(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.watch.title = "Secret Family Vacation".into();
                v.watch.metadata =
                    "2024  ·  Direct Play  ·  18.5 Mbps  ·  Private Home Jellyfin".into();
                v.watch.identity = Some(("server-secret-id".into(), "item-secret-id".into()));
                assert!(v.watch.redacted_stats().is_none());

                v.watch.sync_stats(false, true, false);
                v.watch.stats.update_telemetry(Some(Telemetry {
                    video_codec: VideoCodec::Hevc,
                    video_bit_depth: Some(10),
                    audio_codec: AudioCodec::Flac,
                    hwdec: HwDec::Software,
                    resolution: Some((1920, 1080)),
                    frame_rate: Some(24.0),
                    source_hdr: SourceHdr::Sdr,
                    display_output: DisplayOutput::Sdr,
                    network_throughput_bps: Some(32_000_000.0),
                    buffered_duration_secs: Some(8.5),
                    paused_for_cache: false,
                    decoder_dropped_frames: Some(0),
                    output_dropped_frames: Some(0),
                    av_sync_secs: Some(0.0002),
                }));
                let report = v.watch.redacted_stats().expect("redacted stats");
                assert!(report.contains("Playback method: Direct Play"));
                assert!(report.contains("Video codec: HEVC (10-bit)"));
                assert!(report.contains("Audio codec: FLAC"));
                assert!(report.contains("Source bitrate: 18.5 Mbps"));
                for forbidden in [
                    "Secret Family Vacation",
                    "Private Home Jellyfin",
                    "server-secret-id",
                    "item-secret-id",
                    "2024",
                ] {
                    assert!(
                        !report.contains(forbidden),
                        "redacted_stats leaked {forbidden}: {report}"
                    );
                }

                // Turning off both stats and logging disables export.
                v.watch.sync_stats(false, false, false);
                assert!(v.watch.redacted_stats().is_none());

                // Ending playback clears stats too.
                v.watch.sync_stats(true, false, false);
                v.watch.stats.update_telemetry(Some(Telemetry::default()));
                assert!(v.watch.redacted_stats().is_some());
                v.watch.take_session();
                assert!(v.watch.redacted_stats().is_none());
            });
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn normal_player_overlay_is_opt_in_dismissible_and_hidden_in_compact(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let draw = |vcx: &mut gpui::VisualTestContext| vcx.update(|w, app| w.draw(app).clear(app));
        vcx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                let pixels = image::RgbaImage::from_raw(16, 9, vec![255; 16 * 9 * 4]).unwrap();
                v.watch.image = Some(Arc::new(RenderImage::new(smallvec::SmallVec::from_elem(
                    image::Frame::new(pixels),
                    1,
                ))));
                v.watch.title = "Private Feature".into();
                v.watch.metadata =
                    "2025  ·  Direct Play  ·  31.2 Mbps  ·  Hidden Server Name".into();
                v.watch.state.paused = true;
                v.page = PageId::Player;
                cx.notify();
            });
        });
        draw(vcx);

        // Off by default; toggle button is available in the normal player footer.
        assert!(vcx.debug_bounds("stats-for-nerds").is_none());
        let toggle = vcx.debug_bounds("stats-toggle").unwrap().center();
        vcx.simulate_click(toggle, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("stats-for-nerds").is_some());
        vcx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Stats for Nerds"));
            assert!(tree.contains("Playback method: Direct Play"));
            assert!(tree.contains("Source bitrate: 31.2 Mbps"));
            assert!(tree.contains("Video codec: Unknown"));
        });

        // Clicking Hide stops sampling and dismisses the overlay.
        let close = vcx.debug_bounds("hide-stats").unwrap().center();
        vcx.simulate_click(close, Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("stats-for-nerds").is_none());
        assert!(view.read_with(vcx, |v, _| !v.watch.stats.sampling_active()));

        // Enabling the preference shows the overlay in normal mode.
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.edit_preferences(|s| s.stats_enabled = true, cx);
                v.sync_watch_stats();
                cx.notify();
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("stats-for-nerds").is_some());

        // Switching to Compact hides the overlay and toggle button.
        vcx.update(|w, app| {
            assert!(view.update(app, |v, cx| v.dispatch_shell_action(
                ShellAction::Compact,
                w,
                cx
            )));
        });
        vcx.simulate_resize(COMPACT_SIZE);
        draw(vcx);
        assert!(vcx.debug_bounds("stats-for-nerds").is_none());
        assert!(vcx.debug_bounds("stats-toggle").is_none());
        vcx.update(|_, app| {
            view.update(app, |v, _| {
                v.sync_watch_stats();
                assert!(!v.watch.stats.sampling_active());
            });
        });
    }
}
