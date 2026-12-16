//! Auto vs Original Quality bitrate budgeting, observed sustained throughput
//! history, same-server lower-bitrate recommendations, and safe transcode
//! reason code sanitization.
use super::Source;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// Reserve 25% throughput headroom above average source bitrate for VBR peaks.
pub(super) const HEADROOM_FACTOR: f64 = 0.75;
/// Extra caution factor when only short burst observations are available.
pub(super) const BURST_CAUTION_FACTOR: f64 = 0.70;
/// Minimum single-transfer duration to classify an observation as sustained.
pub(super) const SUSTAINED_MIN_DURATION: Duration = Duration::from_millis(500);
/// Minimum transfer bytes across observations to classify fast links as sustained.
pub(super) const SUSTAINED_MIN_BYTES: u64 = 2 * 1024 * 1024;
/// Minimum bytes required to ignore tiny header/RTT jitter.
pub(super) const MIN_SAMPLE_BYTES: u64 = 64 * 1024;
/// Lower bound for negotiated Auto streaming bitrate (500 kbps).
pub(super) const MIN_AUTO_BITRATE_BPS: u64 = 500_000;
/// Upper bound accepted by Jellyfin's 32-bit signed MaxStreamingBitrate field.
pub(super) const MAX_STREAMING_BITRATE_BPS: u64 = i32::MAX as u64;
/// Initial on-demand probe transfer size (1 MiB).
pub(super) const INITIAL_PROBE_BYTES: u64 = 1024 * 1024;
/// Follow-up sustained probe size bounds (2 MiB ..= 8 MiB).
pub(super) const MIN_SUSTAINED_PROBE_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const MAX_SUSTAINED_PROBE_BYTES: u64 = 8 * 1024 * 1024;
/// Hard ceiling on bytes read from any single BitrateTest response (16 MiB).
pub(super) const MAX_PROBE_READ_BYTES: u64 = 16 * 1024 * 1024;
/// Target transfer window for the sustained follow-up probe (~1.1 s).
pub(super) const TARGET_PROBE_SECONDS: f64 = 1.1;
/// Retain per-server throughput samples for the active network for 30 minutes.
pub(super) const HISTORY_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_SAMPLES: usize = 16;

/// Allowlist of canonical Jellyfin `TranscodeReason` codes.
/// Unknown or server-invented strings are dropped so URLs, tokens, or titles can
/// never enter `Stream.transcode_reason` or UI notices.
const KNOWN_TRANSCODE_REASONS: &[&str] = &[
    "ContainerNotSupported",
    "VideoCodecNotSupported",
    "AudioCodecNotSupported",
    "SubtitleCodecNotSupported",
    "AudioIsExternal",
    "SecondaryAudioNotSupported",
    "VideoProfileNotSupported",
    "VideoLevelNotSupported",
    "VideoResolutionNotSupported",
    "VideoBitDepthNotSupported",
    "VideoFramerateNotSupported",
    "RefFramesNotSupported",
    "AnamorphicVideoNotSupported",
    "InterlacedVideoNotSupported",
    "AudioChannelsNotSupported",
    "AudioProfileNotSupported",
    "AudioSampleRateNotSupported",
    "AudioBitDepthNotSupported",
    "ContainerBitrateExceedsLimit",
    "VideoBitrateNotSupported",
    "AudioBitrateNotSupported",
    "UnknownVideoStreamInfo",
    "UnknownAudioStreamInfo",
    "DirectPlayError",
    "VideoRangeTypeNotSupported",
    "VideoRangeNotSupported",
    "VideoCodecTagNotSupported",
    "StreamCountExceedsLimit",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QualityMode {
    #[default]
    Auto,
    Original,
}

impl QualityMode {
    pub fn from_original_quality(original_quality: bool) -> Self {
        if original_quality {
            Self::Original
        } else {
            Self::Auto
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Original => "Original Quality",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeError {
    Offline,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThroughputSample {
    pub bytes: u64,
    pub duration: Duration,
    pub bps: f64,
    pub recorded_at: Instant,
}

impl ThroughputSample {
    pub fn is_sustained(&self) -> bool {
        self.duration >= SUSTAINED_MIN_DURATION
            || (self.bytes >= SUSTAINED_MIN_BYTES && self.duration >= Duration::from_millis(100))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThroughputEstimate {
    pub sustained_bps: f64,
    pub sustained: bool,
    pub measured_at: Instant,
}

impl ThroughputEstimate {
    pub fn mbps(&self) -> f64 {
        self.sustained_bps / 1_000_000.0
    }

    /// Safe average source bitrate budget with peak headroom (and burst caution
    /// when only short probes have been observed).
    pub fn safe_bitrate_bps(&self) -> u64 {
        let factor = if self.sustained {
            HEADROOM_FACTOR
        } else {
            HEADROOM_FACTOR * BURST_CAUTION_FACTOR
        };
        // Round once to whole bits per second after applying both margins.
        let safe = (self.sustained_bps * factor).round();
        if !safe.is_finite() || safe <= 0.0 {
            0
        } else {
            (safe as u64).min(MAX_STREAMING_BITRATE_BPS)
        }
    }

    /// Clamped streaming bitrate cap for Jellyfin `PlaybackInfo` in Auto mode.
    pub fn negotiated_cap_bps(&self) -> u64 {
        self.safe_bitrate_bps()
            .clamp(MIN_AUTO_BITRATE_BPS, MAX_STREAMING_BITRATE_BPS)
    }

    pub fn format_dated(&self, now: Instant) -> String {
        let age = format_age(now.saturating_duration_since(self.measured_at));
        if self.sustained {
            format!("≈ {:.1} Mbps sustained · {age}", self.mbps())
        } else {
            format!("≈ {:.1} Mbps (brief check) · {age}", self.mbps())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProbeState {
    Measuring,
    Measured(ThroughputEstimate),
    Unknown,
    Offline,
}

#[derive(Clone, Debug, Default)]
pub struct ThroughputHistory {
    samples: Vec<ThroughputSample>,
}

impl ThroughputHistory {
    /// Record an observed network transfer. Ignored when `active_transfer` is
    /// false (e.g. full cache, manual pause, seek or break) or when the sample
    /// is too small to represent sustained network throughput.
    pub fn record(&mut self, sample: ThroughputSample, active_transfer: bool) -> bool {
        if !active_transfer
            || sample.bytes < MIN_SAMPLE_BYTES
            || sample.duration.is_zero()
            || !sample.bps.is_finite()
            || sample.bps <= 0.0
        {
            return false;
        }
        self.samples.push(sample);
        if self.samples.len() > MAX_SAMPLES {
            let extra = self.samples.len() - MAX_SAMPLES;
            self.samples.drain(..extra);
        }
        true
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn estimate(&self, now: Instant) -> Option<ThroughputEstimate> {
        let recent: Vec<&ThroughputSample> = self
            .samples
            .iter()
            .filter(|s| now.saturating_duration_since(s.recorded_at) <= HISTORY_TTL)
            .collect();
        if recent.is_empty() {
            return None;
        }

        let sustained_only: Vec<&ThroughputSample> = recent
            .iter()
            .copied()
            .filter(|s| s.is_sustained())
            .collect();
        let (pool, sustained) = if !sustained_only.is_empty() {
            let start = sustained_only.len().saturating_sub(6);
            (&sustained_only[start..], true)
        } else {
            let start = recent.len().saturating_sub(6);
            let slice = &recent[start..];
            let total_bytes: u64 = slice.iter().map(|s| s.bytes).sum();
            let total_duration: Duration = slice.iter().map(|s| s.duration).sum();
            let cumulative_sustained = slice.len() >= 2
                && (total_bytes >= SUSTAINED_MIN_BYTES || total_duration >= SUSTAINED_MIN_DURATION);
            (slice, cumulative_sustained)
        };

        let mut ewma = pool[0].bps;
        for sample in &pool[1..] {
            // React quickly to genuine slowdowns; ramp up cautiously on spikes.
            let alpha = if sample.bps < ewma { 0.65 } else { 0.30 };
            ewma += alpha * (sample.bps - ewma);
        }

        let mut sorted: Vec<f64> = pool.iter().map(|s| s.bps).collect();
        sorted.sort_by(f64::total_cmp);
        let stat_cap = match sorted.len() {
            1 => sorted[0],
            2 => {
                if sorted[1] > sorted[0] * 1.25 {
                    sorted[0]
                } else {
                    0.5 * (sorted[0] + sorted[1])
                }
            }
            n => sorted[(n - 1) / 2],
        };

        let mut conservative = ewma.min(stat_cap);
        let latest = pool[pool.len() - 1].bps;
        if latest < conservative * 0.85 {
            conservative = latest;
        }

        Some(ThroughputEstimate {
            sustained_bps: conservative,
            sustained,
            measured_at: pool[pool.len() - 1].recorded_at,
        })
    }
}

#[derive(Clone, Debug, Default)]
struct ServerHistory {
    history: ThroughputHistory,
    last_error: Option<ProbeError>,
    measuring: bool,
}

/// Per-server/per-account throughput tracker keyed by `Server.id` (`"{server}:{user}"`).
#[derive(Clone, Debug, Default)]
pub struct ThroughputTracker {
    servers: HashMap<String, ServerHistory>,
}

impl ThroughputTracker {
    pub fn begin_measure(&mut self, server_id: &str, clear_history: bool) {
        let entry = self.servers.entry(server_id.to_owned()).or_default();
        if clear_history {
            entry.history.clear();
        }
        entry.last_error = None;
        entry.measuring = true;
    }

    pub fn finish_measure(
        &mut self,
        server_id: &str,
        result: Result<Vec<ThroughputSample>, ProbeError>,
        now: Instant,
    ) {
        let entry = self.servers.entry(server_id.to_owned()).or_default();
        entry.measuring = false;
        match result {
            Ok(samples) => {
                let mut recorded = false;
                for sample in samples {
                    recorded |= entry.history.record(sample, true);
                }
                if recorded && entry.history.estimate(now).is_some() {
                    entry.last_error = None;
                } else if entry.history.estimate(now).is_none() {
                    entry.last_error = Some(ProbeError::Unknown);
                }
            }
            Err(err) => {
                entry.last_error = Some(err);
                if err == ProbeError::Offline {
                    entry.history.clear();
                }
            }
        }
    }

    pub fn cancel_measuring(&mut self) {
        for entry in self.servers.values_mut() {
            entry.measuring = false;
        }
    }

    pub fn any_measuring(&self) -> bool {
        self.servers.values().any(|entry| entry.measuring)
    }

    pub fn has_fresh_estimate(&self, server_id: &str, now: Instant, max_age: Duration) -> bool {
        self.estimate(server_id, now).is_some_and(|est| {
            est.sustained && now.saturating_duration_since(est.measured_at) <= max_age
        })
    }

    pub fn state(&self, server_id: &str, now: Instant) -> ProbeState {
        let Some(entry) = self.servers.get(server_id) else {
            return ProbeState::Unknown;
        };
        if entry.measuring {
            return ProbeState::Measuring;
        }
        if entry.last_error == Some(ProbeError::Offline) {
            return ProbeState::Offline;
        }
        if let Some(estimate) = entry.history.estimate(now) {
            return ProbeState::Measured(estimate);
        }
        ProbeState::Unknown
    }

    /// Highlight one measured connection with a source inside its safe budget.
    /// Keep the caller's order and indices stable while speed probes finish.
    pub(crate) fn recommended_source<'a>(
        &self,
        copies: impl Iterator<Item = (usize, &'a str, &'a [Source])>,
        now: Instant,
    ) -> Option<(usize, usize)> {
        copies
            .filter_map(|(copy, server, sources)| {
                let ProbeState::Measured(estimate) = self.state(server, now) else {
                    return None;
                };
                let budget = estimate.safe_bitrate_bps();
                let (bps, version) = sources
                    .iter()
                    .enumerate()
                    .filter_map(|(i, source)| Some((source.bitrate_bps?, i)))
                    .filter(|&(bps, _)| bps > 0 && bps <= budget)
                    .max_by_key(|&(bps, _)| bps)?;
                Some(((budget, bps), (copy, version)))
            })
            .max_by_key(|&(rank, _)| rank)
            .map(|(_, choice)| choice)
    }

    pub fn estimate(&self, server_id: &str, now: Instant) -> Option<ThroughputEstimate> {
        let entry = self.servers.get(server_id)?;
        if entry.last_error == Some(ProbeError::Offline) {
            return None;
        }
        entry.history.estimate(now)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamRequest {
    pub mode: QualityMode,
    /// Optional local bandwidth cap (in bps) derived from observed sustained throughput.
    /// Ignored in `QualityMode::Original`.
    pub max_bitrate_bps: Option<u64>,
    /// When false, `negotiate_stream` will not silently return a converted stream;
    /// it returns `StreamOffer::ConversionRequired` so the viewer can decide first.
    pub allow_conversion: bool,
}

impl StreamRequest {
    pub(super) fn effective_cap_bps(self) -> Option<u64> {
        match self.mode {
            QualityMode::Original => None,
            QualityMode::Auto => self
                .max_bitrate_bps
                .map(|bps| bps.clamp(MIN_AUTO_BITRATE_BPS, MAX_STREAMING_BITRATE_BPS)),
        }
    }

    pub(super) fn max_streaming_bitrate_i32(self) -> i32 {
        self.effective_cap_bps()
            .and_then(|bps| i32::try_from(bps).ok())
            .unwrap_or(i32::MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceAdvice {
    /// Observed sustained throughput with headroom supports Direct Play.
    DirectPlayReady,
    /// Throughput or source bitrate is unknown; prefer Direct Play without an optimistic cap.
    UnverifiedDirectPlay,
    /// Auto mode: source exceeds observed sustained budget; a compatible lower-bitrate copy fits.
    AutoPreferLowerCopy {
        alternative_index: usize,
        budget_bps: u64,
    },
    /// Auto mode: source exceeds observed sustained budget; transcode cap is required.
    AutoNeedsTranscode { budget_bps: u64 },
    /// Original Quality overrides Auto cap, but playback is likely to buffer.
    OriginalLikelyToBuffer { budget_bps: u64 },
}

pub fn max_bitrate_for_mode(
    mode: QualityMode,
    estimate: Option<ThroughputEstimate>,
) -> Option<u64> {
    match mode {
        QualityMode::Original => None,
        QualityMode::Auto => estimate.map(|est| est.negotiated_cap_bps()),
    }
}

pub fn assess_source(
    mode: QualityMode,
    sources: &[Source],
    index: usize,
    estimate: Option<ThroughputEstimate>,
) -> SourceAdvice {
    let Some(est) = estimate else {
        return SourceAdvice::UnverifiedDirectPlay;
    };
    let Some(source_bps) = sources.get(index).and_then(|s| s.bitrate_bps) else {
        return SourceAdvice::UnverifiedDirectPlay;
    };
    let budget_bps = est.safe_bitrate_bps();
    if source_bps <= budget_bps {
        return SourceAdvice::DirectPlayReady;
    }
    match mode {
        QualityMode::Original => SourceAdvice::OriginalLikelyToBuffer { budget_bps },
        QualityMode::Auto => {
            let cap = est.negotiated_cap_bps();
            if let Some(alternative_index) = lower_bitrate_alternative(sources, index, budget_bps) {
                SourceAdvice::AutoPreferLowerCopy {
                    alternative_index,
                    budget_bps: cap,
                }
            } else {
                SourceAdvice::AutoNeedsTranscode { budget_bps: cap }
            }
        }
    }
}

/// Find the highest-bitrate compatible copy on the SAME server & movie item that
/// fits within `budget_bps`. Never crosses servers and avoids mismatched editions.
pub fn lower_bitrate_alternative(
    sources: &[Source],
    chosen_index: usize,
    budget_bps: u64,
) -> Option<usize> {
    let chosen = sources.get(chosen_index)?;
    let chosen_bps = chosen.bitrate_bps?;
    sources
        .iter()
        .enumerate()
        .filter(|&(idx, src)| idx != chosen_index && same_edition(&chosen.name, &src.name))
        .filter_map(|(idx, src)| {
            let bps = src.bitrate_bps?;
            (bps < chosen_bps && bps <= budget_bps).then_some((idx, bps))
        })
        .max_by_key(|&(_, bps)| bps)
        .map(|(idx, _)| idx)
}

fn edition_tags(name: &str) -> Vec<&'static str> {
    const MARKERS: &[(&str, &str)] = &[
        ("director", "director"),
        ("directors", "director"),
        ("extended", "extended"),
        ("unrated", "unrated"),
        ("theatrical", "theatrical"),
        ("imax", "imax"),
        ("uncut", "uncut"),
        ("redux", "redux"),
        ("noir", "noir"),
        ("remastered", "remastered"),
        ("remaster", "remastered"),
        ("special", "special"),
        ("alternate", "alternate"),
        ("final", "final"),
        ("3d", "3d"),
    ];
    let lower = name.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut tags = Vec::new();
    for &(needle, canonical) in MARKERS {
        if words.contains(&needle) && !tags.contains(&canonical) {
            tags.push(canonical);
        }
    }
    tags
}

impl Source {
    /// Keep the edition, resolution and codecs without repeating a release filename.
    /// The picker exposes the full server-provided name on the Play action.
    pub(crate) fn picker_quality(&self) -> String {
        let Some(detail) = self
            .quality
            .strip_prefix(&self.name)
            .and_then(|s| s.strip_prefix("  ·  "))
        else {
            return self.quality.clone();
        };
        let edition = edition_tags(&self.name)
            .into_iter()
            .map(|tag| match tag {
                "director" => "Director’s cut".into(),
                "imax" => "IMAX".into(),
                "3d" => "3D".into(),
                _ => format!("{}{}", tag[..1].to_ascii_uppercase(), &tag[1..]),
            })
            .collect::<Vec<String>>()
            .join(" ");
        if edition.is_empty() {
            detail.to_owned()
        } else {
            format!("{edition} · {detail}")
        }
    }
}

fn same_edition(a: &str, b: &str) -> bool {
    edition_tags(a) == edition_tags(b)
}

/// Compute effective transfer rate in bps, accounting for initial burst decay
/// when a long transfer slows down during its second window.
pub(super) fn effective_probe_bps(
    total_bytes: u64,
    total_elapsed: Duration,
    tail: Option<(u64, Duration)>,
) -> Option<f64> {
    if total_bytes < MIN_SAMPLE_BYTES || total_elapsed.is_zero() {
        return None;
    }
    let overall = total_bytes as f64 * 8.0 / total_elapsed.as_secs_f64();
    if !overall.is_finite() || overall <= 0.0 {
        return None;
    }
    if let Some((tail_bytes, tail_elapsed)) = tail
        && tail_bytes >= 256 * 1024
        && tail_elapsed >= Duration::from_millis(300)
    {
        let tail_bps = tail_bytes as f64 * 8.0 / tail_elapsed.as_secs_f64();
        if tail_bps.is_finite() && tail_bps > 0.0 {
            return Some(overall.min(tail_bps));
        }
    }
    Some(overall)
}

/// Choose a bounded follow-up probe size aimed at ~1.1 s of sustained transfer.
pub(super) fn sustained_probe_size(initial_bps: f64) -> u64 {
    if !initial_bps.is_finite() || initial_bps <= 0.0 {
        return MIN_SUSTAINED_PROBE_BYTES;
    }
    let raw = (initial_bps / 8.0 * TARGET_PROBE_SECONDS).round();
    let clamped = (raw as u64).clamp(MIN_SUSTAINED_PROBE_BYTES, MAX_SUSTAINED_PROBE_BYTES);
    let step = 256 * 1024;
    clamped.div_ceil(step) * step
}

pub fn format_mbps_from_bps(bps: u64) -> String {
    format!("{:.1} Mbps", bps as f64 / 1_000_000.0)
}

fn format_age(age: Duration) -> String {
    let secs = age.as_secs();
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}h ago", secs / 3600)
    }
}

/// Sanitize Jellyfin transcode reason tokens against the canonical allowlist.
pub(super) fn parse_transcode_reasons<'a>(
    inputs: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let mut codes: Vec<&'static str> = Vec::new();
    for raw in inputs {
        for token in raw.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            if let Some(&canonical) = KNOWN_TRANSCODE_REASONS
                .iter()
                .find(|&&known| known.eq_ignore_ascii_case(token))
                && !codes.contains(&canonical)
            {
                codes.push(canonical);
            }
        }
    }
    (!codes.is_empty()).then(|| codes.join(", "))
}

pub fn short_reason_label(safe_codes: &str) -> &'static str {
    let first = safe_codes
        .split(',')
        .next()
        .map(str::trim)
        .unwrap_or_default();
    match first {
        "ContainerBitrateExceedsLimit"
        | "VideoBitrateNotSupported"
        | "AudioBitrateNotSupported" => "Bitrate limit",
        "ContainerNotSupported" => "Container remux",
        "VideoCodecNotSupported"
        | "VideoProfileNotSupported"
        | "VideoLevelNotSupported"
        | "VideoResolutionNotSupported"
        | "VideoBitDepthNotSupported"
        | "VideoFramerateNotSupported"
        | "VideoRangeTypeNotSupported"
        | "VideoRangeNotSupported"
        | "VideoCodecTagNotSupported"
        | "RefFramesNotSupported"
        | "AnamorphicVideoNotSupported"
        | "InterlacedVideoNotSupported" => "Video conversion",
        "AudioCodecNotSupported"
        | "AudioChannelsNotSupported"
        | "AudioProfileNotSupported"
        | "AudioSampleRateNotSupported"
        | "AudioBitDepthNotSupported"
        | "AudioIsExternal"
        | "SecondaryAudioNotSupported" => "Audio conversion",
        "SubtitleCodecNotSupported" => "Subtitle conversion",
        "DirectPlayError" => "Direct Play declined",
        _ => "Server conversion",
    }
}

fn describe_reason_code(code: &str) -> Option<&'static str> {
    match code {
        "ContainerBitrateExceedsLimit"
        | "VideoBitrateNotSupported"
        | "AudioBitrateNotSupported" => Some("the bitrate exceeds the active streaming limit"),
        "ContainerNotSupported" => Some("the file container must be remuxed"),
        "VideoCodecNotSupported"
        | "VideoProfileNotSupported"
        | "VideoLevelNotSupported"
        | "VideoResolutionNotSupported"
        | "VideoBitDepthNotSupported"
        | "VideoFramerateNotSupported"
        | "VideoRangeTypeNotSupported"
        | "VideoRangeNotSupported"
        | "VideoCodecTagNotSupported"
        | "RefFramesNotSupported"
        | "AnamorphicVideoNotSupported"
        | "InterlacedVideoNotSupported" => Some("the video format requires server conversion"),
        "AudioCodecNotSupported"
        | "AudioChannelsNotSupported"
        | "AudioProfileNotSupported"
        | "AudioSampleRateNotSupported"
        | "AudioBitDepthNotSupported"
        | "AudioIsExternal"
        | "SecondaryAudioNotSupported" => Some("the audio track requires conversion"),
        "SubtitleCodecNotSupported" => Some("the subtitle track requires conversion"),
        "DirectPlayError" => Some("the server declined Direct Play for this file"),
        "UnknownVideoStreamInfo" | "UnknownAudioStreamInfo" => {
            Some("stream metadata was incomplete on the server")
        }
        "StreamCountExceedsLimit" => Some("the file exceeds the server stream count limit"),
        _ => None,
    }
}

/// Produce a calm, URL-free explanation when Jellyfin declines Direct Play.
pub(super) fn explain_conversion(
    method: &str,
    transcode_reason: Option<&str>,
    mode: QualityMode,
    local_cap_bps: Option<u64>,
) -> String {
    let kind = if method == "DirectStream" {
        "a remuxed stream (Direct Stream)"
    } else {
        "a transcoded stream"
    };
    let mut details: Vec<&'static str> = Vec::new();
    if let Some(codes) = transcode_reason {
        for code in codes.split(',').map(str::trim) {
            if let Some(text) = describe_reason_code(code)
                && !details.contains(&text)
            {
                details.push(text);
            }
        }
    }
    let summary = if details.is_empty() {
        String::new()
    } else {
        format!(" because {}", details.join(" and "))
    };
    let lead = match (mode, local_cap_bps) {
        (QualityMode::Original, _) => {
            format!(
                "Original Quality was requested, but this server declined Direct Play and offered {kind}{summary}."
            )
        }
        (QualityMode::Auto, Some(cap)) => {
            format!(
                "This server offered {kind} within ≈ {}{summary}.",
                format_mbps_from_bps(cap)
            )
        }
        (QualityMode::Auto, None) => {
            format!("This server declined Direct Play and offered {kind}{summary}.")
        }
    };
    match transcode_reason {
        Some(codes) => format!("{lead} Server code: {codes}."),
        None => lead,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str, name: &str, bitrate_bps: Option<u64>) -> Source {
        Source {
            id: id.into(),
            quality: name.into(),
            bitrate: bitrate_bps
                .map(format_mbps_from_bps)
                .unwrap_or_else(|| "Unknown".into()),
            bitrate_bps,
            name: name.into(),
        }
    }

    fn sample(bytes: u64, millis: u64, mbps: f64, at: Instant) -> ThroughputSample {
        ThroughputSample {
            bytes,
            duration: Duration::from_millis(millis),
            bps: mbps * 1_000_000.0,
            recorded_at: at,
        }
    }

    #[test]
    fn picker_keeps_edition_and_stream_details_without_the_release_name() {
        let mut film = source("a", "Some.Film.2022.Directors.Cut.UHD.mkv", None);
        film.quality = format!("{}  ·  2160p · HDR · HEVC", film.name);
        assert_eq!(film.picker_quality(), "Director’s cut · 2160p · HDR · HEVC");
        let fallback = source("b", "Festival version", None);
        assert_eq!(fallback.picker_quality(), "Festival version");
    }

    #[test]
    fn recommendation_requires_a_measured_connection_and_a_known_fitting_version() {
        let now = Instant::now();
        let mut tracker = ThroughputTracker::default();
        for (id, speed) in [("fast", 100.), ("slow", 50.)] {
            tracker.begin_measure(id, false);
            tracker.finish_measure(id, Ok(vec![sample(6 * 1024 * 1024, 1000, speed, now)]), now);
        }
        let fast = [
            source("1", "Original", Some(90_000_000)),
            source("2", "Low", Some(8_000_000)),
            source("3", "HD", Some(50_000_000)),
        ];
        let slow = [source("4", "HD", Some(30_000_000))];
        let unknown = [source("5", "Unknown", None)];
        let choose = |t: &ThroughputTracker, versions: &[Source]| {
            t.recommended_source(
                [(0, "slow", &slow[..]), (1, "fast", versions)].into_iter(),
                now,
            )
        };
        assert_eq!(choose(&tracker, &fast), Some((1, 2)));
        assert_eq!(choose(&tracker, &fast[..1]), Some((0, 0)));
        assert_eq!(choose(&tracker, &unknown), Some((0, 0)));
        tracker.begin_measure("slow", false);
        assert_eq!(choose(&tracker, &unknown), None);
        tracker.finish_measure("slow", Err(ProbeError::Offline), now);
        assert_eq!(choose(&tracker, &fast[..1]), None);
    }

    #[test]
    fn quality_mode_maps_original_quality_preference() {
        assert_eq!(QualityMode::from_original_quality(false), QualityMode::Auto);
        assert_eq!(
            QualityMode::from_original_quality(true),
            QualityMode::Original
        );
        assert_eq!(QualityMode::Auto.label(), "Auto");
        assert_eq!(QualityMode::Original.label(), "Original Quality");
    }

    #[test]
    fn sustained_history_resists_brief_spikes_and_respects_headroom_and_drops() {
        let now = Instant::now();
        let mut history = ThroughputHistory::default();

        // Non-active reads (pause/full cache/seek/break) never pollute history.
        assert!(!history.record(sample(4 * 1024 * 1024, 1000, 5.0, now), false));
        assert!(history.estimate(now).is_none());

        // Sustained 45 Mbps readings establish a 33.75 Mbps safe budget (25% headroom).
        assert!(history.record(sample(6 * 1024 * 1024, 1066, 45.0, now), true));
        assert!(history.record(sample(6 * 1024 * 1024, 1090, 44.0, now), true));
        let est = history.estimate(now).unwrap();
        assert!(est.sustained);
        assert!((est.mbps() - 44.0).abs() < 1.0);
        assert!(est.safe_bitrate_bps() < 34_000_000);
        assert!(est.safe_bitrate_bps() > 32_000_000);

        // A brief 150 Mbps burst (80 ms, 1.5 MiB) does not override sustained 45 Mbps.
        assert!(history.record(sample(1_500_000, 80, 150.0, now), true));
        let after_burst = history.estimate(now).unwrap();
        assert!(after_burst.mbps() < 46.0);

        // Even a single sustained spike does not jump the estimate to 120 Mbps.
        assert!(history.record(sample(8 * 1024 * 1024, 533, 120.0, now), true));
        let after_spike = history.estimate(now).unwrap();
        assert!(after_spike.mbps() < 50.0);

        // A genuine slowdown drops the estimate promptly.
        assert!(history.record(sample(2 * 1024 * 1024, 800, 20.0, now), true));
        let after_drop = history.estimate(now).unwrap();
        assert!((after_drop.mbps() - 20.0).abs() < 0.5);
    }

    #[test]
    fn brief_single_probe_applies_extra_burst_caution() {
        let now = Instant::now();
        let mut history = ThroughputHistory::default();
        assert!(history.record(sample(128 * 1024, 10, 100.0, now), true));
        let est = history.estimate(now).unwrap();
        assert!(!est.sustained);
        // 100 Mbps * 0.75 * 0.70 = 52.5 Mbps (never optimistically assumes 100 Mbps).
        assert_eq!(est.safe_bitrate_bps(), 52_500_000);
    }

    #[test]
    fn effective_probe_bps_catches_burst_decay() {
        // 8 MiB in 0.9 s overall (~74.6 Mbps), but final 6 MiB took 1.1 s (~45.7 Mbps).
        let overall = Duration::from_millis(900);
        let tail = Some((6 * 1024 * 1024, Duration::from_millis(1100)));
        let bps = effective_probe_bps(8 * 1024 * 1024, overall, tail).unwrap();
        assert!(bps < 47_000_000.0);
        assert!(bps > 44_000_000.0);
        // Too tiny transfer rejected.
        assert!(effective_probe_bps(1024, Duration::from_millis(100), None).is_none());
    }

    #[test]
    fn auto_on_45_mbps_cannot_sustain_120_mbps_and_prefers_same_cut_lower_copy() {
        let now = Instant::now();
        let est = ThroughputEstimate {
            sustained_bps: 45_000_000.0,
            sustained: true,
            measured_at: now,
        };
        let same_cut_sources = vec![
            source("uhd", "Original", Some(120_000_000)),
            source("hd", "Travel copy", Some(25_000_000)),
            source("sd", "Compact", Some(8_000_000)),
        ];
        // Auto prefers the highest-bitrate fitting copy of the same cut (25 Mbps), not 8 Mbps.
        assert_eq!(
            assess_source(QualityMode::Auto, &same_cut_sources, 0, Some(est)),
            SourceAdvice::AutoPreferLowerCopy {
                alternative_index: 1,
                budget_bps: 33_750_000,
            }
        );
        assert_eq!(
            assess_source(QualityMode::Auto, &same_cut_sources, 1, Some(est)),
            SourceAdvice::DirectPlayReady
        );

        // Different edition is never recommended as a silent or automatic cut substitute.
        let different_cut_sources = vec![
            source("dir", "Director's Cut 4K", Some(120_000_000)),
            source("theatrical", "Theatrical 1080p", Some(20_000_000)),
        ];
        assert_eq!(
            assess_source(QualityMode::Auto, &different_cut_sources, 0, Some(est)),
            SourceAdvice::AutoNeedsTranscode {
                budget_bps: 33_750_000,
            }
        );

        // Original Quality warns of likely buffering and overrides the adaptive cap.
        assert_eq!(
            assess_source(QualityMode::Original, &same_cut_sources, 0, Some(est)),
            SourceAdvice::OriginalLikelyToBuffer {
                budget_bps: 33_750_000,
            }
        );
        assert_eq!(max_bitrate_for_mode(QualityMode::Original, Some(est)), None);
        assert_eq!(
            max_bitrate_for_mode(QualityMode::Auto, Some(est)),
            Some(33_750_000)
        );
        // Without observed throughput, Auto does not invent an optimistic or pessimistic cap.
        assert_eq!(max_bitrate_for_mode(QualityMode::Auto, None), None);
        assert_eq!(
            assess_source(QualityMode::Auto, &same_cut_sources, 0, None),
            SourceAdvice::UnverifiedDirectPlay
        );
    }

    #[test]
    fn tracker_isolates_multiple_accounts_and_servers_and_handles_offline() {
        let now = Instant::now();
        let mut tracker = ThroughputTracker::default();
        tracker.begin_measure("srv1:alice", false);
        tracker.begin_measure("srv1:bob", false);
        tracker.begin_measure("srv2:alice", false);
        assert_eq!(tracker.state("srv1:alice", now), ProbeState::Measuring);

        tracker.finish_measure(
            "srv1:alice",
            Ok(vec![sample(6 * 1024 * 1024, 1000, 80.0, now)]),
            now,
        );
        tracker.finish_measure(
            "srv1:bob",
            Ok(vec![sample(2 * 1024 * 1024, 1000, 18.0, now)]),
            now,
        );
        tracker.finish_measure("srv2:alice", Err(ProbeError::Offline), now);

        assert!(matches!(
            tracker.state("srv1:alice", now),
            ProbeState::Measured(est) if (est.mbps() - 80.0).abs() < 0.1
        ));
        assert!(matches!(
            tracker.state("srv1:bob", now),
            ProbeState::Measured(est) if (est.mbps() - 18.0).abs() < 0.1
        ));
        assert_eq!(tracker.state("srv2:alice", now), ProbeState::Offline);
        assert!(tracker.estimate("srv2:alice", now).is_none());

        // Explicit refresh clears prior network history for that server only.
        tracker.begin_measure("srv1:alice", true);
        tracker.finish_measure(
            "srv1:alice",
            Ok(vec![sample(4 * 1024 * 1024, 1000, 32.0, now)]),
            now,
        );
        assert!((tracker.estimate("srv1:alice", now).unwrap().mbps() - 32.0).abs() < 0.1);
        assert!((tracker.estimate("srv1:bob", now).unwrap().mbps() - 18.0).abs() < 0.1);
    }

    #[test]
    fn transcode_reason_parser_allows_only_safe_canonical_codes() {
        assert_eq!(
            parse_transcode_reasons([
                "containerbitrateexceedslimit, VideoCodecNotSupported",
                "https://secret.example/token=abc, ../etc/passwd, FakeMovieTitle",
                "VideoCodecNotSupported",
            ]),
            Some("ContainerBitrateExceedsLimit, VideoCodecNotSupported".into())
        );
        assert_eq!(
            parse_transcode_reasons(["https://evil.invalid/?api_key=123", "not_a_real_code"]),
            None
        );

        let note = explain_conversion(
            "Transcode",
            Some("ContainerBitrateExceedsLimit"),
            QualityMode::Original,
            None,
        );
        assert!(note.contains("Original Quality"));
        assert!(note.contains("ContainerBitrateExceedsLimit"));
        assert!(!note.contains("http"));
    }
}
