use super::*;
use gpui::{Div, Toggled};

const CC: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"><rect x="2" y="4" width="20" height="16" rx="3"/><path d="M10 10a3 3 0 1 0 0 4m8-4a3 3 0 1 0 0 4"/></svg>"#;
const SPEED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"><path d="M4 18a10 10 0 1 1 16 0M12 15l5-6"/><circle cx="12" cy="15" r="1.5"/></svg>"#;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Menu {
    Captions,
    Audio,
    Speed,
    Timer,
    Quality,
}
impl Menu {
    fn info(self) -> (&'static str, &'static str, &'static [u8], f32) {
        match self {
            Self::Captions => ("player-captions", "Captions", CC, 330.),
            Self::Audio => (
                "player-audio",
                "Audio",
                include_bytes!("../../../../artwork/phosphor/music-notes.svg"),
                300.,
            ),
            Self::Speed => ("player-speed", "Playback speed", SPEED, 252.),
            Self::Timer => (
                "player-timer",
                "Sleep timer",
                include_bytes!("../../../../artwork/phosphor/clock.svg"),
                244.,
            ),
            Self::Quality => (
                "player-quality",
                "Quality",
                include_bytes!("../../../../artwork/phosphor/gauge.svg"),
                292.,
            ),
        }
    }
}

// Keep tab targets stable while the track list and timer status update.
struct Popup {
    menu: Menu,
    close: FocusHandle,
    scroll: ScrollHandle,
    handles: std::cell::RefCell<std::collections::HashMap<String, FocusHandle>>,
    _marker: Rc<()>,
}

impl Session {
    pub(in crate::watch) fn media_buttons(&self, cx: &Context<Self>) -> Div {
        let tracks = self
            .watch
            .screening
            .preview_tracks()
            .unwrap_or(&self.watch.state.tracks);
        let in_trailer = self.watch.screening.preview_engine().is_some();
        let menus: &[Menu] = if in_trailer {
            &[Menu::Captions, Menu::Audio, Menu::Speed, Menu::Timer]
        } else {
            &[
                Menu::Captions,
                Menu::Audio,
                Menu::Quality,
                Menu::Speed,
                Menu::Timer,
            ]
        };
        div().flex().gap(px(2.)).flex_none().children(
            menus.iter().copied().map(|menu| {
                let (id, title, icon, _) = menu.info();
                let active = (self.media.open() && self.media.current == Some(menu))
                    || match menu {
                        Menu::Captions => tracks.subtitles.iter().any(|track| track.selected),
                        Menu::Audio => self.media.audio_delay_seconds != 0.,
                        Menu::Quality => self.media.quality_tier != QualityTier::Auto,
                        Menu::Speed => tracks.speed > 0. && (tracks.speed - 1.).abs() > 0.001,
                        Menu::Timer => self.sleep_timer_active(),
                    };
                Transport::new(id, title, icon)
                    .popup(self.media.anchors[menu as usize].clone(), active)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if v.media_ready() {
                            v.show_media_panel(menu, w, cx);
                        }
                    }))
            }),
        )
    }

    pub(in crate::watch) fn open_media(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.media_ready() {
            self.show_media_panel(Menu::Speed, w, cx);
        }
    }

    pub(super) fn show_media_panel(&mut self, menu: Menu, w: &mut Window, cx: &mut Context<Self>) {
        if self.shell.overlays().has_modal(cx) {
            return;
        }
        self.watch.show();
        let tracks = self.watch.active_tracks();
        self.media
            .timing
            .update(cx, |s, cx| s.set_value(tracks.delay, cx));
        let delay = self.media.audio_delay_seconds;
        self.media
            .audio_delay
            .update(cx, |s, cx| s.set_value(delay, cx));
        self.sync_sleep_timer_on_open();
        let popup = Popup {
            menu,
            close: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            handles: Default::default(),
            _marker: Rc::new(()),
        };
        self.media.layer = Rc::downgrade(&popup._marker);
        self.media.current = Some(menu);
        let bounds = self.media.anchors[menu as usize].clone();
        // For keyboard activation HIK waits a frame for the newly revealed footer.
        // Tests invoking the popup directly have no mounted footer.
        #[cfg(test)]
        if bounds.get().is_empty() {
            let size = w.viewport_size();
            bounds.set(gpui::Bounds::new(
                gpui::point(size.width - px(68.), size.height - px(44.)),
                gpui::size(px(32.), px(32.)),
            ));
        }
        let layer = Layer::new(OverlayKind::ContextMenu, popup.close.clone(), w.focused(cx))
            .anchored(Anchor::Trigger(bounds), menu.info().3, 346.);
        self.shell
            .overlays()
            .clone()
            .present(layer, w, cx, move |v, place, _, cx| {
                popup.render(v, place.expect("anchored popup").size.height.as_f32(), cx)
            });
        self.media.dialog = self.shell.overlays().instance(cx);
    }
}

impl Popup {
    fn render(&self, v: &Session, height: f32, cx: &Context<Session>) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let mut order = vec![self.close.clone()];
        let mut body = div().flex().flex_col().w_full().gap(px(8.));
        let choices =
            |id: &'static str,
             items: Vec<SelectItem>,
             selected: &str,
             order: &mut Vec<FocusHandle>,
             apply: fn(&mut Session, &str, &mut Window, &mut Context<Session>)| {
                let mut row = div().flex().flex_wrap().gap(px(4.)).w_full();
                for item in items {
                    let key = format!("{id}-{}", item.value);
                    let handle = self
                        .handles
                        .borrow_mut()
                        .entry(key.clone())
                        .or_insert_with(|| cx.focus_handle().tab_stop(true))
                        .clone();
                    if !item.disabled {
                        order.push(handle.clone());
                    }
                    let active = item.value == selected;
                    let button = HikButton::new(key, item.label)
                        .small(true)
                        .disabled(item.disabled)
                        .track_focus(&handle)
                        .aria_toggled(if active {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .when(active, |b| b.variant(ButtonVariant::Active))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            apply(v, item.value.as_str(), w, cx);
                            cx.notify();
                        }));
                    row = row.child(div().max_w_full().min_w_0().child(button));
                }
                row
            };
        let m = &v.media;
        let in_trailer = v.watch.screening.preview_engine().is_some();
        let tracks = v.watch.active_tracks();
        match self.menu {
            Menu::Speed => {
                let speed = format!("{:.0}", tracks.speed * 100.);
                body = body.child(choices(
                    "speed",
                    SPEEDS
                        .iter()
                        .map(|n| SelectItem::new(n.to_string(), rate(*n)))
                        .collect(),
                    &speed,
                    &mut order,
                    |v, value, w, cx| {
                        if let Ok(percent) = value.parse() {
                            v.set_speed_percent(percent, cx);
                        }
                        v.shell.overlays().dismiss(w, cx);
                    },
                ));
            }
            Menu::Timer => {
                if let Some(label) = v.sleep_timer_remaining_label() {
                    body = body.child(
                        div()
                            .id("sleep-timer-remaining")
                            .debug_selector(|| "sleep-timer-remaining".into())
                            .role(gpui::Role::Status)
                            .aria_label(label.clone())
                            .child(label),
                    );
                }
                let selected = v.selected_timer();
                body = body.child(choices(
                    "timer",
                    sleep::select_items(),
                    &selected,
                    &mut order,
                    |v, value, _, cx| {
                        if let Some(minutes) = sleep::parse_preset(value) {
                            v.arm_sleep_timer(minutes, cx);
                        } else {
                            v.clear_sleep_timer(cx);
                        }
                    },
                ));
            }
            Menu::Audio => {
                let (items, selected) = track_choices(&tracks.audio, &[], false);
                body = body.child(choices(
                    "audio",
                    items,
                    &selected,
                    &mut order,
                    |v, value, _, _| {
                        if let Ok(id) = value.parse()
                            && v.watch
                                .active_tracks()
                                .audio
                                .iter()
                                .any(|track| track.id == id)
                            && let Some(p) = v.watch.active_engine()
                        {
                            p.select_audio(id);
                        }
                    },
                ));
                order.push(m.audio_delay.focus_handle(cx));
                body = body.child(m.audio_delay.clone());
            }
            Menu::Captions => {
                if v.watch.loading_subtitle.is_some() {
                    body = body.child(HikSpinner::new("loading-subs", "Loading subtitles…"));
                } else if v.watch.subtitle_failed {
                    body = body.child(
                        HikBanner::new(
                            "sub-error",
                            "Could not load this subtitle. Try another track.",
                        )
                        .tone(BannerTone::Warn),
                    );
                }
                let external = if in_trailer {
                    &[][..]
                } else {
                    v.watch
                        .external
                        .as_ref()
                        .map_or(&[][..], |s| s.external_subtitles.as_slice())
                };
                let (items, selected) = track_choices(&tracks.subtitles, external, true);
                body = body.child(choices(
                    "captions",
                    items,
                    &selected,
                    &mut order,
                    |v, value, _, cx| v.choose_subtitle(value, cx),
                ));
                order.push(m.timing.focus_handle(cx));
                body = body.child(m.timing.clone());
                if tracks.subtitles.iter().any(|t| t.selected && t.bitmap) {
                    body = body.child("Image subtitles keep their original styling and position.");
                } else {
                    let prefs = v.preferences.snapshot();
                    body = body
                        .child(choices(
                            "style",
                            vec![
                                SelectItem::new("plain", "Text only"),
                                SelectItem::new("box", "HIK box"),
                            ],
                            if prefs.boxed_subtitles {
                                "box"
                            } else {
                                "plain"
                            },
                            &mut order,
                            |v, value, _, cx| {
                                v.edit_preferences(|p| p.boxed_subtitles = value == "box", cx);
                                v.media.style.update(cx, |s, cx| s.set_by_value(value, cx));
                            },
                        ))
                        .child(choices(
                            "size",
                            SUBTITLE_SIZES
                                .iter()
                                .map(|n| SelectItem::new(n.to_string(), format!("{n}%")))
                                .collect(),
                            &prefs.subtitle_scale.to_string(),
                            &mut order,
                            |v, value, _, cx| {
                                if let Ok(size) = value.parse() {
                                    v.edit_preferences(|p| p.subtitle_scale = size, cx);
                                    v.media.size.update(cx, |s, cx| s.set_by_value(value, cx));
                                }
                            },
                        ));
                    let reset = self
                        .handles
                        .borrow_mut()
                        .entry("reset-caption".into())
                        .or_insert_with(|| cx.focus_handle().tab_stop(true))
                        .clone();
                    order.push(reset.clone());
                    let mut swatches = div().flex().items_center().flex_wrap().gap(px(8.));
                    for (hex, name) in SUBTITLE_COLOR_PRESETS {
                        if let Some(color) = caption::parse_hex_color(hex) {
                            let hex_owned = hex.to_owned();
                            let sw_handle = self
                                .handles
                                .borrow_mut()
                                .entry(format!("sub-swatch-{hex}"))
                                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                                .clone();
                            order.push(sw_handle.clone());
                            swatches = swatches.child(
                                HikSwatch::new(format!("sub-color-{hex}"), name, color)
                                    .track_focus(&sw_handle)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        let h = hex_owned.clone();
                                        v.edit_preferences(|p| p.subtitle_color = h.clone(), cx);
                                        v.media.color.update(cx, |picker, cx| {
                                            picker.set_hex(&h, cx);
                                        });
                                        cx.notify();
                                    })),
                            );
                        }
                    }
                    body = body
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_secondary)
                                        .child("Subtitle colour"),
                                )
                                .child(swatches),
                        )
                        .child(
                            HikButton::new("reset-caption", "Reset subtitle position")
                                .small(true)
                                .track_focus(&reset)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.watch.caption.reset();
                                    v.edit_preferences(|p| p.subtitle_position = None, cx);
                                    cx.notify();
                                })),
                        );
                }
            }
            Menu::Quality => {
                if m.switching_quality {
                    body = body.child(
                        div()
                            .py(px(6.))
                            .child(HikProgressBar::new("quality-switch", "Switching quality").indeterminate(true)),
                    );
                }
                let tier_items: Vec<SelectItem> = QualityTier::ALL
                    .into_iter()
                    .map(|tier| SelectItem::new(tier.value(), tier.label()))
                    .collect();
                body = body.child(choices(
                    "quality-tier",
                    tier_items,
                    m.quality_tier.value(),
                    &mut order,
                    |v, value, w, cx| {
                        if let Some(tier) = QualityTier::from_value(value) {
                            v.shell.overlays().dismiss(w, cx);
                            v.switch_quality(tier, None, w, cx);
                        }
                    },
                ));
                if let Some((_, movie, current_source, _)) = v.watch.retry.active_target()
                    && movie.sources.len() > 1
                {
                    let version_items: Vec<SelectItem> = movie
                        .sources
                        .iter()
                        .map(|s| SelectItem::new(s.id.clone(), s.quality.clone()))
                        .collect();
                    body = body
                        .child(
                            div()
                                .pt(px(4.))
                                .text_size(px(11.5))
                                .text_color(t.text_secondary)
                                .child("Source file"),
                        )
                        .child(choices(
                            "quality-source",
                            version_items,
                            &current_source.id,
                            &mut order,
                            |v, value, w, cx| {
                                let tier = v.media.quality_tier;
                                v.shell.overlays().dismiss(w, cx);
                                v.switch_quality(tier, Some(value.to_owned()), w, cx);
                            },
                        ));
                }
            }
        }
        let title = self.menu.info().1;
        let card = div()
            .id("media-panel")
            .debug_selector(|| "media-panel".into())
            .role(gpui::Role::Group)
            .aria_label(title)
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(t.text_primary)
            .text_size(px(13.))
            .border_1()
            .border_color(t.border_strong)
            .rounded(px(12.))
            .shadow(t.float_shadows())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .h(px(42.))
                    .flex_none()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        HikButton::new("media-done", "Close")
                            .icon(include_bytes!("../../../../artwork/phosphor/x.svg"))
                            .small(true)
                            .track_focus(&self.close)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.shell.overlays().dismiss(w, cx);
                                v.watch.show();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                HikScrollArea::new("media-scroll", &self.scroll)
                    .max_height(px((height - 46.).max(1.)))
                    .padding_trbl(px(2.), px(12.), px(12.), px(12.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .content(body),
            );
        Panel::new(card, FocusTrap::new(order))
    }
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn compact_controls_open_separate_anchored_popups(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::tests::setup(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.update(|w, app| {
        view.update(app, |v, cx| {
            v.page = PageId::Player;
            v.watch.image = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(image::RgbaImage::new(16, 9))
            ])));
            v.watch.state.paused = true;
            assert!(v.dispatch_shell_action(ShellAction::Compact, w, cx));
        })
    });
    cx.simulate_resize(COMPACT_SIZE);
    draw(cx);
    let timeline = cx.debug_bounds("timeline").unwrap();
    assert!(
        timeline.size.height > px(0.)
            && timeline.bottom() <= cx.debug_bounds("speaker").unwrap().top()
    );
    let mut edge = cx.debug_bounds("speaker").unwrap().right();
    for (menu, option) in [
        (Menu::Captions, "captions-off"),
        (Menu::Audio, "media-audio-delay"),
        (Menu::Speed, "speed-125"),
        (Menu::Timer, "timer-15"),
    ] {
        let trigger = cx.debug_bounds(menu.info().0).unwrap();
        assert!(trigger.left() >= edge && trigger.right() <= COMPACT_SIZE.width);
        edge = trigger.right();
        cx.update(|w, app| view.update(app, |v, cx| v.show_media_panel(menu, w, cx)));
        draw(cx);
        let panel = cx.debug_bounds("media-panel").unwrap();
        assert!(panel.bottom() <= trigger.top() && panel.top() >= px(0.));
        assert!(panel.left() >= px(0.) && panel.right() <= COMPACT_SIZE.width);
        assert!(!view.read_with(cx, |v, app| v.shell.overlays().has_modal(app)));
        let choice = cx.debug_bounds(option).unwrap();
        if menu == Menu::Speed {
            cx.simulate_click(choice.center(), Default::default());
            assert_eq!(view.read_with(cx, |v, _| v.watch.state.tracks.speed), 1.25);
        } else {
            cx.simulate_keystrokes("escape");
        }
        draw(cx);
        assert!(cx.debug_bounds("media-panel").is_none());
    }
}
