//! Opt-in, throttled libmpv telemetry sampling.
//! Every string property read from libmpv is mapped through a closed allowlist
//! immediately and discarded so arbitrary mpv strings never enter app state.
use super::Core;
use std::time::{Duration, Instant};

/// Minimum interval between libmpv diagnostic property samples while playing.
pub(super) const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);

fn ascii_lower<'a>(raw: &str, buf: &'a mut [u8; 32]) -> Option<&'a str> {
    let trimmed = raw.trim().as_bytes();
    if trimmed.len() > buf.len() {
        return None;
    }
    for (dst, &src) in buf.iter_mut().zip(trimmed) {
        *dst = src.to_ascii_lowercase();
    }
    std::str::from_utf8(&buf[..trimmed.len()]).ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoCodec {
    #[default]
    Unknown,
    H264,
    Hevc,
    Av1,
    Vp9,
    Vp8,
    Mpeg2,
    Mpeg4,
    Vc1,
    ProRes,
    Theora,
    RawVideo,
}

impl VideoCodec {
    pub(crate) fn parse(raw: &str) -> Self {
        let mut buf = [0u8; 32];
        let Some(name) = ascii_lower(raw, &mut buf) else {
            return Self::Unknown;
        };
        match name {
            "h264" | "avc" | "avc1" => Self::H264,
            "hevc" | "h265" | "hev1" | "hvc1" => Self::Hevc,
            "av1" | "av01" => Self::Av1,
            "vp9" | "vp09" => Self::Vp9,
            "vp8" => Self::Vp8,
            "mpeg2video" | "mpeg2" => Self::Mpeg2,
            "mpeg4" | "mp4v" => Self::Mpeg4,
            "vc1" | "wmv3" => Self::Vc1,
            "prores" => Self::ProRes,
            "theora" => Self::Theora,
            "rawvideo" => Self::RawVideo,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
            Self::Vp9 => "VP9",
            Self::Vp8 => "VP8",
            Self::Mpeg2 => "MPEG-2",
            Self::Mpeg4 => "MPEG-4",
            Self::Vc1 => "VC-1",
            Self::ProRes => "ProRes",
            Self::Theora => "Theora",
            Self::RawVideo => "Raw video",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AudioCodec {
    #[default]
    Unknown,
    Aac,
    Ac3,
    Eac3,
    Dts,
    TrueHd,
    Flac,
    Opus,
    Vorbis,
    Mp3,
    Alac,
    Pcm,
}

impl AudioCodec {
    pub(crate) fn parse(raw: &str) -> Self {
        let mut buf = [0u8; 32];
        let Some(name) = ascii_lower(raw, &mut buf) else {
            return Self::Unknown;
        };
        match name {
            "aac" | "aac_latm" => Self::Aac,
            "ac3" => Self::Ac3,
            "eac3" => Self::Eac3,
            "dts" | "dca" => Self::Dts,
            "truehd" => Self::TrueHd,
            "flac" => Self::Flac,
            "opus" => Self::Opus,
            "vorbis" => Self::Vorbis,
            "mp3" | "mp3float" => Self::Mp3,
            "alac" => Self::Alac,
            s if s == "pcm" || s.starts_with("pcm_") => Self::Pcm,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Aac => "AAC",
            Self::Ac3 => "AC-3",
            Self::Eac3 => "E-AC-3",
            Self::Dts => "DTS",
            Self::TrueHd => "TrueHD",
            Self::Flac => "FLAC",
            Self::Opus => "Opus",
            Self::Vorbis => "Vorbis",
            Self::Mp3 => "MP3",
            Self::Alac => "ALAC",
            Self::Pcm => "PCM",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HwDec {
    #[default]
    Unknown,
    Software,
    D3d11va,
    D3d11vaCopy,
    Dxva2,
    Dxva2Copy,
    Nvdec,
    NvdecCopy,
    Cuda,
    CudaCopy,
    Vulkan,
    VulkanCopy,
    VideoToolbox,
    VideoToolboxCopy,
    Vaapi,
    VaapiCopy,
    Vdpau,
    VdpauCopy,
    MediaCodec,
    MediaCodecCopy,
}

impl HwDec {
    pub(crate) fn parse(raw: &str) -> Self {
        let mut buf = [0u8; 32];
        let Some(name) = ascii_lower(raw, &mut buf) else {
            return Self::Unknown;
        };
        match name {
            "" | "no" | "none" => Self::Software,
            "d3d11va" => Self::D3d11va,
            "d3d11va-copy" => Self::D3d11vaCopy,
            "dxva2" => Self::Dxva2,
            "dxva2-copy" => Self::Dxva2Copy,
            "nvdec" => Self::Nvdec,
            "nvdec-copy" => Self::NvdecCopy,
            "cuda" => Self::Cuda,
            "cuda-copy" => Self::CudaCopy,
            "vulkan" => Self::Vulkan,
            "vulkan-copy" => Self::VulkanCopy,
            "videotoolbox" => Self::VideoToolbox,
            "videotoolbox-copy" => Self::VideoToolboxCopy,
            "vaapi" => Self::Vaapi,
            "vaapi-copy" => Self::VaapiCopy,
            "vdpau" => Self::Vdpau,
            "vdpau-copy" => Self::VdpauCopy,
            "mediacodec" => Self::MediaCodec,
            "mediacodec-copy" => Self::MediaCodecCopy,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Software => "Software",
            Self::D3d11va => "D3D11VA",
            Self::D3d11vaCopy => "D3D11VA (copy)",
            Self::Dxva2 => "DXVA2",
            Self::Dxva2Copy => "DXVA2 (copy)",
            Self::Nvdec => "NVDEC",
            Self::NvdecCopy => "NVDEC (copy)",
            Self::Cuda => "CUDA",
            Self::CudaCopy => "CUDA (copy)",
            Self::Vulkan => "Vulkan",
            Self::VulkanCopy => "Vulkan (copy)",
            Self::VideoToolbox => "VideoToolbox",
            Self::VideoToolboxCopy => "VideoToolbox (copy)",
            Self::Vaapi => "VA-API",
            Self::VaapiCopy => "VA-API (copy)",
            Self::Vdpau => "VDPAU",
            Self::VdpauCopy => "VDPAU (copy)",
            Self::MediaCodec => "MediaCodec",
            Self::MediaCodecCopy => "MediaCodec (copy)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SourceHdr {
    #[default]
    Unknown,
    Sdr,
    Hdr10Pq,
    Hdr10PqBt2020,
    Hlg,
    HlgBt2020,
    DolbyVision,
    Hdr,
}

impl SourceHdr {
    pub fn is_hdr(self) -> bool {
        matches!(
            self,
            Self::Hdr10Pq
                | Self::Hdr10PqBt2020
                | Self::Hlg
                | Self::HlgBt2020
                | Self::DolbyVision
                | Self::Hdr
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Sdr => "SDR",
            Self::Hdr10Pq => "HDR (PQ)",
            Self::Hdr10PqBt2020 => "HDR (PQ / BT.2020)",
            Self::Hlg => "HDR (HLG)",
            Self::HlgBt2020 => "HDR (HLG / BT.2020)",
            Self::DolbyVision => "Dolby Vision",
            Self::Hdr => "HDR",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayOutput {
    #[default]
    Unknown,
    Sdr,
    SdrToneMapped,
    ConfirmedHdr,
    UnconfirmedHdr,
}

impl DisplayOutput {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Sdr => "SDR",
            Self::SdrToneMapped => "SDR (tone-mapped)",
            Self::ConfirmedHdr => "HDR (confirmed)",
            Self::UnconfirmedHdr => "Unconfirmed (SDR surface)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transfer {
    Pq,
    Hlg,
    Sdr,
}

fn parse_transfer(raw: &str) -> Option<Transfer> {
    let mut buf = [0u8; 32];
    match ascii_lower(raw, &mut buf)? {
        "pq" => Some(Transfer::Pq),
        "hlg" => Some(Transfer::Hlg),
        "bt.1886" | "srgb" | "gamma1.8" | "gamma2.0" | "gamma2.2" | "gamma2.4" | "gamma2.6"
        | "gamma2.8" | "prophoto" | "bt.709" => Some(Transfer::Sdr),
        _ => None,
    }
}

fn is_bt2020(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("bt.2020")
}

fn is_dolby_vision(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("dolbyvision")
}

fn parse_bit_depth(raw: &str) -> Option<u8> {
    let mut buf = [0u8; 32];
    match ascii_lower(raw, &mut buf)? {
        "yuv420p" | "yuvj420p" | "yuv422p" | "yuvj422p" | "yuv444p" | "yuvj444p" | "nv12"
        | "nv21" | "bgr0" | "bgra" | "rgba" | "rgb24" | "gbrp" => Some(8),
        "p010" | "yuv420p10" | "yuv420p10le" | "yuv420p10be" | "yuv422p10" | "yuv422p10le"
        | "yuv444p10" | "yuv444p10le" | "gbrp10" | "gbrp10le" => Some(10),
        "p016" | "yuv420p12" | "yuv420p12le" | "yuv422p12" | "yuv422p12le" | "yuv444p12"
        | "yuv444p12le" | "gbrp12" | "gbrp12le" => Some(12),
        _ => None,
    }
}

fn classify_source_hdr(
    transfer: Option<Transfer>,
    bt2020: bool,
    dolby_vision: bool,
    sig_peak: Option<f64>,
) -> SourceHdr {
    if dolby_vision {
        return SourceHdr::DolbyVision;
    }
    match transfer {
        Some(Transfer::Pq) => {
            if bt2020 {
                SourceHdr::Hdr10PqBt2020
            } else {
                SourceHdr::Hdr10Pq
            }
        }
        Some(Transfer::Hlg) => {
            if bt2020 {
                SourceHdr::HlgBt2020
            } else {
                SourceHdr::Hlg
            }
        }
        Some(Transfer::Sdr) => {
            if sig_peak.is_some_and(|peak| peak > 1.05) {
                SourceHdr::Hdr
            } else {
                SourceHdr::Sdr
            }
        }
        None => {
            if sig_peak.is_some_and(|peak| peak > 1.05) {
                SourceHdr::Hdr
            } else if sig_peak.is_some_and(|peak| peak > 0.0 && peak <= 1.05) {
                SourceHdr::Sdr
            } else {
                SourceHdr::Unknown
            }
        }
    }
}

fn classify_display_output(
    source: SourceHdr,
    target_transfer: Option<Transfer>,
    target_sig_peak: Option<f64>,
    display_hdr_capable: bool,
) -> DisplayOutput {
    let target_hdr = matches!(target_transfer, Some(Transfer::Pq | Transfer::Hlg))
        || target_sig_peak.is_some_and(|peak| peak > 1.05);
    let target_sdr = matches!(target_transfer, Some(Transfer::Sdr))
        || (!target_hdr && target_sig_peak.is_some_and(|peak| peak > 0.0 && peak <= 1.05));

    if target_hdr {
        if display_hdr_capable {
            DisplayOutput::ConfirmedHdr
        } else {
            DisplayOutput::UnconfirmedHdr
        }
    } else if target_sdr {
        if source.is_hdr() {
            DisplayOutput::SdrToneMapped
        } else {
            DisplayOutput::Sdr
        }
    } else {
        DisplayOutput::Unknown
    }
}

/// Reviewed, non-identifying playback telemetry sampled from libmpv on demand.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Telemetry {
    pub video_codec: VideoCodec,
    pub video_bit_depth: Option<u8>,
    pub audio_codec: AudioCodec,
    pub hwdec: HwDec,
    pub resolution: Option<(u32, u32)>,
    pub frame_rate: Option<f64>,
    pub source_hdr: SourceHdr,
    pub display_output: DisplayOutput,
    /// Network read speed in bits per second (`cache-speed` * 8).
    pub network_throughput_bps: Option<f64>,
    /// Buffered media duration ahead of the current playback position in seconds.
    pub buffered_duration_secs: Option<f64>,
    pub paused_for_cache: bool,
    pub decoder_dropped_frames: Option<u64>,
    pub output_dropped_frames: Option<u64>,
    /// Signed A/V sync delta in seconds.
    pub av_sync_secs: Option<f64>,
}

/// Throttles opt-in telemetry sampling so disabled sessions do no extra work.
#[derive(Default)]
pub(super) struct Sampler {
    last_sample: Option<Instant>,
    active: bool,
}

impl Sampler {
    /// Returns `true` when telemetry should be sampled now (immediately on
    /// enable or invalidation, then throttled to `SAMPLE_INTERVAL`).
    pub(super) fn sample_due(&mut self, now: Instant) -> bool {
        if !self.active {
            self.active = true;
            self.last_sample = Some(now);
            return true;
        }
        if self
            .last_sample
            .is_none_or(|prev| now.saturating_duration_since(prev) >= SAMPLE_INTERVAL)
        {
            self.last_sample = Some(now);
            return true;
        }
        false
    }

    /// Resets sampler state when opt-in telemetry is turned off. Returns `true`
    /// once so the caller can clear the last published snapshot.
    pub(super) fn reset_if_active(&mut self) -> bool {
        if self.active {
            self.active = false;
            self.last_sample = None;
            true
        } else {
            false
        }
    }

    /// Requests an immediate resample on the next tick when active.
    pub(super) fn invalidate(&mut self) {
        self.last_sample = None;
    }
}

fn positive_dimension(value: Option<u64>) -> Option<u32> {
    value.and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0)
}

fn positive_dimension_f64(value: Option<f64>) -> Option<u32> {
    value
        .filter(|v| (1.0..=65_536.0).contains(v))
        .map(|v| v.round() as u32)
}

pub(super) fn sample(
    core: &Core,
    position: Option<f64>,
    rendered: bool,
    paused_for_cache: bool,
) -> Telemetry {
    let video_codec = core
        .with_text(c"video-format", VideoCodec::parse)
        .unwrap_or_default();
    let video_bit_depth = core
        .with_text(c"video-params/hw-pixelformat", parse_bit_depth)
        .flatten()
        .or_else(|| {
            core.with_text(c"video-params/pixelformat", parse_bit_depth)
                .flatten()
        });
    let audio_codec = core
        .with_text(c"audio-codec-name", AudioCodec::parse)
        .unwrap_or_default();
    let hwdec = core
        .with_text(c"hwdec-current", HwDec::parse)
        .unwrap_or_default();

    let resolution = positive_dimension(core.count(c"video-params/w"))
        .zip(positive_dimension(core.count(c"video-params/h")))
        .or_else(|| {
            positive_dimension_f64(core.number(c"dwidth"))
                .zip(positive_dimension_f64(core.number(c"dheight")))
        });

    let frame_rate = core
        .number(c"container-fps")
        .filter(|&fps| fps > 0.0 && fps <= 1000.0)
        .or_else(|| {
            core.number(c"estimated-vf-fps")
                .filter(|&fps| fps > 0.0 && fps <= 1000.0)
        });

    let source_transfer = core
        .with_text(c"video-params/gamma", parse_transfer)
        .flatten();
    let source_bt2020 = core
        .with_text(c"video-params/primaries", is_bt2020)
        .unwrap_or(false);
    let source_dv = core
        .with_text(c"video-params/colormatrix", is_dolby_vision)
        .unwrap_or(false);
    let source_peak = core.number(c"video-params/sig-peak");
    let source_hdr = classify_source_hdr(source_transfer, source_bt2020, source_dv, source_peak);

    let target_transfer = core
        .with_text(c"video-target-params/gamma", parse_transfer)
        .flatten();
    let target_peak = core.number(c"video-target-params/sig-peak");
    // FinSeerr currently renders into an 8-bit `bgra` (or `bgr0` fallback)
    // software surface, which cannot confirm native HDR display presentation.
    let display_output = classify_display_output(source_hdr, target_transfer, target_peak, false);

    let bytes_per_sec = core
        .count(c"cache-speed")
        .map(|v| v as f64)
        .or_else(|| core.number(c"cache-speed"))
        .or_else(|| {
            core.count(c"demuxer-cache-state/raw-input-rate")
                .map(|v| v as f64)
        })
        .or_else(|| core.number(c"demuxer-cache-state/raw-input-rate"));
    let network_throughput_bps = bytes_per_sec.map(|v| v * 8.0);

    let buffered_duration_secs = core
        .number(c"demuxer-cache-duration")
        .or_else(|| core.number(c"demuxer-cache-state/cache-duration"))
        .or_else(|| {
            core.number(c"demuxer-cache-time")
                .zip(position)
                .and_then(|(end, pos)| (end >= pos).then_some(end - pos))
        });

    let paused_for_cache = if rendered {
        paused_for_cache
    } else {
        core.flag(c"paused-for-cache")
    };

    let decoder_dropped_frames = core.count(c"decoder-frame-drop-count");
    let output_dropped_frames = core.count(c"frame-drop-count");
    let av_sync_secs = core
        .signed_number(c"avsync")
        .filter(|&delta| delta.abs() <= 3600.0);

    Telemetry {
        video_codec,
        video_bit_depth,
        audio_codec,
        hwdec,
        resolution,
        frame_rate,
        source_hdr,
        display_output,
        network_throughput_bps,
        buffered_duration_secs,
        paused_for_cache,
        decoder_dropped_frames,
        output_dropped_frames,
        av_sync_secs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_parsers_map_known_values_and_drop_arbitrary_strings() {
        assert_eq!(VideoCodec::parse("hevc"), VideoCodec::Hevc);
        assert_eq!(VideoCodec::parse(" H264 "), VideoCodec::H264);
        assert_eq!(VideoCodec::parse("av1"), VideoCodec::Av1);
        assert_eq!(VideoCodec::parse("vp9"), VideoCodec::Vp9);
        assert_eq!(
            VideoCodec::parse("https://private.example/secret-codec"),
            VideoCodec::Unknown
        );
        assert_eq!(VideoCodec::parse("custom_user_filter"), VideoCodec::Unknown);

        assert_eq!(AudioCodec::parse("truehd"), AudioCodec::TrueHd);
        assert_eq!(AudioCodec::parse("ac3"), AudioCodec::Ac3);
        assert_eq!(AudioCodec::parse("eac3"), AudioCodec::Eac3);
        assert_eq!(AudioCodec::parse("dts"), AudioCodec::Dts);
        assert_eq!(AudioCodec::parse("flac"), AudioCodec::Flac);
        assert_eq!(AudioCodec::parse("pcm_s24le"), AudioCodec::Pcm);
        assert_eq!(
            AudioCodec::parse("C:\\Users\\alice\\secret"),
            AudioCodec::Unknown
        );

        assert_eq!(HwDec::parse("no"), HwDec::Software);
        assert_eq!(HwDec::parse(""), HwDec::Software);
        assert_eq!(HwDec::parse("d3d11va-copy"), HwDec::D3d11vaCopy);
        assert_eq!(HwDec::parse("videotoolbox"), HwDec::VideoToolbox);
        assert_eq!(HwDec::parse("nvdec-copy"), HwDec::NvdecCopy);
        assert_eq!(HwDec::parse("RTX 4090 / custom"), HwDec::Unknown);

        assert_eq!(parse_bit_depth("p010"), Some(10));
        assert_eq!(parse_bit_depth("yuv420p10le"), Some(10));
        assert_eq!(parse_bit_depth("nv12"), Some(8));
        assert_eq!(parse_bit_depth("yuv420p12"), Some(12));
        assert_eq!(parse_bit_depth("unknown_fmt"), None);
    }

    #[test]
    fn hdr_classification_distinguishes_source_from_confirmed_display_output() {
        let pq_2020 = classify_source_hdr(Some(Transfer::Pq), true, false, Some(4.9));
        assert_eq!(pq_2020, SourceHdr::Hdr10PqBt2020);
        assert!(pq_2020.is_hdr());

        // Tone-mapped SDR target from an HDR source.
        assert_eq!(
            classify_display_output(pq_2020, Some(Transfer::Sdr), Some(1.0), false),
            DisplayOutput::SdrToneMapped
        );
        // Even if libmpv reports PQ target, an 8-bit SDR software surface cannot confirm HDR output.
        assert_eq!(
            classify_display_output(pq_2020, Some(Transfer::Pq), Some(4.9), false),
            DisplayOutput::UnconfirmedHdr
        );
        // Only an HDR-capable output path can report confirmed HDR output.
        assert_eq!(
            classify_display_output(pq_2020, Some(Transfer::Pq), Some(4.9), true),
            DisplayOutput::ConfirmedHdr
        );
        // Unavailable target parameters remain unknown.
        assert_eq!(
            classify_display_output(pq_2020, None, None, false),
            DisplayOutput::Unknown
        );

        // SDR source with SDR target.
        let sdr = classify_source_hdr(Some(Transfer::Sdr), false, false, Some(1.0));
        assert_eq!(sdr, SourceHdr::Sdr);
        assert!(!sdr.is_hdr());
        assert_eq!(
            classify_display_output(sdr, Some(Transfer::Sdr), Some(1.0), false),
            DisplayOutput::Sdr
        );

        // HLG and Dolby Vision.
        assert_eq!(
            classify_source_hdr(Some(Transfer::Hlg), true, false, None),
            SourceHdr::HlgBt2020
        );
        assert_eq!(
            classify_source_hdr(Some(Transfer::Pq), true, true, Some(5.0)),
            SourceHdr::DolbyVision
        );
        assert_eq!(
            classify_source_hdr(None, false, false, None),
            SourceHdr::Unknown
        );
    }

    #[test]
    fn sampler_throttles_when_enabled_and_resets_cleanly_when_disabled() {
        let mut sampler = Sampler::default();
        let t0 = Instant::now();

        // Off by default: never clears or samples.
        assert!(!sampler.reset_if_active());

        // First enable samples immediately.
        assert!(sampler.sample_due(t0));
        // Subsequent ticks within the throttle interval skip libmpv queries.
        assert!(!sampler.sample_due(t0 + Duration::from_millis(100)));
        assert!(!sampler.sample_due(t0 + Duration::from_millis(499)));
        // At/after interval, sampling runs again.
        assert!(sampler.sample_due(t0 + SAMPLE_INTERVAL));
        assert!(!sampler.sample_due(t0 + SAMPLE_INTERVAL + Duration::from_millis(200)));

        // Invalidation (e.g. seek or video reconfig) allows an immediate resample.
        sampler.invalidate();
        assert!(sampler.sample_due(t0 + SAMPLE_INTERVAL + Duration::from_millis(210)));

        // Disabling clears once and remains idle afterwards.
        assert!(sampler.reset_if_active());
        assert!(!sampler.reset_if_active());

        // Re-enabling samples immediately again.
        assert!(sampler.sample_due(t0 + Duration::from_secs(2)));
    }
}
