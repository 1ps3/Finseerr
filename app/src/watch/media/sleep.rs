//! Session-only sleep timer state, remaining-time display, and audio delay bounds.
use super::*;

pub(super) const OFF_VALUE: &str = "off";
pub(super) const PRESETS_MINUTES: [u32; 5] = [15, 30, 45, 60, 90];

pub(super) const AUDIO_DELAY_MIN: f64 = -2.0;
pub(super) const AUDIO_DELAY_MAX: f64 = 2.0;
pub(super) const AUDIO_DELAY_STEP: f64 = 0.05;
pub(super) const AUDIO_DELAY_DEFAULT: f64 = 0.0;

pub(super) fn select_items() -> Vec<SelectItem> {
    let mut items = Vec::with_capacity(PRESETS_MINUTES.len() + 1);
    items.push(SelectItem::new(OFF_VALUE, "Off"));
    for minutes in PRESETS_MINUTES {
        items.push(SelectItem::new(
            minutes.to_string(),
            format!("{minutes} minutes"),
        ));
    }
    items
}

pub(super) fn parse_preset(value: &str) -> Option<u32> {
    let minutes = value.parse::<u32>().ok()?;
    PRESETS_MINUTES.contains(&minutes).then_some(minutes)
}

pub(super) fn sanitize_audio_delay(seconds: f64) -> f64 {
    if !seconds.is_finite() {
        return AUDIO_DELAY_DEFAULT;
    }
    let clamped = seconds.clamp(AUDIO_DELAY_MIN, AUDIO_DELAY_MAX);
    let snapped = (clamped / AUDIO_DELAY_STEP).round() * AUDIO_DELAY_STEP;
    let rounded = ((snapped * 100.0).round() / 100.0).clamp(AUDIO_DELAY_MIN, AUDIO_DELAY_MAX);
    if rounded == 0.0 { 0.0 } else { rounded }
}

pub(super) fn format_remaining(remaining: Duration) -> String {
    if remaining.is_zero() {
        return "Pausing shortly".into();
    }
    let secs = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    if secs < 60 {
        "Pauses in less than 1 min".into()
    } else {
        let mins = secs.div_ceil(60);
        format!("Pauses in {mins} min")
    }
}

struct ActiveTimer {
    screening_id: u64,
    token: u64,
    deadline: Instant,
    displayed_remaining: String,
    _task: gpui::Task<()>,
}

#[derive(Default)]
pub(super) struct SleepTimer {
    next_token: u64,
    active: Option<ActiveTimer>,
}

impl SleepTimer {
    pub(super) fn is_active_for(&self, screening_id: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.screening_id == screening_id)
    }

    pub(super) fn matches(&self, screening_id: u64, token: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.screening_id == screening_id && active.token == token)
    }

    pub(super) fn next_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.next_token
    }

    pub(super) fn arm(
        &mut self,
        screening_id: u64,
        token: u64,
        deadline: Instant,
        now: Instant,
        task: gpui::Task<()>,
    ) {
        let remaining = deadline.saturating_duration_since(now);
        self.active = Some(ActiveTimer {
            screening_id,
            token,
            deadline,
            displayed_remaining: format_remaining(remaining),
            _task: task,
        });
    }

    pub(super) fn cancel(&mut self) {
        self.next_token = self.next_token.wrapping_add(1);
        self.active = None;
    }

    pub(super) fn refresh_remaining(&mut self, screening_id: u64, now: Instant) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if active.screening_id != screening_id {
            self.cancel();
            return false;
        }
        let remaining = active.deadline.saturating_duration_since(now);
        active.displayed_remaining = format_remaining(remaining);
        true
    }

    pub(super) fn displayed_remaining(&self, screening_id: u64) -> Option<&str> {
        self.active
            .as_ref()
            .filter(|active| active.screening_id == screening_id)
            .map(|active| active.displayed_remaining.as_str())
    }

    #[cfg(test)]
    fn rewind_deadline(&mut self, elapsed: Duration) {
        if let Some(active) = self.active.as_mut() {
            active.deadline = active
                .deadline
                .checked_sub(elapsed)
                .unwrap_or_else(Instant::now);
        }
    }
}

impl Session {
    pub(super) fn arm_sleep_timer(&mut self, minutes: u32, cx: &mut Context<Self>) {
        if !PRESETS_MINUTES.contains(&minutes) {
            return;
        }
        let duration = Duration::from_secs(u64::from(minutes) * 60);
        let now = Instant::now();
        let deadline = now + duration;
        let screening_id = self.watch.screening_id;
        self.media.sleep.cancel();
        let token = self.media.sleep.next_token();
        // One-shot executor timer with no polling; still fires while hidden or in tray.
        let delay = cx.background_executor().timer(duration);
        let task = cx.spawn(async move |weak, cx| {
            delay.await;
            let _ = weak.update(cx, |v, cx| {
                v.fire_sleep_timer(screening_id, token, cx);
            });
        });
        self.media
            .sleep
            .arm(screening_id, token, deadline, now, task);
        self.media
            .sleep_select
            .update(cx, |s, cx| s.set_by_value(&minutes.to_string(), cx));
        cx.notify();
    }

    fn fire_sleep_timer(&mut self, screening_id: u64, token: u64, cx: &mut Context<Self>) {
        if self.watch.screening_id != screening_id || !self.media.sleep.matches(screening_id, token)
        {
            return;
        }
        self.clear_sleep_timer(cx);
        if self.quitting {
            return;
        }
        if let Some(engine) = &self.watch.engine {
            let was_paused = self.watch.state.paused;
            // Always send an explicit pause; never toggle an already-paused player.
            engine.pause();
            self.watch.release_display();
            self.watch.hide_screening();
            self.watch.state.paused = true;
            if !was_paused && let Some(reports) = &mut self.watch.reports {
                reports.send("progress", &self.watch.state);
                self.record_current_progress();
            }
            self.watch.show();
            if !hik_gpui::backend::system::resident(cx) {
                self.alerts.host.update(cx, |h, cx| {
                    h.push("Sleep timer paused playback.", ToastTone::Neutral, cx)
                });
            }
        }
        cx.notify();
    }

    pub(super) fn clear_sleep_timer(&mut self, cx: &mut Context<Self>) {
        self.media.sleep.cancel();
        self.media
            .sleep_select
            .update(cx, |s, cx| s.set_by_value(OFF_VALUE, cx));
        cx.notify();
    }

    pub(crate) fn cancel_sleep_timer(&mut self, cx: &mut Context<Self>) {
        self.clear_sleep_timer(cx);
        self.media.audio_delay_seconds = AUDIO_DELAY_DEFAULT;
        self.media.audio_delay.update(cx, |s, cx| {
            s.set_value(AUDIO_DELAY_DEFAULT, cx);
        });
        cx.notify();
    }

    pub(crate) fn sleep_timer_active(&self) -> bool {
        self.media.sleep.is_active_for(self.watch.screening_id)
    }

    pub(super) fn sync_sleep_timer_on_open(&mut self, cx: &mut Context<Self>) {
        if !self
            .media
            .sleep
            .refresh_remaining(self.watch.screening_id, Instant::now())
        {
            self.media
                .sleep_select
                .update(cx, |s, cx| s.set_by_value(OFF_VALUE, cx));
        }
    }

    pub(super) fn sleep_timer_remaining_label(&self) -> Option<String> {
        self.media
            .sleep
            .displayed_remaining(self.watch.screening_id)
            .map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_presets_and_parsing() {
        let items = select_items();
        let values: Vec<&str> = items.iter().map(|i| i.value.as_ref()).collect();
        assert_eq!(values, vec!["off", "15", "30", "45", "60", "90"]);
        for minutes in PRESETS_MINUTES {
            assert_eq!(parse_preset(&minutes.to_string()), Some(minutes));
        }
        for invalid in ["", "off", "0", "10", "20", "120", "-15", "abc"] {
            assert_eq!(parse_preset(invalid), None);
        }
    }

    #[test]
    fn remaining_formatting_covers_boundaries() {
        assert_eq!(format_remaining(Duration::ZERO), "Pausing shortly");
        assert_eq!(
            format_remaining(Duration::from_millis(250)),
            "Pauses in less than 1 min"
        );
        assert_eq!(
            format_remaining(Duration::from_secs(59)),
            "Pauses in less than 1 min"
        );
        assert_eq!(format_remaining(Duration::from_secs(60)), "Pauses in 1 min");
        assert_eq!(format_remaining(Duration::from_secs(61)), "Pauses in 2 min");
        assert_eq!(
            format_remaining(Duration::from_secs(14 * 60 + 1)),
            "Pauses in 15 min"
        );
        assert_eq!(
            format_remaining(Duration::from_secs(90 * 60)),
            "Pauses in 90 min"
        );
    }

    #[test]
    fn audio_delay_sanitizes_bounds_step_and_non_finite() {
        assert_eq!(sanitize_audio_delay(f64::NAN), 0.0);
        assert_eq!(sanitize_audio_delay(f64::INFINITY), 0.0);
        assert_eq!(sanitize_audio_delay(f64::NEG_INFINITY), 0.0);
        let zero = sanitize_audio_delay(-0.0);
        assert_eq!(zero, 0.0);
        assert!(zero.is_sign_positive());
        assert_eq!(sanitize_audio_delay(-2.5), -2.0);
        assert_eq!(sanitize_audio_delay(2.5), 2.0);
        assert_eq!(sanitize_audio_delay(0.05), 0.05);
        assert_eq!(sanitize_audio_delay(-0.05), -0.05);
        assert_eq!(sanitize_audio_delay(0.124), 0.1);
        assert_eq!(sanitize_audio_delay(0.126), 0.15);
        assert_eq!(sanitize_audio_delay(-1.98), -2.0);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn sleep_timer_arms_shows_remaining_on_reopen_cancels_and_guards_stale_screening(
        cx: &mut gpui::TestAppContext,
    ) {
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

        assert!(!view.read_with(cx, |v, _| v.sleep_timer_active()));
        assert!(cx.debug_bounds("sleep-timer-cancel").is_none());

        click(cx, "media-sleep-timer");
        click(cx, "select-item-1");
        assert!(view.read_with(cx, |v, _| v.sleep_timer_active()));
        assert_eq!(
            view.read_with(cx, |v, _| v.sleep_timer_remaining_label()),
            Some("Pauses in 15 min".into())
        );
        assert!(cx.debug_bounds("sleep-timer-remaining").is_some());
        assert!(cx.debug_bounds("sleep-timer-cancel").is_some());

        // Close, simulate 5 minutes passing, and reopen to confirm remaining updates on open.
        click(cx, "media-done");
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.media.sleep.rewind_deadline(Duration::from_secs(5 * 60));
                v.show_media_panel(w, cx);
            });
        });
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.sleep_timer_remaining_label()),
            Some("Pauses in 10 min".into())
        );
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Pauses in 10 min"));
        });

        // Cancel button clears the timer and resets the select to Off.
        click(cx, "sleep-timer-cancel");
        assert!(!view.read_with(cx, |v, _| v.sleep_timer_active()));
        assert!(cx.debug_bounds("sleep-timer-cancel").is_none());
        let selected = view.read_with(cx, |v, app| {
            v.media
                .sleep_select
                .read(app)
                .selected()
                .map(|item| item.value.to_string())
        });
        assert_eq!(selected.as_deref(), Some(OFF_VALUE));

        // Re-arm, advance screening_id, and confirm stale timer does not affect the new screening.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.arm_sleep_timer(15, cx);
                assert!(v.sleep_timer_active());
                v.watch.screening_id += 1;
                assert!(!v.sleep_timer_active());
            });
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_secs(15 * 60 + 1));
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.sleep_timer_active()));

        // Arm on current screening and confirm one-shot timer fires and clears itself.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.arm_sleep_timer(15, cx);
                assert!(v.sleep_timer_active());
            });
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_secs(15 * 60 + 1));
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.sleep_timer_active()));
        let selected = view.read_with(cx, |v, app| {
            v.media
                .sleep_select
                .read(app)
                .selected()
                .map(|item| item.value.to_string())
        });
        assert_eq!(selected.as_deref(), Some(OFF_VALUE));
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn audio_delay_slider_tracks_steps_and_resets_in_cancel_sleep_timer(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        draw(cx);
        cx.update(|w, app| view.update(app, |v, cx| v.show_media_panel(w, cx)));
        draw(cx);

        assert!(cx.debug_bounds("media-audio-delay").is_some());
        cx.update(|w, app| {
            let handle = view.read(app).media.audio_delay.focus_handle(app);
            w.focus(&handle, app);
        });
        draw(cx);
        cx.simulate_keystrokes("right");
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.media.audio_delay_seconds), 0.05);
        cx.simulate_keystrokes("home");
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.media.audio_delay_seconds), -2.0);
        cx.simulate_keystrokes("end");
        draw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.media.audio_delay_seconds), 2.0);
        assert_eq!(
            view.read_with(cx, |v, app| v.media.timing.read(app).value()),
            0.0
        );

        // Turning sleep timer off mid-session preserves audio delay; stop hook resets both.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.arm_sleep_timer(30, cx);
                v.clear_sleep_timer(cx);
                assert!(!v.sleep_timer_active());
                assert_eq!(v.media.audio_delay_seconds, 2.0);
                v.arm_sleep_timer(30, cx);
                v.cancel_sleep_timer(cx);
            });
        });
        draw(cx);
        assert!(!view.read_with(cx, |v, _| v.sleep_timer_active()));
        assert_eq!(view.read_with(cx, |v, _| v.media.audio_delay_seconds), 0.0);
        assert_eq!(
            view.read_with(cx, |v, app| v.media.audio_delay.read(app).value()),
            0.0
        );
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn playback_options_remain_scrollable_at_compact_480x270(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::tests::setup(cx);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, app| w.draw(app).clear(app));
        cx.simulate_resize(COMPACT_SIZE);
        draw(cx);
        cx.update(|w, app| {
            view.update(app, |v, cx| {
                v.arm_sleep_timer(45, cx);
                v.show_media_panel(w, cx);
            });
        });
        draw(cx);

        let panel = cx.debug_bounds("media-panel").expect("Missing media-panel");
        assert!(panel.size.width <= COMPACT_SIZE.width);
        assert!(panel.size.height <= COMPACT_SIZE.height);
        assert!(cx.debug_bounds("media-done").is_some());
        assert!(cx.debug_bounds("media-sleep-timer").is_some());
        assert!(cx.debug_bounds("sleep-timer-cancel").is_some());
    }
}
