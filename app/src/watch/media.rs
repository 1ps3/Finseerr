//! The same settings controls are mounted in Settings or in the Player dialog.
use super::*;
use gpui::ScrollHandle;
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
};

mod sleep;

pub(crate) const SUBTITLE_SIZES: [u16; 9] = [60, 75, 90, 100, 110, 125, 150, 175, 200];
pub(super) const SPEEDS: [u16; 12] = [25, 50, 75, 90, 100, 110, 125, 150, 175, 200, 250, 300];

pub(crate) struct MediaControls {
    pub enabled: Entity<HikSwitch>,
    pub style: Entity<HikSelect>,
    pub size: Entity<HikSelect>,
    speed: Entity<HikSelect>,
    sleep_select: Entity<HikSelect>,
    sleep: sleep::SleepTimer,
    audio: Entity<HikSelect>,
    audio_delay: Entity<HikSlider>,
    audio_delay_seconds: f64,
    subtitles: Entity<HikSelect>,
    timing: Entity<HikSlider>,
    layer: std::rc::Weak<()>,
    pub(super) dialog: Option<u64>,
}
fn set_options(
    field: &Entity<HikSelect>,
    items: Vec<SelectItem>,
    value: &str,
    w: &mut Window,
    cx: &mut Context<Session>,
) {
    field.update(cx, |s, cx| {
        if s.replace_items(items, w, cx).is_ok() {
            s.set_by_value(value, cx);
        }
    });
}
fn rate(percent: u16) -> String {
    if percent == 100 {
        return "Normal · 1×".into();
    }
    format!("{}×", percent as f32 / 100.)
}
impl MediaControls {
    pub(crate) fn new(
        shell: &HikAppShell<Session>,
        prefs: &preferences::Choices,
        w: &mut Window,
        cx: &mut Context<Session>,
    ) -> Self {
        let mut select =
            |id: &'static str, title: &'static str, items: Vec<SelectItem>, idx: usize| {
                cx.new(|cx| {
                    HikSelect::new(
                        id,
                        title,
                        SelectState::new(items, idx),
                        shell.overlays(),
                        cx,
                    )
                })
            };
        let style = select(
            "subtitle-style",
            "Subtitle style",
            vec![
                SelectItem::new("plain", "Text only"),
                SelectItem::new("box", "HIK box"),
            ],
            prefs.boxed_subtitles as usize,
        );
        let size = select(
            "subtitle-size",
            "Subtitle size",
            SUBTITLE_SIZES
                .iter()
                .map(|n| SelectItem::new(n.to_string(), format!("{n}%")))
                .collect(),
            SUBTITLE_SIZES
                .iter()
                .position(|n| *n == prefs.subtitle_scale)
                .unwrap_or(3),
        );
        let speed = select(
            "media-speed",
            "Playback speed",
            SPEEDS
                .iter()
                .map(|n| SelectItem::new(n.to_string(), rate(*n)))
                .collect(),
            4,
        );
        let sleep_select = select("media-sleep-timer", "Sleep timer", sleep::select_items(), 0);
        let audio = select("media-audio", "Audio", vec![], 0);
        let subtitles = select(
            "media-subs",
            "Subtitles",
            vec![SelectItem::new("off", "Off")],
            0,
        );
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
                Default::default(),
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
                Default::default(),
                cx,
            )
        });
        cx.subscribe(&style, |v, _, e: &SelectChanged, cx| {
            v.edit_preferences(|p| p.boxed_subtitles = e.0.value == "box", cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&size, |v, _, e: &SelectChanged, cx| {
            if let Ok(size) = e.0.value.parse::<u16>()
                && SUBTITLE_SIZES.contains(&size)
            {
                v.edit_preferences(|p| p.subtitle_scale = size, cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&speed, |v, _, e: &SelectChanged, _| {
            if let Some(p) = &v.watch.engine
                && let Ok(n) = e.0.value.parse::<u16>()
                && SPEEDS.contains(&n)
            {
                p.speed(n as f64 / 100.);
            }
        })
        .detach();
        cx.subscribe(&sleep_select, |v, _, e: &SelectChanged, cx| {
            if e.0.value == sleep::OFF_VALUE {
                v.clear_sleep_timer(cx);
            } else if let Some(minutes) = sleep::parse_preset(e.0.value.as_str()) {
                v.arm_sleep_timer(minutes, cx);
            }
        })
        .detach();
        cx.subscribe(&audio_delay, |v, _, e: &SliderChanged, _| {
            let delay = sleep::sanitize_audio_delay(e.value);
            v.media.audio_delay_seconds = delay;
            if let Some(p) = &v.watch.engine {
                p.audio_delay(delay);
            }
        })
        .detach();
        cx.subscribe(&timing, |v, _, e: &SliderChanged, _| {
            if let Some(p) = &v.watch.engine {
                p.subtitle_delay(e.value);
            }
        })
        .detach();
        cx.subscribe(&audio, |v, _, e: &SelectChanged, _| {
            if let Some(p) = &v.watch.engine
                && let Ok(id) = e.0.value.parse::<i64>()
                && v.watch.state.tracks.audio.iter().any(|t| t.id == id)
            {
                p.select_audio(id);
            }
        })
        .detach();
        cx.subscribe_in(&subtitles, w, |v, _, e: &SelectChanged, _, cx| {
            v.choose_subtitle(e.0.value.as_str(), cx);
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
        Self {
            enabled,
            style,
            size,
            speed,
            sleep_select,
            sleep: Default::default(),
            audio,
            audio_delay,
            audio_delay_seconds: sleep::AUDIO_DELAY_DEFAULT,
            subtitles,
            timing,
            layer: Default::default(),
            dialog: None,
        }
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
    pub(super) fn playback_options_button(&self, cx: &Context<Self>) -> Transport {
        Transport::new(
            "media-options",
            "Audio, subtitles and speed (P)",
            include_bytes!("../../../artwork/phosphor/sliders-horizontal.svg"),
        )
        .on_click(cx.listener(|v, _, w, cx| v.open_media(w, cx)))
    }
    fn media_ready(&self) -> bool {
        self.page == PageId::Player
            && self.watch.engine.is_some()
            && !self.watch.screening.pre_show()
            && !self.watch.screening.in_break()
    }
    fn choose_subtitle(&mut self, value: &str, cx: &mut Context<Self>) {
        if !self.media_ready() {
            return;
        }
        self.watch.restore_subtitles = false;
        self.apply_subtitle(value, true, cx);
    }
    pub(super) fn restore_captions(&mut self, cx: &mut Context<Self>) {
        if !self.media_ready() {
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
        let Some(p) = &self.watch.engine else { return };
        if value == "off" {
            p.select_subtitle(None);
            if remember {
                self.remember_track(None, cx);
            }
            return;
        }
        if let Ok(id) = value.parse::<i64>()
            && let Some(t) = self
                .watch
                .state
                .tracks
                .subtitles
                .iter()
                .find(|t| t.id == id)
        {
            p.select_subtitle(Some(id));
            if remember {
                let code = language(&t.language, t.english);
                self.remember_track(Some(code), cx);
            }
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
                        let previous = v
                            .watch
                            .state
                            .tracks
                            .subtitles
                            .iter()
                            .find(|t| t.selected)
                            .map_or("off".to_string(), |t| t.id.to_string());
                        v.media
                            .subtitles
                            .update(cx, |select, cx| select.set_by_value(&previous, cx));
                        v.watch.subtitle_failed = true;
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
        let tracks = &self.watch.state.tracks.subtitles;
        let external = self
            .watch
            .external
            .as_ref()
            .map_or(&[][..], |s| s.external_subtitles.as_slice());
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
    pub(super) fn sync_track_fields(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tracks = &self.watch.state.tracks;
        let external = self
            .watch
            .external
            .as_ref()
            .map_or(&[][..], |s| s.external_subtitles.as_slice());
        let (items, value) = track_choices(&tracks.subtitles, external, true);
        let value = self
            .watch
            .loading_subtitle
            .map_or(value, |index| format!("jf-{index}"));
        set_options(&self.media.subtitles, items, &value, w, cx);
        let (items, value) = track_choices(&tracks.audio, &[], false);
        set_options(&self.media.audio, items, &value, w, cx);
    }
    pub(super) fn open_media(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.media_ready() || self.shell.overlays().has_modal(cx) {
            return;
        }
        self.show_media_panel(w, cx);
    }
    fn show_media_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_track_fields(w, cx);
        let tracks = &self.watch.state.tracks;
        self.media.speed.update(cx, |s, cx| {
            s.set_by_value(&format!("{:.0}", tracks.speed * 100.), cx)
        });
        self.media
            .timing
            .update(cx, |s, cx| s.set_value(tracks.delay, cx));
        let delay = self.media.audio_delay_seconds;
        self.media.audio_delay.update(cx, |s, cx| {
            s.set_value(delay, cx);
        });
        self.sync_sleep_timer_on_open(cx);
        let done = cx.focus_handle().tab_stop(true);
        let cancel_sleep = cx.focus_handle().tab_stop(true);
        let reset = cx.focus_handle().tab_stop(true);
        let scroll = ScrollHandle::new();
        let marker = Rc::new(());
        self.media.layer = Rc::downgrade(&marker);
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, done.clone(), w.focused(cx)),
            w,
            cx,
            move |v, _, w, cx| {
                let _keep = &marker;
                v.media_panel(&done, &cancel_sleep, &reset, &scroll, w, cx)
            },
        );
        self.media.dialog = self.shell.overlays().instance(cx);
    }
    fn media_panel(
        &self,
        done: &FocusHandle,
        cancel_sleep: &FocusHandle,
        reset: &FocusHandle,
        scroll: &ScrollHandle,
        w: &Window,
        cx: &Context<Self>,
    ) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let mut order = vec![done.clone()];
        let mut body = div().flex().flex_col().w_full().gap(px(12.));
        let m = &self.media;
        if self.watch.loading_subtitle.is_some() {
            body = body.child(HikSpinner::new("loading-subs", "Loading subtitles…"));
        } else if self.watch.subtitle_failed {
            body = body.child(
                HikBanner::new(
                    "sub-error",
                    "Could not load this subtitle. Try another track.",
                )
                .tone(BannerTone::Warn),
            );
        }
        let select_row =
            |label: &'static str, field: &Entity<HikSelect>, order: &mut Vec<FocusHandle>| {
                if !field.read(cx).is_disabled() {
                    order.push(field.focus_handle(cx));
                }
                div()
                    .flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(13.)).child(label))
                    .child(
                        div()
                            .w(px(250.))
                            .max_w(gpui::relative(0.65))
                            .min_w_0()
                            .child(field.clone()),
                    )
            };
        body = body.child(select_row("Playback speed", &m.speed, &mut order));
        body = body.child(select_row("Sleep timer", &m.sleep_select, &mut order));
        if let Some(remaining) = self.sleep_timer_remaining_label() {
            order.push(cancel_sleep.clone());
            body = body.child(
                div()
                    .id("sleep-timer-status")
                    .debug_selector(|| "sleep-timer-status".into())
                    .flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("sleep-timer-remaining")
                            .debug_selector(|| "sleep-timer-remaining".into())
                            .role(gpui::Role::Status)
                            .aria_label(remaining.clone())
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child(remaining),
                    )
                    .child(
                        HikButton::new("sleep-timer-cancel", "Cancel timer")
                            .small(true)
                            .track_focus(cancel_sleep)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.clear_sleep_timer(cx);
                                w.focus(&v.media.sleep_select.focus_handle(cx), cx);
                            })),
                    ),
            );
        }
        body = body.child(select_row("Audio", &m.audio, &mut order));
        order.push(m.audio_delay.focus_handle(cx));
        body = body.child(m.audio_delay.clone());
        for (label, field) in [
            ("Subtitles", &m.subtitles),
            ("Subtitle style", &m.style),
            ("Subtitle size", &m.size),
        ] {
            body = body.child(select_row(label, field, &mut order));
        }
        order.push(m.timing.focus_handle(cx));
        body = body.child(m.timing.clone());
        order.push(reset.clone());
        let bitmap = self
            .watch
            .state
            .tracks
            .subtitles
            .iter()
            .any(|t| t.selected && t.bitmap);
        body = body
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.text_secondary)
                    .child(if bitmap {
                        "Image subtitles keep their original styling and position."
                    } else {
                        "Drag a text subtitle to move it. Press C to toggle subtitles."
                    }),
            )
            .child(
                HikButton::new("reset-caption", "Reset subtitle position")
                    .track_focus(reset)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.watch.caption.reset();
                        v.edit_preferences(|prefs| prefs.subtitle_position = None, cx);
                        cx.notify();
                    })),
            );
        let card = div()
            .id("media-panel")
            .debug_selector(|| "media-panel".into())
            .role(gpui::Role::Dialog)
            .aria_label("Playback options")
            .w_full()
            .max_w(px(460.))
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(t.text_primary)
            .border_1()
            .border_color(t.border_strong)
            .rounded(px(14.))
            .shadow(t.float_shadows())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px(px(16.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Playback options"),
                    )
                    .child(
                        HikButton::new("media-done", "Done")
                            .track_focus(done)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.shell.overlays().dismiss(w, cx);
                                v.watch.show();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                HikScrollArea::new("media-scroll", scroll)
                    .max_height(px(
                        (w.viewport_size().height.as_f32() - 114.).clamp(100., 430.)
                    ))
                    .padding_trbl(px(14.), px(16.), px(16.), px(16.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .content(body),
            );
        Panel::new(card, FocusTrap::new(order))
    }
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
    }
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn playback_options_share_caption_preferences_with_settings(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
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
        cx.update(|w, app| view.update(app, |v, cx| v.show_media_panel(w, cx)));
        draw(cx);
        assert!(cx.debug_bounds("media-panel").is_some());
        click(cx, "subtitle-style");
        click(cx, "select-item-1");
        click(cx, "subtitle-size");
        click(cx, "select-item-5");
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
        click(cx, "subtitle-style");
        click(cx, "select-item-0");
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
}
