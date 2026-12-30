//! Shared playback settings and controls for the anchored player panels.
use super::*;
use gpui::ScrollHandle;
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, Panel},
};

mod sleep;

pub(crate) const SUBTITLE_SIZES: std::ops::RangeInclusive<u16> = 50..=200;
pub(super) const SPEEDS: [u16; 12] = [25, 50, 75, 90, 100, 110, 125, 150, 175, 200, 250, 300];
pub(super) const SUBTITLE_COLOR_PRESETS: [(&str, &str); 5] = [
    ("#FFFFFF", "White"),
    ("#F5D35E", "Cinema Yellow"),
    ("#67E8F9", "Cyan"),
    ("#86EFAC", "Soft Green"),
    ("#D4D4D8", "Warm Gray"),
];

pub(crate) fn is_valid_subtitle_color(value: &str) -> bool {
    caption::parse_hex_color(value).is_some()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum QualityTier {
    #[default]
    Auto,
    Original,
    K4_40,
    P1080_20,
    P1080_10,
    P720_4,
    P480_1_5,
}

impl QualityTier {
    pub(super) const ALL: [Self; 7] = [
        Self::Auto,
        Self::Original,
        Self::K4_40,
        Self::P1080_20,
        Self::P1080_10,
        Self::P720_4,
        Self::P480_1_5,
    ];

    pub(super) fn value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Original => "original",
            Self::K4_40 => "4k-40",
            Self::P1080_20 => "1080p-20",
            Self::P1080_10 => "1080p-10",
            Self::P720_4 => "720p-4",
            Self::P480_1_5 => "480p-1.5",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Original => "Original (Direct)",
            Self::K4_40 => "4K · 40 Mbps",
            Self::P1080_20 => "1080p · 20 Mbps",
            Self::P1080_10 => "1080p · 10 Mbps",
            Self::P720_4 => "720p · 4 Mbps",
            Self::P480_1_5 => "480p · 1.5 Mbps",
        }
    }

    pub(super) fn from_value(v: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.value() == v)
    }

    pub(super) fn cap(self) -> (jellyfin::QualityMode, Option<u64>, Option<u32>, bool) {
        match self {
            Self::Auto => (jellyfin::QualityMode::Auto, None, None, false),
            Self::Original => (jellyfin::QualityMode::Original, None, None, false),
            Self::K4_40 => (
                jellyfin::QualityMode::Auto,
                Some(40_000_000),
                Some(2160),
                true,
            ),
            Self::P1080_20 => (
                jellyfin::QualityMode::Auto,
                Some(20_000_000),
                Some(1080),
                true,
            ),
            Self::P1080_10 => (
                jellyfin::QualityMode::Auto,
                Some(10_000_000),
                Some(1080),
                true,
            ),
            Self::P720_4 => (
                jellyfin::QualityMode::Auto,
                Some(4_000_000),
                Some(720),
                true,
            ),
            Self::P480_1_5 => (
                jellyfin::QualityMode::Auto,
                Some(1_500_000),
                Some(480),
                true,
            ),
        }
    }
}

pub(crate) struct MediaControls {
    pub enabled: Entity<HikSwitch>,
    pub show_box: Entity<HikSwitch>,
    pub size: Entity<HikSlider>,
    speed: Entity<HikSlider>,
    audio: Entity<HikSelect>,
    captions: Entity<HikSelect>,
    quality: Entity<HikSelect>,
    source: Entity<HikSelect>,
    openers: [FocusHandle; 4],
    pub color: Entity<HikColorPicker>,
    anchors: [Rc<Cell<gpui::Bounds<gpui::Pixels>>>; 4],
    current: Option<Menu>,
    sleep: sleep::SleepTimer,
    audio_delay: Entity<HikSlider>,
    audio_delay_seconds: f64,
    timing: Entity<HikSlider>,
    pub(super) quality_tier: QualityTier,
    pub(super) switching_quality: bool,
    pub(super) switch_target_secs: Option<f64>,
    pub(super) switch_rollback_tier: Option<QualityTier>,
    pub(super) switch_generation: u64,
    layer: std::rc::Weak<()>,
    pub(super) dialog: Option<u64>,
}
fn rate(percent: u16) -> String {
    format!("{}×", percent as f32 / 100.)
}
impl MediaControls {
    pub(crate) fn new(
        shell: &HikAppShell<Session>,
        prefs: &preferences::Choices,
        w: &mut Window,
        cx: &mut Context<Session>,
    ) -> Self {
        let mut select = |id: &'static str, title: &'static str, items: Vec<SelectItem>| {
            cx.new(|cx| HikSelect::new(id, title, SelectState::new(items, 0), shell.overlays(), cx))
        };
        let captions = select("media-captions", "Subtitle language", vec![]);
        let audio = select("media-audio", "Audio quality", vec![]);
        let source = select("media-source", "Source file", vec![]);
        let quality = select(
            "media-quality",
            "Video quality",
            QualityTier::ALL
                .into_iter()
                .map(|tier| SelectItem::new(tier.value(), tier.label()))
                .collect(),
        );
        cx.subscribe(&captions, |v, _, e: &SelectChanged, cx| {
            v.choose_subtitle(&e.0.value, cx);
        })
        .detach();
        cx.subscribe(&audio, |v, _, e: &SelectChanged, _| {
            if let Ok(id) = e.0.value.parse()
                && v.watch.active_tracks().audio.iter().any(|t| t.id == id)
                && let Some(p) = v.watch.active_engine()
            {
                p.select_audio(id);
            }
        })
        .detach();
        cx.subscribe_in(&quality, w, |v, _, e: &SelectChanged, w, cx| {
            if let Some(tier) = QualityTier::from_value(&e.0.value) {
                v.shell.overlays().dismiss(w, cx);
                v.switch_quality(tier, None, w, cx);
            }
        })
        .detach();
        cx.subscribe_in(&source, w, |v, _, e: &SelectChanged, w, cx| {
            v.shell.overlays().dismiss(w, cx);
            v.switch_quality(v.media.quality_tier, Some(e.0.value.to_string()), w, cx);
        })
        .detach();
        let show_box = cx.new(|cx| {
            HikSwitch::new(
                "subtitle-box",
                "Show box",
                SwitchState::new(prefs.boxed_subtitles),
                cx,
            )
        });
        let size = cx.new(|cx| {
            HikSlider::new(
                "subtitle-size",
                "Size",
                "Subtitle size in percent",
                "%",
                SliderState::new(
                    f64::from(prefs.subtitle_scale),
                    f64::from(*SUBTITLE_SIZES.start()),
                    f64::from(*SUBTITLE_SIZES.end()),
                    5.,
                    100.,
                ),
                shell.scroll_activity(),
                cx,
            )
            .with_edit_events()
        });
        let speed = cx.new(|cx| {
            HikSlider::new(
                "media-speed",
                "Speed",
                "Playback speed",
                "×",
                SliderState::new(1., 0.25, 3., 0.05, 1.),
                shell.scroll_activity(),
                cx,
            )
        });
        cx.subscribe(&speed, |v, _, e: &SliderChanged, cx| {
            v.apply_speed((e.value * 100.).round() as u16, cx);
        })
        .detach();
        let audio_delay = cx.new(|cx| {
            HikSlider::new(
                "media-audio-delay",
                "Audio delay",
                "Audio delay in seconds",
                " s",
                SliderState::new(
                    sleep::AUDIO_DELAY_DEFAULT,
                    sleep::AUDIO_DELAY_MIN,
                    sleep::AUDIO_DELAY_MAX,
                    sleep::AUDIO_DELAY_STEP,
                    sleep::AUDIO_DELAY_DEFAULT,
                ),
                shell.scroll_activity(),
                cx,
            )
        });
        let timing = cx.new(|cx| {
            HikSlider::new(
                "media-timing",
                "Subtitle delay",
                "Subtitle delay in seconds",
                " s",
                SliderState::new(0., -10., 10., 0.1, 0.),
                shell.scroll_activity(),
                cx,
            )
        });
        cx.subscribe(&show_box, |v, _, e: &SwitchChanged, cx| {
            v.edit_preferences(|p| p.boxed_subtitles = e.on, cx);
            cx.notify();
        })
        .detach();
        // Render from the slider during a drag and persist only its final value.
        cx.subscribe(&size, |v, _, e: &SliderEdit, cx| {
            if let SliderEdit::Committed { value } = *e {
                v.edit_preferences(|p| p.subtitle_scale = value.round() as u16, cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&audio_delay, |v, _, e: &SliderChanged, _| {
            let delay = sleep::sanitize_audio_delay(e.value);
            v.media.audio_delay_seconds = delay;
            if let Some(p) = v.watch.active_engine() {
                p.audio_delay(delay);
            }
        })
        .detach();
        cx.subscribe(&timing, |v, _, e: &SliderChanged, _| {
            if let Some(p) = v.watch.active_engine() {
                p.subtitle_delay(e.value);
            }
        })
        .detach();
        let enabled = cx.new(|cx| {
            HikSwitch::new(
                "subtitle-enabled",
                "Show subtitles",
                SwitchState::new(prefs.subtitles_enabled),
                cx,
            )
        });
        cx.subscribe(&enabled, |v, _, e: &SwitchChanged, cx| {
            v.edit_preferences(|prefs| prefs.subtitles_enabled = e.on, cx);
            v.watch.restore_subtitles = e.on;
            if !e.on {
                v.apply_subtitle("off", false, cx);
            }
            cx.notify();
        })
        .detach();
        let color = cx.new(|cx| {
            HikColorPicker::new(
                "subtitle-color-picker",
                "Subtitle colour",
                ColorPickerState::from_hex(&prefs.subtitle_color),
                shell.overlays(),
                cx,
            )
            .compact(true)
        });
        cx.subscribe(&color, |v, _, e: &ColorChanged, cx| {
            let hex = e.0.to_uppercase();
            if is_valid_subtitle_color(&hex) {
                v.edit_preferences(|p| p.subtitle_color = hex, cx);
                cx.notify();
            }
        })
        .detach();
        Self {
            enabled,
            show_box,
            size,
            speed,
            captions,
            audio,
            quality,
            source,
            openers: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            color,
            anchors: Default::default(),
            current: None,
            sleep: Default::default(),
            audio_delay,
            audio_delay_seconds: sleep::AUDIO_DELAY_DEFAULT,
            timing,
            quality_tier: if prefs.original_quality {
                QualityTier::Original
            } else {
                QualityTier::Auto
            },
            switching_quality: false,
            switch_target_secs: None,
            switch_rollback_tier: None,
            switch_generation: 0,
            layer: Default::default(),
            dialog: None,
        }
    }

    pub(crate) fn sync_default_quality(&mut self, original: bool, cx: &mut Context<Session>) {
        let tier = if original {
            QualityTier::Original
        } else {
            QualityTier::Auto
        };
        self.quality_tier = tier;
        self.quality
            .update(cx, |s, cx| s.set_by_value(tier.value(), cx));
    }

    pub(super) fn cancel_quality_switch(&mut self) {
        self.switch_generation = self.switch_generation.wrapping_add(1);
        self.switching_quality = false;
        self.switch_target_secs = None;
        self.switch_rollback_tier = None;
    }

    pub(super) fn cancel_quality_switch_with_rollback(&mut self, cx: &mut Context<Session>) {
        let rollback = self.switch_rollback_tier.take();
        self.cancel_quality_switch();
        if let Some(previous_tier) = rollback
            && self.quality_tier != previous_tier
        {
            self.quality_tier = previous_tier;
            self.quality
                .update(cx, |s, cx| s.set_by_value(previous_tier.value(), cx));
        }
    }

    pub(super) fn audio_delay_seconds(&self) -> f64 {
        self.audio_delay_seconds
    }
    pub(super) fn over_buttons(&self, position: gpui::Point<gpui::Pixels>) -> bool {
        self.anchors
            .iter()
            .any(|anchor| anchor.get().contains(&position))
    }

    pub(super) fn open(&self) -> bool {
        self.layer.strong_count() != 0
    }
}

fn track_choices(
    tracks: &[player::Track],
    external: &[jellyfin::Subtitle],
    subtitles: bool,
) -> (Vec<SelectItem>, String) {
    let mut items = vec![];
    let mut selected = String::new();
    if subtitles {
        selected = "off".into();
        items.push(SelectItem::new("off", "Off"));
    }
    for english in [true, false] {
        let group = if english { "English" } else { "Other tracks" };
        let start = items.len();
        for t in tracks.iter().filter(|t| t.english == english) {
            if t.selected {
                selected = t.id.to_string();
            }
            let label = if t.bitmap {
                format!("{} · Image", t.label)
            } else {
                t.label.clone()
            };
            items.push(SelectItem::new(t.id.to_string(), label).group(group));
        }
        for t in external.iter().filter(|t| t.english == english) {
            items.push(
                SelectItem::new(format!("jf-{}", t.index), format!("{} · Jellyfin", t.label))
                    .group(group),
            );
        }
        items[start..].sort_by_cached_key(|item| item.label.to_lowercase());
    }
    if items.is_empty() {
        items.push(SelectItem::new("none", "No audio tracks").disabled(true));
    }
    (items, selected)
}

// Store only a language code. Track IDs and titles are specific to one movie.
fn language(code: &str, english: bool) -> String {
    if english {
        return "en".into();
    }
    let code = code
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match code.as_str() {
        "eng" => "en",
        "fra" | "fre" => "fr",
        "spa" => "es",
        "ger" | "deu" => "de",
        "ita" => "it",
        "jpn" => "ja",
        "chi" | "zho" => "zh",
        "por" => "pt",
        "kor" => "ko",
        "rus" => "ru",
        "ara" => "ar",
        "nld" | "dut" => "nl",
        "hin" => "hi",
        "swe" => "sv",
        "pol" => "pl",
        _ if (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase()) => {
            return code;
        }
        _ => "und",
    }
    .into()
}
fn preferred(
    tracks: &[player::Track],
    external: &[jellyfin::Subtitle],
    wanted: &str,
) -> Option<String> {
    // Both adapters mark forced dialogue in the label. Prefer full captions,
    // then movable text, then an embedded copy to avoid an extra request.
    let embedded = tracks
        .iter()
        .map(|t| (&t.language, t.english, &t.label, t.bitmap, false, t.id));
    let sidecars = external.iter().map(|t| {
        (
            &t.language,
            t.english,
            &t.label,
            false,
            true,
            i64::from(t.index),
        )
    });
    embedded
        .chain(sidecars)
        .filter_map(|(lang, english, label, bitmap, sidecar, id)| {
            let code = language(lang, english);
            if code != wanted && code != "en" {
                return None;
            }
            let forced = label
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.eq_ignore_ascii_case("forced"));
            Some(((code != wanted, forced, bitmap, sidecar), id))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|((_, _, _, sidecar), id)| {
            if sidecar {
                format!("jf-{id}")
            } else {
                id.to_string()
            }
        })
}
impl Session {
    fn media_ready(&self) -> bool {
        self.showing_player()
            && !self.watch.screening.in_break()
            && ((self.watch.engine.is_some() && !self.watch.screening.pre_show())
                || self.watch.screening.preview_engine().is_some())
    }

    pub(super) fn switch_quality(
        &mut self,
        tier: QualityTier,
        source_id: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = self.watch.state.position;
        self.switch_quality_at(tier, source_id, pos, w, cx);
    }

    pub(super) fn switch_quality_at(
        &mut self,
        tier: QualityTier,
        source_id: Option<String>,
        position: f64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rollback_tier = self.media.quality_tier;
        self.switch_quality_at_with_rollback(tier, rollback_tier, source_id, position, w, cx);
    }

    fn switch_quality_at_with_rollback(
        &mut self,
        tier: QualityTier,
        rollback_tier: QualityTier,
        source_id: Option<String>,
        position: f64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media.switching_quality
            || self.watch.screening.pre_show()
            || self.watch.screening.in_break()
            || self.watch.retry.is_active()
            || self.watch.episodes.counting_down()
        {
            return;
        }
        let Some((server, mut movie, current_source, art)) = self.watch.retry.active_target()
        else {
            return;
        };
        let source = source_id
            .as_deref()
            .and_then(|id| movie.sources.iter().find(|s| s.id == id).cloned())
            .unwrap_or(current_source);
        let (mode, explicit_bps, max_height, force_transcode) = tier.cap();
        let cap_bps = explicit_bps.or_else(|| {
            let est = self.library.throughput.estimate(&server.id, Instant::now());
            jellyfin::max_bitrate_for_mode(mode, est)
        });
        let max_pos = if movie.duration.is_finite() && movie.duration > 1.0 {
            (movie.duration - 1.0).max(0.)
        } else if movie.duration.is_finite() && movie.duration > 0. {
            movie.duration
        } else {
            position.max(0.)
        };
        movie.resume = if position.is_finite() {
            position.clamp(0., max_pos)
        } else {
            0.
        };
        let previous_tier = rollback_tier;
        self.media.quality_tier = tier;
        self.media.switching_quality = true;
        self.media.switch_target_secs = Some(movie.resume);
        self.media.switch_rollback_tier = Some(rollback_tier);
        self.media.switch_generation = self.media.switch_generation.wrapping_add(1);
        let switch_gen = self.media.switch_generation;
        let epoch = self.epoch;
        let screening_id = self.watch.screening_id;
        let expected_identity = self.watch.identity.clone();
        let request = jellyfin::StreamRequest {
            mode,
            max_bitrate_bps: cap_bps,
            allow_conversion: true,
        };
        let executor = cx.background_executor().clone();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let negotiated = executor
                .spawn(async move {
                    let offer = server.negotiate_stream_tier(
                        &movie,
                        &source,
                        request,
                        max_height,
                        force_transcode,
                    )?;
                    let stream = match offer {
                        jellyfin::StreamOffer::Ready(s)
                        | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
                    };
                    Ok::<_, String>((server, movie, source, stream))
                })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.media.switch_generation != switch_gen || v.quitting {
                        return;
                    }
                    v.media.switching_quality = false;
                    v.media.switch_target_secs = None;
                    v.media.switch_rollback_tier = None;
                    let valid_context = if v.watch_together_controls_playback() {
                        v.watch.screening_id == screening_id
                            && v.watch.identity == expected_identity
                    } else {
                        v.epoch == epoch && v.showing_player()
                    };
                    if !valid_context
                        || v.watch.screening.pre_show()
                        || v.watch.screening.in_break()
                        || v.watch.retry.is_active()
                        || v.watch.episodes.counting_down()
                        || v.watch.state.ended
                        || v.watch.engine.is_none()
                    {
                        v.watch.pending_transcode_seek = None;
                        v.watch.pending_transcode_crossing = None;
                        v.watch.pending_switch_paused = None;
                        let _ = v.watch.screening.clear_transcode_break_guard();
                        v.media.quality_tier = previous_tier;
                        v.media
                            .quality
                            .update(cx, |s, cx| s.set_by_value(previous_tier.value(), cx));
                        return;
                    }
                    match negotiated {
                        Ok((server, movie, source, stream)) => {
                            if let Some(newer_target) = v.watch.pending_transcode_seek.take() {
                                v.switch_quality_at_with_rollback(
                                    tier,
                                    previous_tier,
                                    Some(source.id),
                                    newer_target,
                                    w,
                                    cx,
                                );
                                return;
                            }
                            v.launch_feature_with_options(
                                stream,
                                (server, movie, source),
                                false,
                                art,
                                true,
                                w,
                                cx,
                            );
                        }
                        Err(err) => {
                            v.watch.pending_transcode_seek = None;
                            v.watch.pending_transcode_crossing = None;
                            v.watch.pending_switch_paused = None;
                            let had_transcode_guard =
                                v.watch.screening.clear_transcode_break_guard();
                            if v.watch_together_controls_playback()
                                && let Some(room) = v.watch_together.room.as_mut()
                            {
                                room.abort_seek_wait();
                                if had_transcode_guard {
                                    room.mark_seek_failed();
                                }
                            }
                            v.media.quality_tier = previous_tier;
                            v.media
                                .quality
                                .update(cx, |s, cx| s.set_by_value(previous_tier.value(), cx));
                            if v.showing_player() {
                                v.fail(err, cx);
                            } else if v.watch_together_controls_playback() {
                                v.push_watch_together_toast(err, ToastTone::Warn, cx);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
    fn choose_subtitle(&mut self, value: &str, cx: &mut Context<Self>) {
        if !self.media_ready() {
            return;
        }
        self.watch.restore_subtitles = false;
        self.apply_subtitle(value, true, cx);
    }
    pub(super) fn restore_captions(&mut self, cx: &mut Context<Self>) {
        if !self.showing_player()
            || self.watch.screening.pre_show()
            || self.watch.screening.in_break()
            || self.watch.engine.is_none()
        {
            return;
        }
        let tracks = &self.watch.state.tracks.subtitles;
        let external = self
            .watch
            .external
            .as_ref()
            .map_or(&[][..], |s| s.external_subtitles.as_slice());
        if !self.watch.state.tracks.loaded {
            return;
        }
        self.watch.restore_subtitles = false;
        if let Some(value) = preferred(
            tracks,
            external,
            &self.preferences.snapshot().subtitle_language,
        ) {
            self.apply_subtitle(&value, false, cx);
        }
    }
    fn remember_track(&mut self, code: Option<String>, cx: &mut Context<Self>) {
        let enabled = code.is_some();
        self.edit_preferences(
            |prefs| {
                prefs.subtitles_enabled = enabled;
                if let Some(code) = code {
                    prefs.subtitle_language = code;
                }
            },
            cx,
        );
        self.media
            .enabled
            .update(cx, |s, cx| s.set_value(enabled, cx));
    }
    fn apply_subtitle(&mut self, value: &str, remember: bool, cx: &mut Context<Self>) {
        self.watch.subtitle_job = None;
        self.watch.loading_subtitle = None;
        self.watch.subtitle_failed = false;
        cx.notify();
        let in_trailer = self.watch.screening.preview_engine().is_some();
        let Some(p) = self.watch.active_engine() else {
            return;
        };
        if value == "off" {
            p.select_subtitle(None);
            if remember && !in_trailer {
                self.remember_track(None, cx);
            }
            return;
        }
        if let Ok(id) = value.parse::<i64>()
            && let Some(t) = self
                .watch
                .active_tracks()
                .subtitles
                .iter()
                .find(|t| t.id == id)
        {
            let code = language(&t.language, t.english);
            if let Some(p) = self.watch.active_engine() {
                p.select_subtitle(Some(id));
            }
            if remember && !in_trailer {
                self.remember_track(Some(code), cx);
            }
            return;
        }
        if in_trailer {
            return;
        }
        let Some(index) = value
            .strip_prefix("jf-")
            .and_then(|s| s.parse::<i32>().ok())
        else {
            return;
        };
        let Some(stream) = self.watch.external.clone() else {
            return;
        };
        let Some(t) = stream
            .external_subtitles
            .iter()
            .find(|t| t.index == index)
            .cloned()
        else {
            return;
        };
        self.watch.loading_subtitle = Some(index);
        let generation = self.watch.screening_id;
        let worker = cx.background_executor().clone();
        self.watch.subtitle_job = Some(cx.spawn(async move |weak, cx| {
            let code = language(&t.language, t.english);
            let result = worker
                .spawn(async move {
                    let bytes = stream.subtitle(index).ok()?;
                    player::prepare_subtitle(t.label, t.language, bytes)
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if v.watch.screening_id != generation || v.watch.loading_subtitle != Some(index) {
                    return;
                }
                v.watch.loading_subtitle = None;
                match result {
                    Some(prepared) => {
                        if let Some(p) = &v.watch.engine {
                            p.attach_subtitle(prepared);
                            if remember {
                                v.remember_track(Some(code), cx);
                            }
                            if let Some(s) = &mut v.watch.external {
                                s.external_subtitles.retain(|t| t.index != index);
                            }
                        }
                    }
                    None => {
                        v.watch.subtitle_failed = true;
                        let selected = v
                            .watch
                            .active_tracks()
                            .subtitles
                            .iter()
                            .find(|track| track.selected)
                            .map_or_else(|| "off".to_owned(), |track| track.id.to_string());
                        v.media
                            .captions
                            .update(cx, |s, cx| s.set_by_value(&selected, cx));
                        if !v.media.open() {
                            v.fail(
                                "Could not load this subtitle from Jellyfin. Try another track.",
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        }));
    }
    pub(super) fn toggle_captions(&mut self, cx: &mut Context<Self>) {
        if !self.media_ready() {
            return;
        }
        let in_trailer = self.watch.screening.preview_engine().is_some();
        let tracks = &self.watch.active_tracks().subtitles;
        let external = if in_trailer {
            &[][..]
        } else {
            self.watch
                .external
                .as_ref()
                .map_or(&[][..], |s| s.external_subtitles.as_slice())
        };
        let (choices, current) = track_choices(tracks, external, true);
        if current != "off" || self.watch.loading_subtitle.is_some() {
            self.choose_subtitle("off", cx);
        } else if let Some(value) = preferred(
            tracks,
            external,
            &self.preferences.snapshot().subtitle_language,
        )
        .or_else(|| choices.get(1).map(|i| i.value.to_string()))
        {
            self.choose_subtitle(&value, cx);
        } else {
            self.alerts.host.update(cx, |h, cx| {
                h.push("No subtitle tracks available.", ToastTone::Neutral, cx)
            });
        }
        self.watch.show();
        cx.notify();
    }
}

mod popup;
use popup::Menu;

#[cfg(all(test, debug_assertions))]
fn setup_player(cx: &mut gpui::TestAppContext) -> (Entity<Session>, &mut gpui::VisualTestContext) {
    let (view, cx) = crate::tests::setup(cx);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Player;
            v.watch.image = Some(Arc::new(RenderImage::new(smallvec::smallvec![
                image::Frame::new(image::RgbaImage::new(16, 9))
            ])));
            v.watch.state.paused = true;
            cx.notify();
        });
    });
    (view, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires bundled libmpv and the loopback Jellyfin fixture"]
    fn native_subtitle_roundtrip() {
        let server = Server::login("http://127.0.0.1:18954", "test", "test").unwrap();
        let movies = server.movies(0, "").unwrap();
        let movie = movies.iter().find(|m| m.id == "home-0").unwrap();
        let stream = server.stream(movie, &movie.sources[0]).unwrap();
        assert_eq!(
            preferred(&[], &stream.external_subtitles, "en").as_deref(),
            Some("jf-3")
        );
        assert_eq!(
            preferred(&[], &stream.external_subtitles, "fr").as_deref(),
            Some("jf-2")
        );
        let player = Player::open(stream.url.clone(), stream.authorization.clone(), 0.);
        let wait = |predicate: fn(&Snapshot) -> bool| {
            let start = Instant::now();
            loop {
                let s = player.poll();
                if predicate(&s) {
                    break s;
                }
                assert!(
                    s.error.is_none() && !s.ended && start.elapsed() < Duration::from_secs(8),
                    "Movie at {}s, tracks {:?}, error {:?}",
                    s.position,
                    s.tracks,
                    s.error
                );
                thread::sleep(Duration::from_millis(20));
            }
        };
        player.boxed_subtitles(true);
        let s = wait(|s| s.position > 0.1);
        assert!(s.tracks.text.is_empty());
        player.speed(1.25);
        player.subtitle_delay(-0.2);
        let t = &stream.external_subtitles[0];
        player.attach_subtitle(
            player::prepare_subtitle(
                t.label.clone(),
                t.language.clone(),
                stream.subtitle(t.index).unwrap(),
            )
            .unwrap(),
        );
        let s = wait(|s| {
            s.tracks.boxed
                && s.tracks.text.contains("Local caption")
                && (s.tracks.speed - 1.25).abs() < 0.001
                && (s.tracks.delay + 0.2).abs() < 0.001
        });
        let id = s
            .tracks
            .subtitles
            .iter()
            .find(|t| t.english && t.selected)
            .unwrap()
            .id;
        player.select_subtitle(None);
        wait(|s| s.tracks.text.is_empty() && !s.tracks.subtitles.iter().any(|t| t.selected));
        player.select_subtitle(Some(id));
        wait(|s| s.tracks.text.contains("Local caption"));
        player.speed(0.25);
        wait(|s| (s.tracks.speed - 0.25).abs() < 0.001);
        player.speed(3.);
        wait(|s| (s.tracks.speed - 3.).abs() < 0.001);
    }
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn playback_options_share_caption_preferences_with_settings(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup_player(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            let pos = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("Missing {id}"))
                .center();
            cx.simulate_click(pos, Default::default());
            draw(cx);
        };
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        draw(cx);
        cx.update(|w, app| view.update(app, |v, cx| v.show_media_panel(Menu::Captions, w, cx)));
        draw(cx);
        assert!(cx.debug_bounds("media-panel").is_some());
        assert!(!view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));
        click(cx, "subtitle-box");
        cx.update(|w, app| w.focus(&view.read(app).media.size.focus_handle(app), app));
        assert_eq!(
            view.read_with(cx, |v, _| v.preferences.snapshot().subtitle_scale),
            100
        );
        for (key, scale) in [("home", 50), ("end", 200)] {
            cx.simulate_keystrokes(key);
            draw(cx);
            assert_eq!(
                view.read_with(cx, |v, _| v.preferences.snapshot().subtitle_scale),
                scale
            );
        }
        for _ in 0..15 {
            cx.simulate_keystrokes("left");
        }
        draw(cx);
        let prefs = view.read_with(cx, |v, _| v.preferences.snapshot());
        assert!(prefs.boxed_subtitles);
        assert_eq!(prefs.subtitle_scale, 125);
        assert!(!prefs.subtitles_enabled);
        click(cx, "media-done");
        assert!(cx.debug_bounds("media-panel").is_none());
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx))
            })
        });
        draw(cx);
        click(cx, "settings-cat-subtitles");
        click(cx, "subtitle-box");
        click(cx, "subtitle-enabled");
        let prefs = view.read_with(cx, |v, _| v.preferences.snapshot());
        assert!(prefs.subtitles_enabled);
        assert!(!prefs.boxed_subtitles);
        assert_eq!(prefs.subtitle_scale, 125);
    }
    #[test]
    fn english_tracks_sort_first_without_turning_on_subtitles() {
        let make = |id, english| player::Track {
            id,
            label: format!("Track {id}"),
            language: if english { "eng" } else { "fra" }.into(),
            english,
            bitmap: false,
            selected: false,
        };
        assert_eq!(
            preferred(&[make(2, false), make(7, true)], &[], "fr").as_deref(),
            Some("2")
        );
        assert_eq!(
            preferred(&[make(2, false), make(7, true)], &[], "de").as_deref(),
            Some("7")
        );
        assert_eq!(preferred(&[make(2, false)], &[], "en"), None);
        assert_eq!(language("en-AU", false), "en");
        let mut forced = make(3, true);
        forced.label = "English · Forced".into();
        let sidecar = jellyfin::Subtitle {
            label: "English".into(),
            language: "en-US".into(),
            index: 8,
            english: true,
        };
        assert_eq!(
            preferred(&[forced], &[sidecar], "en").as_deref(),
            Some("jf-8")
        );
        let (rows, value) = track_choices(&[make(2, false), make(4, true)], &[], true);
        assert_eq!(value, "off");
        assert_eq!(rows[1].value, "4");
        assert_eq!(rows[2].value, "2");
        assert_eq!(rate(125), "1.25×");
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn restore_captions_waits_for_feature_after_pre_show_and_break(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup_player(cx);
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.restore_subtitles = true;
                v.watch.state.tracks = Arc::new(player::Tracks {
                    loaded: true,
                    boxed: true,
                    subtitles: vec![player::Track {
                        id: 1,
                        language: "eng".into(),
                        label: "English".into(),
                        english: true,
                        bitmap: false,
                        selected: false,
                    }],
                    ..Default::default()
                });
                // Without an active feature engine (or during pre-show/break), restore_captions must wait.
                v.restore_captions(cx);
                assert!(v.watch.restore_subtitles);
            });
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn auto_override_initializes_quality_tier_and_seek_during_switch_queues_target(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = setup_player(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                // Finding 6: with Original Quality preference enabled, launching a stream
                // negotiated with an explicit Auto override must initialize quality_tier to Auto.
                v.edit_preferences(|p| p.original_quality = true, cx);
                v.media.sync_default_quality(true, cx);
                assert_eq!(v.media.quality_tier, QualityTier::Original);

                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = format!("http://{}", listener.local_addr().unwrap());
                let worker = std::thread::spawn(move || {
                    for body in [
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                        r#"{"Id":"s1","ServerName":"Home"}"#,
                        r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":true,"Container":"mkv"}]}"#,
                    ] {
                        let (mut stream, _) = listener.accept().unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = std::io::Read::read(&mut stream, &mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                    }
                });
                let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
                let movie = jellyfin::Movie::parse(
                    &serde_json::json!({
                        "Id": "m1",
                        "Type": "Movie",
                        "Name": "Film",
                        "RunTimeTicks": 36_000_000_000u64,
                        "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
                    }),
                    &server.id,
                )
                .unwrap();
                let source = movie.sources[0].clone();
                let offer = server
                    .negotiate_stream(
                        &movie,
                        &source,
                        jellyfin::StreamRequest {
                            mode: jellyfin::QualityMode::Auto,
                            max_bitrate_bps: None,
                            allow_conversion: true,
                        },
                    )
                    .unwrap();
                worker.join().unwrap();
                let stream = match offer {
                    jellyfin::StreamOffer::Ready(s)
                    | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
                };
                assert_eq!(stream.quality, jellyfin::QualityMode::Auto);

                v.launch_feature_with_options(
                    stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                assert_eq!(v.media.quality_tier, QualityTier::Auto);

                // Finding 7: seeking a seekable outgoing stream while switching quality
                // must also record pending_transcode_seek so the replacement stream won't jump back.
                v.watch.state.seekable = true;
                v.watch.state.duration = 3600.0;
                v.media.switching_quality = true;
                v.seek_player_or_trailer(500.0, cx);
                assert_eq!(v.watch.pending_transcode_seek, Some(500.0));
            });
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn changing_default_quality_setting_preserves_active_stream_tier(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = setup_player(cx);
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = format!("http://{}", listener.local_addr().unwrap());
                let worker = std::thread::spawn(move || {
                    for body in [
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                        r#"{"Id":"s1","ServerName":"Home"}"#,
                        r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":true,"Container":"mkv"}]}"#,
                    ] {
                        let (mut stream, _) = listener.accept().unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = std::io::Read::read(&mut stream, &mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                    }
                });
                let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
                let movie = jellyfin::Movie::parse(
                    &serde_json::json!({
                        "Id": "m1",
                        "Type": "Movie",
                        "Name": "Film",
                        "RunTimeTicks": 36_000_000_000u64,
                        "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
                    }),
                    &server.id,
                )
                .unwrap();
                let source = movie.sources[0].clone();
                let offer = server
                    .negotiate_stream(
                        &movie,
                        &source,
                        jellyfin::StreamRequest {
                            mode: jellyfin::QualityMode::Auto,
                            max_bitrate_bps: None,
                            allow_conversion: true,
                        },
                    )
                    .unwrap();
                worker.join().unwrap();
                let stream = match offer {
                    jellyfin::StreamOffer::Ready(s)
                    | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
                };
                v.launch_feature_with_options(
                    stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                assert_eq!(v.media.quality_tier, QualityTier::Auto);
                assert!(v.watch.retry.active_target().is_some());
                // Open Playback settings and flip Streaming quality to Original Quality.
                assert!(v.dispatch_shell_action(ShellAction::Settings, w, cx));
                v.settings.update(cx, |sheet, cx| {
                    let _ = sheet.select("playback", w, cx);
                });
            });
        });
        vcx.update(|w, app| w.draw(app).clear(app));
        // Toggle the streaming quality preference via the UI control.
        let bounds = vcx
            .debug_bounds("stream-quality")
            .expect("stream-quality control");
        vcx.simulate_click(bounds.center(), gpui::Modifiers::default());
        vcx.update(|w, app| w.draw(app).clear(app));
        vcx.simulate_keystrokes("down enter");
        vcx.update(|w, app| w.draw(app).clear(app));
        vcx.update(|_, app| {
            view.update(app, |v, _| {
                assert!(v.preferences.snapshot().original_quality);
                // Active stream tier MUST remain Auto until next movie launch.
                assert_eq!(v.media.quality_tier, QualityTier::Auto);
            });
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn compact_transcode_seek_preserves_library_page_on_expand(cx: &mut gpui::TestAppContext) {
        let (view, vcx) = setup_player(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    if playback_calls == 1 {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/m1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                        )
                    } else {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps2","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/m1/stream.ts?PlaySessionId=ps2&VideoCodec=h264","Container":"mkv"}]}"#,
                        )
                    }
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if playback_calls >= 2 {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "m1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let initial_offer = server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap();
        let initial_stream = match initial_offer {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };

        let saved_epoch = vcx.update(|w, app| {
            view.update(app, |v, cx| {
                // Launch initial feature, then browse back to Library while keeping player alive.
                v.launch_feature_with_options(
                    initial_stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                v.go(PageId::Library, cx);
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("library", cx));
                // Enter Compact mode from Library.
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(v.shell.is_compact());
                assert!(v.page == PageId::Library);
                let epoch = v.epoch;
                // Trigger a seamless transcode seek inside Compact mode.
                v.switch_quality_at(v.media.quality_tier, None, 240.0, w, cx);
                epoch
            })
        });
        vcx.run_until_parked();
        worker.join().unwrap();

        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                // Seamless replacement in Compact mode MUST complete and preserve Library page, nav, and epoch.
                assert!(!v.media.switching_quality);
                assert!(v.watch.engine.is_some());
                assert!(v.watch.retry.active_target().is_some());
                assert!(v.shell.is_compact());
                assert!(v.page == PageId::Library);
                assert_eq!(v.discovery.nav.read(cx).selected(), "library");
                assert_eq!(v.epoch, saved_epoch);
                // Active playback in Compact mode is monitored and holds display inhibition.
                assert!(v.watch.monitor_running);
                v.watch.state.paused = false;
                v.watch.awake.set(true);
                assert!(v.watch.awake.is_active());
                // Expanding out of Compact mode returns cleanly to Library.
                assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
                assert!(!v.shell.is_compact());
                assert!(v.page == PageId::Library);
            });
        });
        // Advance through the next monitor tick without rendering: expanding back to Library
        // must invoke `pause_for_browsing`, pausing playback, stopping monitoring, and
        // releasing display inhibition.
        vcx.background_executor
            .advance_clock(std::time::Duration::from_millis(50));
        vcx.run_until_parked();
        vcx.update(|_, app| {
            view.update(app, |v, _| {
                assert!(v.watch.state.paused);
                assert!(!v.watch.monitor_running);
                assert!(!v.watch.awake.is_active());
            });
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn background_syncplay_transcode_seek_completes_while_browsing_discovery(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = setup_player(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    if playback_calls == 1 {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/m1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                        )
                    } else {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps2","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/m1/stream.ts?PlaySessionId=ps2&VideoCodec=h264","Container":"mkv"}]}"#,
                        )
                    }
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "m1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let initial_stream = match server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        let (socket, _tx) = crate::jellyfin::socket::SyncSocket::test_channel();
        let group = crate::jellyfin::syncplay::SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: crate::jellyfin::syncplay::GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };

        let discovery_epoch = vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = syncplay::WatchTogether::connect(server.clone(), group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("m1".into());
                v.watch_together.room = Some(room);
                v.launch_feature_with_options(
                    initial_stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                // Navigate to Discovery (simulating watching a standalone reel while SyncPlay runs).
                v.go(PageId::Discovery, cx);
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("discovery", cx));
                assert!(!v.showing_player());
                assert!(v.watch_together_controls_playback());
                // Simulate an unrelated foreground quality override/selection while browsing.
                v.library.quality_override = Some(jellyfin::QualityMode::Original);
                v.library.allow_conversion_once = true;
                // Start background SyncPlay transcode seek to 240s, then bump epoch via browsing.
                v.switch_quality_at(v.media.quality_tier, None, 240.0, w, cx);
                v.epoch += 1;
                v.epoch
            })
        });
        vcx.run_until_parked();

        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                // Background transcode seek MUST complete at 240s without navigating away from Discovery
                // or wiping unrelated foreground picker state.
                assert!(!v.media.switching_quality);
                assert!((v.watch.state.position - 240.0).abs() < 1.0);
                assert!(v.page == PageId::Discovery);
                assert_eq!(v.discovery.nav.read(cx).selected(), "discovery");
                assert_eq!(v.epoch, discovery_epoch);
                assert_eq!(
                    v.library.quality_override,
                    Some(jellyfin::QualityMode::Original)
                );
                assert!(v.library.allow_conversion_once);
                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        worker.join().unwrap();
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn failed_syncplay_transcode_seek_aborts_seek_wait_without_false_ready(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = setup_player(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let (sent_tx, sent_rx) = std::sync::mpsc::channel::<String>();
        let worker = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("").to_owned();
                let _ = sent_tx.send(first_line.clone());
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    if playback_calls == 1 {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/m1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                        )
                    } else {
                        ("500 Internal Server Error", "transcode failed")
                    }
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "m1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let initial_stream = match server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        let (socket, sock_tx) = crate::jellyfin::socket::SyncSocket::test_channel();
        let group = crate::jellyfin::syncplay::SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: crate::jellyfin::syncplay::GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };

        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = syncplay::WatchTogether::connect(server.clone(), group, socket);
                room.connected = true;
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("m1".into());
                v.watch_together.room = Some(room);
                v.watch_together.pending_room_load = true;
                v.launch_feature_with_options(
                    initial_stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                v.watch_together.pending_room_load = false;
                v.watch.state.duration = 3600.;
                v.watch.state.seekable = false;
                v.watch.state.buffering = false;
                v.watch.state.paused = true;
                v.watch.state.position = 0.;
                // Remote seek to 900s arms SeekWait::Player(900) and schedules transcode switch.
                sock_tx
                    .send(crate::jellyfin::socket::SocketEvent::Command(
                        crate::jellyfin::syncplay::SyncPlayCommand {
                            group_id: "g1".into(),
                            playlist_item_id: Some("pl-1".into()),
                            command: crate::jellyfin::syncplay::CommandKind::Seek,
                            position_secs: Some(900.),
                            when_utc_ms: None,
                            emitted_at_ms: None,
                        },
                    ))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let target = v
                    .watch
                    .pending_transcode_seek
                    .take()
                    .expect("transcode seek");
                v.switch_quality_at(v.media.quality_tier, None, target, w, cx);
            });
        });
        vcx.run_until_parked();

        // Verify seek_wait was cleared so the 6s fallback cannot fire and no Ready is sent.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(!v.media.switching_quality);
                assert!(v.watch.pending_transcode_seek.is_none());
                assert!((v.watch.state.position - 0.).abs() < 0.1);
                assert!(
                    !v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_pending_seek_wait()
                );
                v.poll_watch_together_once(w, cx);
                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        worker.join().unwrap();
        let requests: Vec<String> = sent_rx.try_iter().collect();
        assert!(
            !requests.iter().any(|r| r.contains("/SyncPlay/Ready")),
            "failed transcode seek must not send false Ready, got {requests:?}"
        );
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn failed_reconciliation_transcode_seek_does_not_send_false_ready(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = setup_player(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let (sent_tx, sent_rx) = std::sync::mpsc::channel::<String>();
        let worker = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("").to_owned();
                let _ = sent_tx.send(first_line.clone());
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    if playback_calls == 1 {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/m1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                        )
                    } else {
                        (
                            "500 Internal Server Error",
                            "reconciliation transcode failed",
                        )
                    }
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "m1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let initial_stream = match server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        let (socket, sock_tx) = crate::jellyfin::socket::SyncSocket::test_channel();
        let group = crate::jellyfin::syncplay::SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: crate::jellyfin::syncplay::GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };

        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = syncplay::WatchTogether::connect(server.clone(), group, socket);
                room.connected = true;
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("m1".into());
                v.watch_together.room = Some(room);
                v.watch_together.pending_room_load = true;
                v.launch_feature_with_options(
                    initial_stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                v.watch_together.pending_room_load = false;
                v.watch.state.duration = 3600.;
                v.watch.state.seekable = false;
                v.watch.state.buffering = false;
                v.watch.state.paused = true;
                v.watch.state.position = 0.;

                // Queue restart / reconciliation on an already-loaded non-seekable transcode at 0s
                // targeting 1800s must arm seek confirmation and dispatch a transcode seek.
                sock_tx
                    .send(crate::jellyfin::socket::SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: crate::jellyfin::syncplay::GroupUpdate::PlayQueue(
                            crate::jellyfin::syncplay::PlayQueueUpdate {
                                reason: "SetCurrentItem".into(),
                                playing_item_index: Some(0),
                                start_position_secs: 1800.,
                                is_playing: false,
                                playlist: vec![crate::jellyfin::syncplay::PlayQueueItem {
                                    item_id: "m1".into(),
                                    playlist_item_id: "pl-1".into(),
                                }],
                            },
                        ),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(
                    v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_pending_seek_wait()
                );
                let target = v
                    .watch
                    .pending_transcode_seek
                    .take()
                    .expect("reconciliation transcode seek");
                assert!((target - 1800.).abs() < 0.1);
                v.switch_quality_at(v.media.quality_tier, None, target, w, cx);
            });
        });
        vcx.run_until_parked();

        // Transcode failed -> seek_wait cleared, local_buffering cleared, and next unbuffered
        // poll at 0s must NOT send false Ready.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(!v.media.switching_quality);
                assert!(
                    !v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_pending_seek_wait()
                );
                v.poll_watch_together_once(w, cx);
                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        worker.join().unwrap();
        let requests: Vec<String> = sent_rx.try_iter().collect();
        assert!(
            !requests.iter().any(|r| r.contains("/SyncPlay/Ready")),
            "failed reconciliation transcode seek must not send false Ready, got {requests:?}"
        );
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn failed_manual_quality_switch_still_sends_ready_in_syncplay(cx: &mut gpui::TestAppContext) {
        let (view, vcx) = setup_player(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let (sent_tx, sent_rx) = std::sync::mpsc::channel::<String>();
        let worker = std::thread::spawn(move || {
            let mut playback_calls = 0u32;
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("").to_owned();
                let _ = sent_tx.send(first_line.clone());
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    playback_calls += 1;
                    if playback_calls == 1 {
                        (
                            "200 OK",
                            r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":true,"SupportsDirectStream":true,"SupportsTranscoding":true,"Container":"mkv"}]}"#,
                        )
                    } else {
                        ("500 Internal Server Error", "quality switch failed")
                    }
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "m1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 36_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let initial_stream = match server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        let (socket, _sock_tx) = crate::jellyfin::socket::SyncSocket::test_channel();
        let group = crate::jellyfin::syncplay::SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: crate::jellyfin::syncplay::GroupState::Playing,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };

        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = syncplay::WatchTogether::connect(server.clone(), group, socket);
                room.connected = true;
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("m1".into());
                v.watch_together.room = Some(room);
                v.watch_together.pending_room_load = true;
                v.launch_feature_with_options(
                    initial_stream,
                    (server, movie, source),
                    false,
                    None,
                    false,
                    w,
                    cx,
                );
                v.watch_together.pending_room_load = false;
                v.watch.state.duration = 3600.;
                v.watch.state.seekable = true;
                v.watch.state.buffering = false;
                v.watch.state.paused = false;
                v.watch.state.position = 120.;

                // User initiates an ordinary manual quality switch (no pending SyncPlay seek).
                v.switch_quality(QualityTier::P720_4, None, w, cx);
                assert!(v.media.switching_quality);
                // Polling while switching sends POST /SyncPlay/Buffering.
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().local_buffering);
            });
        });
        // Wait for the /PlaybackInfo 500 error callback to roll back the manual quality switch.
        vcx.run_until_parked();

        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                assert!(!v.media.switching_quality);
                assert_eq!(v.media.quality_tier, QualityTier::Auto);
                // Original stream is still usable at 120s: local_buffering must remain true
                // until this poll sends POST /SyncPlay/Ready to unblock the group.
                assert!(v.watch_together.room.as_ref().unwrap().local_buffering);
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch_together.room.as_ref().unwrap().local_buffering);
            });
        });
        // Wait deterministically for the mock server to receive Ready before leaving,
        // because leave() cancels queued worker requests that have not started yet.
        let mut requests = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(req) = sent_rx.recv_timeout(Duration::from_millis(100)) {
                let is_ready = req.contains("/SyncPlay/Ready");
                requests.push(req);
                if is_ready {
                    break;
                }
            }
        }
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        worker.join().unwrap();
        requests.extend(sent_rx.try_iter());
        let buff_idx = requests
            .iter()
            .position(|r| r.contains("/SyncPlay/Buffering"))
            .expect("expected Buffering during manual quality switch");
        let ready_idx = requests
            .iter()
            .position(|r| r.contains("/SyncPlay/Ready"))
            .expect("expected Ready after failed manual quality switch rollback");
        assert!(
            ready_idx > buff_idx,
            "Ready must follow Buffering, got {requests:?}"
        );
    }
}
