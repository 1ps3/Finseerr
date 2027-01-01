use super::*;
use gpui::Div;

const CC: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"><rect x="2" y="4" width="20" height="16" rx="3"/><path d="M10 10a3 3 0 1 0 0 4m8-4a3 3 0 1 0 0 4"/></svg>"#;
const SPEED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"><path d="M4 18a10 10 0 1 1 16 0M12 15l5-6"/><circle cx="12" cy="15" r="1.5"/></svg>"#;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Menu {
    Captions,
    Audio,
    Speed,
    Timer,
}
impl Menu {
    fn info(self) -> (&'static str, &'static str, &'static [u8], f32) {
        match self {
            Self::Captions => ("player-captions", "Captions", CC, 330.),
            Self::Audio => (
                "player-audio",
                "Audio & quality",
                include_bytes!("../../../../artwork/phosphor/music-notes.svg"),
                330.,
            ),
            Self::Speed => ("player-speed", "Playback speed", SPEED, 300.),
            Self::Timer => (
                "player-timer",
                "Sleep timer",
                include_bytes!("../../../../artwork/phosphor/clock.svg"),
                244.,
            ),
        }
    }
}

// Keep tab targets stable while the track list and timer status update.
struct Popup {
    menu: Menu,
    has_sources: bool,
    close: FocusHandle,
    scroll: ScrollHandle,
    handles: std::cell::RefCell<std::collections::HashMap<String, FocusHandle>>,
    _marker: Rc<()>,
}

impl Session {
    pub(in crate::watch) fn media_buttons(&self, cx: &Context<Self>) -> Div {
        let tracks = self.watch.active_tracks();
        div()
            .flex()
            .gap(px(2.))
            .flex_none()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .children(
                [Menu::Captions, Menu::Audio, Menu::Speed, Menu::Timer]
                    .into_iter()
                    .map(|menu| {
                        let (id, title, icon, _) = menu.info();
                        let expanded = self.media.open() && self.media.current == Some(menu);
                        let active = expanded
                            || match menu {
                                Menu::Captions => {
                                    tracks.subtitles.iter().any(|track| track.selected)
                                }
                                Menu::Audio => {
                                    self.media.audio_delay_seconds != 0.
                                        || (!self.watch.screening.pre_show()
                                            && self.media.quality_tier != QualityTier::Auto)
                                }
                                Menu::Speed => {
                                    tracks.speed > 0. && (tracks.speed - 1.).abs() > 0.001
                                }
                                Menu::Timer => self.sleep_timer_active(),
                            };
                        transport::icon(id, title, icon)
                            .track_focus(&self.media.openers[menu as usize])
                            .track_bounds(self.media.anchors[menu as usize].clone())
                            .face(transport::media(active))
                            .aria_expanded(expanded)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if v.media.open() && v.media.current == Some(menu) {
                                    v.shell.overlays().dismiss(w, cx);
                                } else if v.media_ready() {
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

    pub(in crate::watch) fn sync_track_select(&self, w: &mut Window, cx: &mut Context<Self>) {
        let tracks = self.watch.active_tracks();
        match self.media.current {
            Some(Menu::Audio) => {
                let (items, selected) = track_choices(&tracks.audio, &[], false);
                sync_select(&self.media.audio, items, &selected, w, cx);
            }
            Some(Menu::Captions) => {
                let external = if self.watch.screening.preview_engine().is_some() {
                    &[][..]
                } else {
                    self.watch
                        .external
                        .as_ref()
                        .map_or(&[][..], |s| s.external_subtitles.as_slice())
                };
                let (items, selected) = track_choices(&tracks.subtitles, external, true);
                let selected = self
                    .watch
                    .loading_subtitle
                    .map_or(selected, |id| format!("jf-{id}"));
                sync_select(&self.media.captions, items, &selected, w, cx);
            }
            _ => {}
        }
    }

    pub(super) fn show_media_panel(&mut self, menu: Menu, w: &mut Window, cx: &mut Context<Self>) {
        if self.shell.overlays().has_modal(cx) {
            return;
        }
        self.watch.show();
        self.media.current = Some(menu);
        self.sync_track_select(w, cx);
        let tracks = self.watch.active_tracks();
        self.media
            .speed
            .update(cx, |s, cx| s.set_value(tracks.speed, cx));
        let mut has_sources = false;
        if menu == Menu::Audio && !self.watch.screening.pre_show() {
            self.media.quality.update(cx, |s, cx| {
                s.set_by_value(self.media.quality_tier.value(), cx);
                s.set_disabled(self.media.switching_quality, w, cx);
            });
            if let Some((_, movie, source, _)) = self.watch.retry.active_target()
                && movie.sources.len() > 1
            {
                let items = movie
                    .sources
                    .into_iter()
                    .map(|s| SelectItem::new(s.id, s.quality))
                    .collect();
                has_sources = sync_select(&self.media.source, items, &source.id, w, cx);
            }
        }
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
            has_sources,
            close: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            handles: Default::default(),
            _marker: Rc::new(()),
        };
        self.media.layer = Rc::downgrade(&popup._marker);
        let bounds = self.media.anchors[menu as usize].clone();
        let layer = Layer::anchored_panel(
            popup.close.clone(),
            self.media.openers[menu as usize].clone(),
            bounds,
            menu.info().3,
            396.,
        );
        self.shell
            .overlays()
            .clone()
            .present(layer, w, cx, move |v, place, w, cx| {
                popup.render(
                    v,
                    place.expect("anchored popup").size.height.as_f32(),
                    w,
                    cx,
                )
            });
        self.media.dialog = self.shell.overlays().instance(cx);
    }
}

fn sync_select(
    select: &Entity<HikSelect>,
    items: Vec<SelectItem>,
    selected: &str,
    w: &mut Window,
    cx: &mut Context<Session>,
) -> bool {
    select.update(cx, |s, cx| {
        if s.replace_items(items, w, cx).is_err() {
            s.set_disabled(true, w, cx);
            return false;
        }
        s.set_disabled(false, w, cx);
        s.set_by_value(selected, cx);
        true
    })
}

impl Popup {
    fn render(&self, v: &Session, height: f32, w: &Window, cx: &Context<Session>) -> Panel {
        let t = &HikUiState::window_snapshot(w, cx).theme;
        let bg = crate::appearance::panel_background(t);
        let mut order = vec![self.close.clone()];
        let mut body = div().flex().flex_col().w_full().gap(px(12.));
        let dropdown =
            |label: &'static str, select: &Entity<HikSelect>, order: &mut Vec<FocusHandle>| {
                if !select.read(cx).is_disabled() {
                    order.push(select.focus_handle(cx));
                }
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child(label),
                    )
                    .child(select.clone())
            };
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
                        .toggled(active)
                        .when(active, |b| b.variant(ButtonVariant::Active))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            apply(v, item.value.as_str(), w, cx);
                            cx.notify();
                        }));
                    row = if self.menu == Menu::Speed {
                        row.child(div().flex_1().min_w_0().child(button.full_width(true)))
                    } else {
                        row.child(div().max_w_full().min_w_0().child(button))
                    };
                }
                row
            };
        let m = &v.media;
        let in_trailer = v.watch.screening.preview_engine().is_some();
        let tracks = v.watch.active_tracks();
        match self.menu {
            Menu::Speed => {
                if v.watch_together_active() {
                    body =
                        body.child(div().text_size(px(12.)).text_color(t.text_secondary).child(
                            "Playback speed is controlled automatically by Watch Together.",
                        ));
                } else {
                    order.push(m.speed.focus_handle(cx));
                    body = body.child(m.speed.clone());
                    let speed = format!("{:.0}", m.speed.read(cx).value() * 100.);
                    body = body.child(choices(
                        "speed",
                        [50, 100, 150, 200]
                            .iter()
                            .map(|n| SelectItem::new(n.to_string(), rate(*n)))
                            .collect(),
                        &speed,
                        &mut order,
                        |v, value, _, cx| {
                            if let Ok(percent) = value.parse::<u16>() {
                                v.media
                                    .speed
                                    .update(cx, |s, cx| s.set_value(f64::from(percent) / 100., cx));
                                v.apply_speed(percent, cx);
                            }
                        },
                    ));
                }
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
                if !in_trailer {
                    body = body.child(dropdown("Video quality", &m.quality, &mut order));
                    if self.has_sources {
                        body = body.child(dropdown("Source file", &m.source, &mut order));
                    }
                    if m.switching_quality {
                        body = body.child(
                            HikProgressBar::new("quality-switch", "Switching quality")
                                .indeterminate(true),
                        );
                    }
                }
                if m.audio.read(cx).is_disabled() {
                    body = body.child(div().text_color(t.text_secondary).child("No audio tracks"));
                } else {
                    body = body.child(dropdown("Audio quality", &m.audio, &mut order));
                }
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
                body = body.child(dropdown("Subtitle language", &m.captions, &mut order));
                order.push(m.timing.focus_handle(cx));
                body = body.child(m.timing.clone());
                if tracks.subtitles.iter().any(|t| t.selected && t.bitmap) {
                    body = body.child("Image subtitles keep their original styling and position.");
                } else {
                    order.push(m.size.focus_handle(cx));
                    order.push(m.show_box.focus_handle(cx));
                    body = body.child(m.size.clone()).child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child("Show box")
                            .child(m.show_box.clone()),
                    );
                    let reset = self
                        .handles
                        .borrow_mut()
                        .entry("reset-caption".into())
                        .or_insert_with(|| cx.focus_handle().tab_stop(true))
                        .clone();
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
                    order.push(reset.clone());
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
        }
        let title = self.menu.info().1;
        let card = div()
            .id("media-panel")
            .debug_selector(|| "media-panel".into())
            .on_scroll(|_, _, cx| cx.stop_propagation())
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
                        crate::buttons::icon_button(
                            "media-done",
                            "Close",
                            include_bytes!("../../../../artwork/phosphor/x.svg"),
                        )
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
    let (view, cx) = setup_player(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.update(|w, app| {
        view.update(app, |v, cx| {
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
        (Menu::Captions, "media-captions"),
        (Menu::Audio, "media-audio-delay"),
        (Menu::Speed, "speed-150"),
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
            assert_eq!(view.read_with(cx, |v, _| v.watch.state.tracks.speed), 1.5);
        }
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("media-panel").is_none());
    }
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn speed_steps_presets_and_wheel_input_stay_in_their_regions(cx: &mut gpui::TestAppContext) {
    let (view, cx) = setup_player(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    draw(cx);
    let wheel = |cx: &mut gpui::VisualTestContext, id: &'static str, expected| {
        let position = cx.debug_bounds(id).unwrap().center();
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Lines(gpui::point(0., -1.)),
            ..Default::default()
        });
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, app| v.watch.volume.read(app).value()),
            expected,
            "{id}"
        );
    };
    wheel(cx, "player-speed", 100.);
    wheel(cx, "cinema-player", 95.);
    cx.update(|w, app| view.update(app, |v, cx| v.show_media_panel(Menu::Speed, w, cx)));
    draw(cx);
    wheel(cx, "media-speed", 95.);
    wheel(cx, "media-done", 95.);
    wheel(cx, "player-speed", 95.);
    wheel(cx, "cinema-player", 90.);
    let slider = cx.debug_bounds("media-speed").unwrap();
    for (id, speed) in [
        ("speed-50", 0.5),
        ("speed-100", 1.),
        ("speed-150", 1.5),
        ("speed-200", 2.),
    ] {
        let button = cx.debug_bounds(id).unwrap();
        assert!(button.top() >= slider.bottom());
        cx.simulate_click(button.center(), Default::default());
        draw(cx);
        view.read_with(cx, |v, app| {
            assert_eq!(v.watch.state.tracks.speed, speed);
            assert_eq!(v.media.speed.read(app).value(), speed);
        });
    }
    cx.update(|w, app| w.focus(&view.read(app).media.speed.focus_handle(app), app));
    for (key, speed) in [("home", 0.25), ("right", 0.30), ("end", 3.)] {
        cx.simulate_keystrokes(key);
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.watch.state.tracks.speed), speed);
    }
}

#[cfg(all(test, debug_assertions))]
#[gpui::test]
fn player_selects_keep_the_panel_open_and_restore_focus(cx: &mut gpui::TestAppContext) {
    let (view, cx) = setup_player(cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
    cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
    cx.update(|_, app| {
        view.update(app, |v, _| {
            let track = player::Track {
                id: 2,
                label: "English · AAC · Stereo".into(),
                language: "eng".into(),
                english: true,
                bitmap: false,
                selected: true,
            };
            let tracks = Arc::make_mut(&mut v.watch.state.tracks);
            tracks.audio.push(track.clone());
            tracks.subtitles.push(player::Track {
                label: "English".into(),
                selected: false,
                ..track
            });
        })
    });
    draw(cx);
    assert!(cx.debug_bounds("player-quality").is_none());
    for (menu, id, label) in [
        (Menu::Audio, "media-audio", "English · AAC · Stereo"),
        (Menu::Audio, "media-quality", "Auto"),
        (Menu::Captions, "media-captions", "Off"),
    ] {
        cx.update(|w, app| view.update(app, |v, cx| v.show_media_panel(menu, w, cx)));
        draw(cx);
        let pos = cx.debug_bounds(id).unwrap().center();
        if menu == Menu::Audio {
            assert!(cx.debug_bounds("media-audio-delay").is_some());
            assert!(cx.debug_bounds("media-quality").is_some());
            assert!(cx.debug_bounds("media-audio").is_some());
        }
        cx.update(|w, _| assert!(w.debug_a11y_tree_json().unwrap().contains(label)));
        cx.simulate_click(pos, Default::default());
        draw(cx);
        assert!(cx.debug_bounds("selectMenuCard").is_some());
        assert!(cx.debug_bounds("media-panel").is_some());
        if menu == Menu::Captions {
            cx.simulate_keystrokes("down enter");
            draw(cx);
            assert_eq!(
                view.read_with(cx, |v, app| v.media.captions.read(app).selected_label()),
                "English"
            );
            cx.simulate_click(pos, Default::default());
            draw(cx);
            cx.simulate_keystrokes("home enter");
            draw(cx);
            assert_eq!(
                view.read_with(cx, |v, app| v.media.captions.read(app).selected_label()),
                "Off"
            );
        } else {
            cx.simulate_keystrokes("escape");
        }
        draw(cx);
        assert!(cx.debug_bounds("selectMenuCard").is_none());
        assert!(cx.debug_bounds("media-panel").is_some());
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("media-panel").is_none());
        cx.update(|w, app| assert!(view.read(app).media.openers[menu as usize].is_focused(w)));
    }
}
