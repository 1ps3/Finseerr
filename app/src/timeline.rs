//! FinSeerr's movie and volume tracks. HIK maps pointer coordinates, controls
//! drag capture and draws keyboard focus. A movie drag is only a preview
//! until release, so downloading and decoding can continue uninterrupted.
mod preview;

use crate::{jellyfin::Server, watch::time};
use gpui::{
    AccessibleAction, App, Bounds, BoxShadow, Context, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Orientation, Pixels,
    Render, Role, Subscription, Window, canvas, div, fill, hsla, img, point, prelude::*, px, rgba,
    size,
};
use hik_gpui::{
    HikUiState,
    widgets::{SliderState, interaction::capture_left_drag, paint_focus_ring},
};
use preview::{PreviewController, preview_card_geometry};

pub struct Changed(pub f64);

pub(crate) const VOLUME_STEP: f64 = 5.;

pub struct Timeline {
    id: &'static str,
    label: &'static str,
    volume: bool,
    enabled: bool,
    state: SliderState,
    focus: FocusHandle,
    chapters: Vec<(f64, String)>,
    intermission: Option<f64>,
    preview: Option<f64>,
    previews: PreviewController,
    drag_origin: f64,
    scroll_pixels: f32,
    capture: Option<[Subscription; 2]>,
}

impl EventEmitter<Changed> for Timeline {}

impl Focusable for Timeline {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Timeline {
    pub fn new(
        id: &'static str,
        label: &'static str,
        volume: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_global::<HikUiState>(|_, cx| cx.notify())
            .detach();
        let state = if volume {
            SliderState::new(100., 0., 100., 1., 100.)
        } else {
            SliderState::new(0., 0., 1., 0.01, 0.)
        };
        Self {
            id,
            label,
            volume,
            enabled: volume,
            state,
            focus: cx.focus_handle().tab_stop(volume),
            chapters: Vec::new(),
            intermission: None,
            preview: None,
            previews: PreviewController::new(),
            drag_origin: 0.,
            scroll_pixels: 0.,
            capture: None,
        }
    }

    pub fn value(&self) -> f64 {
        self.state.value
    }
    pub fn dragging(&self) -> bool {
        self.state.dragging
    }

    pub fn sync(&mut self, value: f64, max: f64, enabled: bool, cx: &mut Context<Self>) {
        let valid = value.is_finite() && max.is_finite() && max > 0.;
        let enabled = enabled && valid;
        let max = if valid { max } else { 1. };
        if self.dragging() && enabled {
            return;
        }
        let changed = self.enabled != enabled || self.state.max != max;
        if self.enabled != enabled {
            self.focus = self.focus.clone().tab_stop(enabled);
            self.enabled = enabled;
            if !enabled {
                self.cancel(cx);
                self.preview = None;
                self.previews.cancel_active();
            }
        }
        self.state.max = max;
        if self.state.set_value(if valid { value } else { 0. }) || changed {
            cx.notify();
        }
    }

    pub fn set_intermission(&mut self, at: Option<f64>, cx: &mut Context<Self>) {
        let at = at.filter(|v| !self.volume && v.is_finite() && *v > 0.);
        if self.intermission != at {
            self.intermission = at;
            cx.notify();
        }
    }

    fn break_fraction(&self) -> Option<f32> {
        self.intermission
            .filter(|at| self.enabled && *at < self.state.max)
            .map(|at| (at / self.state.max) as f32)
    }

    pub fn set_chapters(&mut self, mut chapters: Vec<(f64, String)>, cx: &mut Context<Self>) {
        chapters.retain(|(at, _)| at.is_finite() && *at >= 0.);
        chapters.sort_by(|a, b| a.0.total_cmp(&b.0));
        chapters.dedup_by(|a, b| a.0 == b.0);
        self.chapters = chapters;
        cx.notify();
    }

    pub fn set_preview_source(&mut self, server: Server, item_id: String, cx: &mut Context<Self>) {
        if self.volume {
            return;
        }
        self.previews.set_source(server, item_id, cx);
        if self.enabled
            && let Some(value) = self.preview
        {
            self.previews.request_at(value, cx);
        }
        cx.notify();
    }

    pub fn clear_preview_source(&mut self, cx: &mut Context<Self>) {
        self.previews.clear(cx);
        cx.notify();
    }

    fn describe(&self, value: f64) -> String {
        if self.volume {
            return format!("{value:.0}%");
        }
        if let Some(at) = self
            .intermission
            .filter(|_| self.break_fraction().is_some())
        {
            let width = (f32::from(self.state.last_bounds.get().size.width) - 14.).max(1.);
            if (at - value).abs() <= (self.state.max * 5. / f64::from(width)).min(60.) {
                return format!("{}  ·  Ice cream break 🍦", time(value));
            }
        }
        let stamp = time(value);
        let number = self.chapters.partition_point(|(at, _)| *at <= value);
        if number == 0 {
            return stamp;
        }
        match self.chapters[number - 1].1.trim() {
            "" => format!("{stamp}  ·  Chapter {number:02}"),
            chapter => format!("{stamp}  ·  {chapter}"),
        }
    }

    fn change(&mut self, value: f64, cx: &mut Context<Self>) {
        if self.enabled && !self.dragging() && self.state.set_value(value) {
            cx.emit(Changed(self.value()));
            cx.notify();
        }
    }

    pub(crate) fn scroll_volume(&mut self, event: &gpui::ScrollEvent, cx: &mut Context<Self>) {
        use gpui::{ScrollDelta, TouchPhase};
        if !self.volume || !self.enabled || self.dragging() {
            return;
        }
        if matches!(
            event.touch_phase,
            TouchPhase::Started | TouchPhase::Cancelled
        ) {
            self.scroll_pixels = 0.;
        }
        let delta = event.delta.pixel_delta(px(1.));
        if event.touch_phase == TouchPhase::Cancelled || delta.y.abs() <= delta.x.abs() {
            return;
        }
        cx.stop_propagation();
        let y = delta.y.as_f32();
        let steps = match event.delta {
            // OS wheel settings can report several lines for a single notch.
            ScrollDelta::Lines(_) => y.signum(),
            ScrollDelta::Pixels(_) => {
                const PIXELS_PER_STEP: f32 = 40.;
                if self.scroll_pixels * y < 0. {
                    self.scroll_pixels = 0.;
                }
                self.scroll_pixels += y;
                let steps = (self.scroll_pixels / PIXELS_PER_STEP).trunc();
                self.scroll_pixels %= PIXELS_PER_STEP;
                steps
            }
        };
        self.change(self.value() + f64::from(steps) * VOLUME_STEP, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let step = if self.volume || event.keystroke.modifiers.shift {
            1.
        } else {
            5.
        };
        let value = match event.keystroke.key.as_str() {
            "left" | "down" => self.value() - step,
            "right" | "up" => self.value() + step,
            "home" => 0.,
            "end" => self.state.max,
            "escape" if self.dragging() => {
                self.cancel(cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        self.change(value, cx);
    }

    fn begin(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled {
            return;
        }
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        self.capture = Some([
            cx.on_blur(&self.focus, window, |track, _, cx| track.cancel(cx)),
            cx.observe_window_activation(window, |track, window, cx| {
                if !window.is_window_active() {
                    track.cancel(cx);
                }
            }),
        ]);
        self.drag_origin = self.value();
        self.state.dragging = true;
        self.move_to(event.position.x, cx);
        cx.notify();
    }
    fn move_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.state.set_from_pointer_x(x) {
            if self.volume {
                cx.emit(Changed(self.value()));
            }
            cx.notify();
        }
        let value = self.value();
        self.preview = Some(value);
        if !self.volume && self.enabled {
            self.previews.request_at(value, cx);
        }
    }
    fn hover(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.volume || self.dragging() || !self.enabled {
            return;
        }
        let mut probe = self.state.clone();
        probe.last_bounds.set(self.state.last_bounds.get());
        probe.set_from_pointer_x(event.position.x);
        let value = probe.value;
        let changed = self.preview.replace(value) != Some(value);
        self.previews.request_at(value, cx);
        if changed {
            cx.notify();
        }
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.dragging() {
            if !self.volume {
                self.state.set_value(self.drag_origin);
            }
            self.finish(cx);
        }
    }
    fn finish(&mut self, cx: &mut Context<Self>) {
        if !self.dragging() {
            return;
        }
        self.capture = None;
        self.state.dragging = false;
        if !self.volume && self.value() != self.drag_origin {
            cx.emit(Changed(self.value()));
        }
        self.preview = None;
        self.previews.cancel_active();
        cx.notify();
    }
}

impl Render for Timeline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = HikUiState::snapshot(cx);
        let focused = ui.shows_focus_ring(&self.focus, window);
        let dragging = self.dragging();
        let enabled = self.enabled;
        let state = self.state.clone();
        let id = self.id;
        let max = state.max;
        let step = if self.volume { 1. } else { 5. };
        let intermission = self.break_fraction();
        let ticks: Vec<_> = self
            .chapters
            .iter()
            .filter(|(v, _)| *v > 0. && *v < max)
            .map(|(v, _)| (*v / max) as f32)
            .collect();
        let geometry = self.state.last_bounds.clone();
        let target = cx.weak_entity();
        let track = canvas(
            move |bounds, _, _| geometry.set(bounds),
            move |bounds, _, window, _| {
                if dragging {
                    capture_left_drag(
                        window,
                        target,
                        Self::dragging,
                        |track, event, cx| track.move_to(event.position.x, cx),
                        Self::finish,
                    );
                }
                if focused {
                    paint_focus_ring(window, bounds, px(6.), ui.theme.slider_accent);
                }
                let width = f32::from(bounds.size.width);
                if width < 14. {
                    return;
                }
                let mid = bounds.center().y;
                let x = bounds.left();
                let center = state.fill_width_px(width).max(7.);
                let bar = |offset: f32, w: f32, h: f32| {
                    Bounds::new(point(x + px(offset), mid - px(h * 0.5)), size(px(w), px(h)))
                };
                window.paint_quad(fill(bar(0., width, 6.), rgba(0x00000066)).corner_radii(px(3.)));
                window.paint_quad(fill(bar(0., width, 4.), rgba(0xffffff63)).corner_radii(px(2.)));
                if !enabled {
                    return;
                }
                if state.value > 0. {
                    window
                        .paint_quad(fill(bar(0., center, 4.), gpui::white()).corner_radii(px(2.)));
                }
                for fraction in ticks {
                    window.paint_quad(fill(
                        bar(7. + (width - 14.) * fraction - 0.75, 1.5, 8.),
                        rgba(0x17181ccd),
                    ));
                }
                if let Some(fraction) = intermission {
                    let at = 7. + (width - 14.) * fraction;
                    window.paint_quad(
                        fill(bar(at - 3.5, 7., 16.), rgba(0x151419d9)).corner_radii(px(3.5)),
                    );
                    window.paint_quad(
                        fill(bar(at - 2., 4., 13.), rgba(0xffca72ff)).corner_radii(px(2.)),
                    );
                }
                let radius = if dragging || focused { 7. } else { 5.5 };
                window.paint_quad(
                    fill(
                        bar(center - radius - 1., radius * 2. + 2., radius * 2. + 2.),
                        rgba(0x00000066),
                    )
                    .corner_radii(px(8.)),
                );
                window.paint_quad(
                    fill(
                        bar(center - radius, 2. * radius, 2. * radius),
                        gpui::white(),
                    )
                    .corner_radii(px(radius)),
                );
            },
        )
        .size_full();

        let display = self.describe(self.value());
        let preview = self.preview.or_else(|| focused.then_some(self.value()));
        let thumbnail = self
            .preview
            .filter(|_| !self.volume && enabled)
            .and_then(|value| self.previews.cached_at(value));
        div()
            .id(id)
            .accessibility_id(id)
            .debug_selector(move || id.into())
            .role(Role::Slider)
            .aria_label(self.label)
            .aria_orientation(Orientation::Horizontal)
            .aria_disabled(!enabled)
            .aria_numeric_value(self.value())
            .aria_value(display)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(max)
            .aria_numeric_value_step(step)
            .w_full()
            .h(px(24.))
            .flex_none()
            .relative()
            .block_mouse_except_scroll()
            .when(enabled, |el| {
                let exact = cx.weak_entity();
                let inc = exact.clone();
                let dec = exact.clone();
                el.track_focus(&self.focus)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::begin))
                    .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, cx| s.finish(cx)))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|s, _, _, cx| s.finish(cx)))
                    .on_mouse_move(cx.listener(Self::hover))
                    .on_hover(cx.listener(|s, over: &bool, _, cx| {
                        if !*over && !s.dragging() {
                            s.previews.cancel_active();
                            if s.preview.take().is_some() {
                                cx.notify();
                            }
                        }
                    }))
                    .on_key_down(cx.listener(Self::key))
                    .on_a11y_action(AccessibleAction::SetValue, move |value, _, cx| {
                        if let Some(gpui::accesskit::ActionData::NumericValue(value)) = value {
                            let _ = exact.update(cx, |s, cx| {
                                if (0.0..=s.state.max).contains(value) {
                                    s.change(*value, cx)
                                }
                            });
                        }
                    })
                    .on_a11y_action(AccessibleAction::Increment, move |_, _, cx| {
                        let _ = inc.update(cx, |s, cx| s.change(s.value() + step, cx));
                    })
                    .on_a11y_action(AccessibleAction::Decrement, move |_, _, cx| {
                        let _ = dec.update(cx, |s, cx| s.change(s.value() - step, cx));
                    })
            })
            .child(track)
            .when_some(preview, |el, value| {
                let label = self.describe(value);
                let width = f32::from(self.state.last_bounds.get().size.width);
                if let Some(image) = thumbnail
                    && let Some(layout) = preview_card_geometry(width, value, max, image.size(0))
                {
                    return el.child(
                        div()
                            .debug_selector(move || format!("{id}-preview-thumbnail"))
                            .absolute()
                            .left(px(layout.left))
                            .bottom(px(28.))
                            .w(px(layout.card_width))
                            .p(px(4.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .rounded(px(8.))
                            .bg(rgba(0x111218f0))
                            .border_1()
                            .border_color(rgba(0xffffff38))
                            .shadow(vec![
                                BoxShadow::new(px(0.), px(6.), hsla(0., 0., 0., 0.45))
                                    .blur_radius(px(14.))
                                    .spread_radius(px(0.)),
                            ])
                            .child(
                                div()
                                    .w(px(layout.thumb_width))
                                    .h(px(layout.thumb_height))
                                    .overflow_hidden()
                                    .rounded(px(5.))
                                    .bg(rgba(0x000000ff))
                                    .child(
                                        img(image)
                                            .size_full()
                                            .rounded(px(5.))
                                            .object_fit(ObjectFit::Cover),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_center()
                                    .font_family("Geist Mono")
                                    .text_size(px(11.))
                                    .text_color(gpui::white())
                                    .line_height(px(18.))
                                    .px(px(4.))
                                    .child(label),
                            ),
                    );
                }
                let tip = (24. + label.chars().count() as f32 * 6.8)
                    .min(240.)
                    .min(width);
                let left =
                    (width * (value / max) as f32 - tip * 0.5).clamp(0., (width - tip).max(0.));
                el.child(
                    div()
                        .debug_selector(move || format!("{id}-preview-label"))
                        .absolute()
                        .left(px(left))
                        .bottom(px(26.))
                        .w(px(tip))
                        .truncate()
                        .text_center()
                        .font_family("Geist Mono")
                        .text_size(px(11.))
                        .text_color(gpui::white())
                        .line_height(px(22.))
                        .px(px(7.))
                        .rounded(px(6.))
                        .bg(rgba(0x111218f0))
                        .border_1()
                        .border_color(rgba(0xffffff38))
                        .child(label),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::{cell::RefCell, rc::Rc};

    #[gpui::test]
    fn break_marker_tracks_duration_and_clears_without_changing_chapters(cx: &mut TestAppContext) {
        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (track, cx) = cx.add_window_view(|_, cx| Timeline::new("break", "Seek", false, cx));
        cx.update(|_, app| {
            track.update(app, |s, cx| {
                s.set_chapters(vec![(90., "Chapter".into())], cx);
                s.set_intermission(Some(90.), cx);
                assert_eq!(s.break_fraction(), None);
                s.sync(30., 180., true, cx);
                assert_eq!(s.break_fraction(), Some(0.5));
                assert!(s.describe(90.).contains("Ice cream break"));
                s.sync(30., 360., true, cx);
                assert_eq!(s.break_fraction(), Some(0.25));
                s.set_intermission(None, cx);
                assert_eq!(s.break_fraction(), None);
                assert!(s.describe(90.).ends_with("Chapter"));
            })
        });
    }

    #[gpui::test]
    fn timeline_commits_once_and_preserves_a_drag_across_player_updates(cx: &mut TestAppContext) {
        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (track, cx) = cx.add_window_view(|_, cx| Timeline::new("seek-test", "Seek", false, cx));
        let changes = Rc::new(RefCell::new(Vec::new()));
        cx.update(|w, cx| {
            let events = changes.clone();
            cx.subscribe(&track, move |_, e: &Changed, _| {
                events.borrow_mut().push(e.0)
            })
            .detach();
            track.update(cx, |slider, cx| {
                slider.sync(10., 120., true, cx);
                slider.set_chapters(
                    vec![
                        (60., "半分".into()),
                        (f64::NAN, "invalid".into()),
                        (0., String::new()),
                    ],
                    cx,
                );
                assert!(slider.describe(59.).ends_with("Chapter 01"));
                assert!(slider.describe(60.).ends_with("半分"));
            });
            w.draw(cx).clear(cx);
        });
        let bounds = track.read_with(cx, |s, _| s.state.last_bounds.get());
        let pos = bounds.center();
        cx.simulate_mouse_down(pos, MouseButton::Left, Default::default());
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            track.update(cx, |s, cx| {
                assert!(s.dragging());
                s.sync(11., 120., true, cx);
                assert_eq!(s.value(), 60.);
            });
        });
        let end = point(bounds.right() + px(5.), pos.y);
        cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
        assert!(changes.borrow().is_empty());
        cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
        assert_eq!(&*changes.borrow(), &[120.]);
        cx.simulate_keystrokes("left");
        assert_eq!(&*changes.borrow(), &[120., 115.]);
        cx.update(|_, cx| {
            track.update(cx, |s, cx| {
                s.sync(0., f64::INFINITY, true, cx);
                assert!(!s.enabled);
                assert_eq!(s.value(), 0.);
            })
        });
    }
    #[gpui::test]
    fn volume_is_live_and_silent_sync_never_emits(cx: &mut TestAppContext) {
        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (track, cx) =
            cx.add_window_view(|_, cx| Timeline::new("volume-test", "Volume", true, cx));
        let changes = Rc::new(RefCell::new(Vec::new()));
        cx.update(|w, cx| {
            let events = changes.clone();
            cx.subscribe(&track, move |_, e: &Changed, _| {
                events.borrow_mut().push(e.0)
            })
            .detach();
            track.update(cx, |s, cx| s.sync(27., 100., true, cx));
            w.draw(cx).clear(cx);
        });
        assert!(changes.borrow().is_empty());
        let pos = track.read_with(cx, |s, _| s.state.last_bounds.get().center());
        cx.simulate_mouse_down(pos, MouseButton::Left, Default::default());
        assert_eq!(&*changes.borrow(), &[50.]);
        cx.simulate_mouse_up(pos, MouseButton::Left, Default::default());
        assert_eq!(&*changes.borrow(), &[50.]);
    }

    fn mock_jellyfin_chapter_server(
        replies: Vec<(u16, Vec<u8>)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            thread,
            time::Duration,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/base", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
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
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut req_body = vec![0u8; length];
                reader.read_exact(&mut req_body).unwrap();
                requests.push(head);
                write!(
                    conn,
                    "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                conn.write_all(&body).unwrap();
            }
            requests
        });
        (address, worker)
    }

    fn test_png(color: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(320, 180, image::Rgba(color))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[gpui::test]
    fn hover_and_drag_fetch_verified_chapter_thumbnails_on_demand_with_fallback_and_clear(
        cx: &mut TestAppContext,
    ) {
        use serde_json::json;

        let manifest = json!({
            "Id": "film",
            "RunTimeTicks": 1_200_000_000u64,
            "Chapters": [
                {"StartPositionTicks": -1, "Name": "Invalid", "ImageTag": "skip"},
                {"StartPositionTicks": 900_000_000u64, "Name": "Finale"},
                {"StartPositionTicks": 600_000_000u64, "Name": "Middle", "ImageTag": "tagmid"},
                {"StartPositionTicks": 0u64, "Name": "Intro", "ImageTag": "tagintro"}
            ]
        });
        let (address, worker) = mock_jellyfin_chapter_server(vec![
            (
                200,
                json!({"User":{"Id":"me"}, "ServerId":"main", "AccessToken":"fake-token"})
                    .to_string()
                    .into_bytes(),
            ),
            (200, json!({"ServerName": "Home"}).to_string().into_bytes()),
            (200, manifest.to_string().into_bytes()),
            (200, test_png([220, 80, 40, 255])),
            (200, test_png([40, 140, 220, 255])),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();

        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (track, cx) =
            cx.add_window_view(|_, cx| Timeline::new("seek-thumb", "Seek", false, cx));
        cx.simulate_resize(size(px(480.), px(240.)));
        cx.update(|w, cx| {
            track.update(cx, |slider, cx| {
                slider.set_chapters(
                    vec![
                        (0., "Intro".into()),
                        (60., "Middle".into()),
                        (90., "Finale".into()),
                    ],
                    cx,
                );
                // Matches watch.rs start order: set source before initial disabled sync.
                slider.set_preview_source(server.clone(), "film".into(), cx);
                slider.sync(0., 0., false, cx);
                slider.sync(10., 120., true, cx);
                assert!(slider.previews.has_source());
                assert_eq!(slider.previews.cached_len(), 0);
            });
            w.draw(cx).clear(cx);
        });
        // No network traffic before hover or drag.
        cx.run_until_parked();
        assert_eq!(track.read_with(cx, |s, _| s.previews.cached_len()), 0);

        let bounds = track.read_with(cx, |s, _| s.state.last_bounds.get());
        let y = bounds.center().y;
        let width = f32::from(bounds.size.width);

        // Hover over Intro (0..60s) -> loads manifest and fetches raw Jellyfin chapter index 3.
        let pos_intro = point(bounds.left() + px(width * 0.15), y);
        cx.simulate_mouse_move(pos_intro, None, Default::default());
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            track.update(cx, |s, _| {
                assert_eq!(s.previews.cached_len(), 1);
                assert!(s.previews.cached_at(15.).is_some());
            });
        });
        #[cfg(debug_assertions)]
        assert!(cx.debug_bounds("seek-thumb-preview-thumbnail").is_some());

        // Hover over Finale (90..120s, no ImageTag) -> no fetch, falls back to text label.
        let pos_finale = point(bounds.left() + px(width * 0.88), y);
        cx.simulate_mouse_move(pos_finale, None, Default::default());
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            track.update(cx, |s, _| {
                assert_eq!(s.previews.cached_len(), 1);
                assert!(s.previews.cached_at(105.).is_none());
            });
        });
        #[cfg(debug_assertions)]
        {
            assert!(cx.debug_bounds("seek-thumb-preview-thumbnail").is_none());
            assert!(cx.debug_bounds("seek-thumb-preview-label").is_some());
        }

        // Drag onto Middle (60..90s) -> fetches raw Jellyfin chapter index 2 on demand.
        let pos_middle = point(bounds.left() + px(width * 0.56), y);
        cx.simulate_mouse_down(pos_middle, MouseButton::Left, Default::default());
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            track.update(cx, |s, _| {
                assert!(s.dragging());
                assert_eq!(s.previews.cached_len(), 2);
                assert!(s.previews.cached_at(65.).is_some());
            });
        });
        #[cfg(debug_assertions)]
        assert!(cx.debug_bounds("seek-thumb-preview-thumbnail").is_some());
        cx.simulate_mouse_up(pos_middle, MouseButton::Left, Default::default());

        // Stopping playback clears preview source and releases cached textures.
        cx.update(|_, cx| {
            track.update(cx, |s, cx| {
                s.clear_preview_source(cx);
                assert!(!s.previews.has_source());
                assert_eq!(s.previews.cached_len(), 0);
            });
        });
        cx.simulate_mouse_move(pos_intro, None, Default::default());
        cx.run_until_parked();
        assert_eq!(track.read_with(cx, |s, _| s.previews.cached_len()), 0);

        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[2].starts_with("GET /base/Items/film?UserId=me&Fields=Chapters "));
        assert!(
            requests[3].starts_with("GET /base/Items/film/Images/Chapter/3?")
                && requests[3].contains("Tag=tagintro")
        );
        assert!(
            requests[4].starts_with("GET /base/Items/film/Images/Chapter/2?")
                && requests[4].contains("Tag=tagmid")
        );
    }

    #[gpui::test]
    fn stale_responses_and_volume_slider_never_populate_preview_cache(cx: &mut TestAppContext) {
        use serde_json::json;

        let (address, worker) = mock_jellyfin_chapter_server(vec![
            (
                200,
                json!({"User":{"Id":"me"}, "ServerId":"main", "AccessToken":"fake-token"})
                    .to_string()
                    .into_bytes(),
            ),
            (200, json!({"ServerName": "Home"}).to_string().into_bytes()),
        ]);
        let server = Server::login(&address, "me", "secret").unwrap();
        worker.join().unwrap();

        cx.update(|cx| hik_gpui::init(cx, Default::default()));
        let (volume, vcx) =
            cx.add_window_view(|_, cx| Timeline::new("vol-preview", "Volume", true, cx));
        vcx.update(|_, cx| {
            volume.update(cx, |s, cx| {
                s.set_preview_source(server.clone(), "film".into(), cx);
                assert!(!s.previews.has_source());
            });
        });

        let (seek, scx) =
            cx.add_window_view(|_, cx| Timeline::new("seek-stale", "Seek", false, cx));
        scx.update(|_, cx| {
            seek.update(cx, |s, cx| {
                s.set_preview_source(server.clone(), "film-a".into(), cx);
                let stale_gen = s.previews.generation();
                s.set_preview_source(server, "film-b".into(), cx);
                assert_ne!(s.previews.generation(), stale_gen);

                // Late manifest and image from film-a must be ignored and dropped cleanly.
                assert!(!s.previews.finish_manifest(
                    stale_gen,
                    Ok(vec![(0, 0.0, Some("oldtag".into()))]),
                    Some(5.0),
                ));
                let decoded = preview::decode_thumbnail(test_png([10, 20, 30, 255]));
                assert!(
                    !s.previews
                        .finish_image(stale_gen, 0, decoded, Some(5.0), cx)
                );
                assert_eq!(s.previews.cached_len(), 0);
                assert!(s.previews.cached_at(5.0).is_none());
            });
        });
    }
}
