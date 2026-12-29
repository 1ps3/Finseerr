//! Device-local Watch Together preferences. Room commands always take precedence.
use super::*;
use hik_gpui::widgets::{HikStepper, StepperChanged, StepperState};

const LIMIT_MS: i32 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SyncPlaySettings {
    pub correction: bool,
    pub speed_to_sync: bool,
    pub speed_min_ms: i32,
    pub speed_max_ms: i32,
    pub speed_duration_ms: i32,
    pub skip_to_sync: bool,
    pub skip_min_ms: i32,
    pub extra_offset_ms: i32,
}

impl Default for SyncPlaySettings {
    fn default() -> Self {
        Self {
            correction: true,
            speed_to_sync: true,
            speed_min_ms: 60,
            speed_max_ms: 3000,
            speed_duration_ms: 1000,
            skip_to_sync: true,
            skip_min_ms: 400,
            extra_offset_ms: 0,
        }
    }
}

impl SyncPlaySettings {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        if !(0..self.speed_max_ms).contains(&self.speed_min_ms)
            || self.speed_max_ms > LIMIT_MS
            || !(1..=LIMIT_MS).contains(&self.speed_duration_ms)
            || !(0..=LIMIT_MS).contains(&self.skip_min_ms)
            || !(-LIMIT_MS..=LIMIT_MS).contains(&self.extra_offset_ms)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid SyncPlay timing",
            ));
        }
        Ok(())
    }
}

fn save(view: &mut Session, settings: SyncPlaySettings, cx: &mut Context<Session>) {
    view.edit_preferences(|p| p.syncplay = settings, cx);
    if let Some(room) = &mut view.watch_together.room {
        room.set_settings(view.preferences.snapshot().syncplay);
    }
    cx.notify();
}

pub(super) fn category(settings: SyncPlaySettings, cx: &mut Context<Session>) -> SettingsCategory {
    let toggle = |id: &'static str,
                  label: &'static str,
                  field: fn(&mut SyncPlaySettings) -> &mut bool,
                  cx: &mut Context<Session>| {
        let mut initial = settings;
        let control =
            cx.new(|cx| HikSwitch::new(id, label, SwitchState::new(*field(&mut initial)), cx));
        cx.subscribe(&control, move |view, _, change: &SwitchChanged, cx| {
            let mut prefs = view.preferences.snapshot().syncplay;
            *field(&mut prefs) = change.on;
            save(view, prefs, cx);
        })
        .detach();
        SettingsRow::new(id, label, move |_, _, cx| {
            SettingsControl::focusable(control.clone(), cx)
        })
    };
    let timing = |id: &'static str,
                  label: &'static str,
                  field: fn(&mut SyncPlaySettings) -> &mut i32,
                  min,
                  step,
                  cx: &mut Context<Session>| {
        let mut initial = settings;
        let state = StepperState::new(*field(&mut initial), min, LIMIT_MS, step);
        let control = cx.new(|cx| HikStepper::new(id, label, state, cx));
        cx.subscribe(
            &control,
            move |view, control, change: &StepperChanged, cx| {
                let mut prefs = view.preferences.snapshot().syncplay;
                let previous = *field(&mut prefs);
                *field(&mut prefs) = change.value;
                if prefs.validate().is_err() {
                    control.update(cx, |input, cx| input.set_value(previous, cx));
                    view.push_watch_together_toast(
                        "SpeedToSync minimum delay must be below its maximum.".into(),
                        ToastTone::Warn,
                        cx,
                    );
                    return;
                }
                save(view, prefs, cx);
            },
        )
        .detach();
        SettingsRow::new(id, label, move |_, _, cx| {
            SettingsControl::focusable(control.clone(), cx)
        })
    };
    SettingsCategory::new("syncplay", "SyncPlay")
        .row(toggle("sync-correction", "Sync correction", |s| &mut s.correction, cx)
            .initial_focus()
            .description("Keep this device in time with Watch Together. Turn off if playback stutters. Group controls still work."))
        .row(toggle("sync-speed", "Enable SpeedToSync", |s| &mut s.speed_to_sync, cx)
            .description("Temporarily adjust playback speed when sync correction is on."))
        .row(timing("sync-speed-min", "SpeedToSync minimum delay (ms)", |s| &mut s.speed_min_ms, 0, 10, cx)
            .description("Start adjusting speed when the gap reaches this value."))
        .row(timing("sync-speed-max", "SpeedToSync maximum delay (ms)", |s| &mut s.speed_max_ms, 1, 100, cx)
            .description("At this gap or above, use SkipToSync if enabled."))
        .row(timing("sync-speed-duration", "SpeedToSync duration (ms)", |s| &mut s.speed_duration_ms, 1, 100, cx)
            .description("How long each speed adjustment lasts."))
        .row(toggle("sync-skip", "Enable SkipToSync", |s| &mut s.skip_to_sync, cx)
            .description("Seek to the group position when sync correction is on and speed adjustment doesn’t apply."))
        .row(timing("sync-skip-min", "SkipToSync minimum delay (ms)", |s| &mut s.skip_min_ms, 0, 10, cx)
            .description("Only seek when the gap is at least this large."))
        .row(timing("sync-offset", "Extra time offset (ms)", |s| &mut s.extra_offset_ms, -LIMIT_MS, 10, cx)
            .description("Fine-tune this device’s clock. Positive values start playback earlier, negative values later."))
}

#[test]
fn syncplay_defaults_migrate_and_custom_timings_survive_restart() {
    let old: Choices = serde_json::from_str("{}").unwrap();
    assert_eq!(old.syncplay, SyncPlaySettings::default());
    assert!(
        serde_json::to_value(&old)
            .unwrap()
            .get("syncplay")
            .is_none()
    );
    let dir = tempfile::tempdir().unwrap();
    let settings = SyncPlaySettings {
        correction: false,
        speed_to_sync: false,
        speed_min_ms: 120,
        speed_max_ms: 1200,
        speed_duration_ms: 750,
        skip_to_sync: false,
        skip_min_ms: 500,
        extra_offset_ms: -85,
    };
    {
        let store = PreferenceStore::<Choices>::open(dir.path()).unwrap();
        store
            .save(Choices {
                syncplay: settings,
                ..old
            })
            .unwrap();
        store.flush().unwrap();
    }
    let store = PreferenceStore::<Choices>::open(dir.path()).unwrap();
    assert_eq!(store.snapshot().syncplay, settings);
    for invalid in [
        SyncPlaySettings {
            speed_duration_ms: 0,
            ..settings
        },
        SyncPlaySettings {
            speed_max_ms: 120,
            ..settings
        },
        SyncPlaySettings {
            skip_min_ms: -1,
            ..settings
        },
        SyncPlaySettings {
            extra_offset_ms: i32::MIN,
            ..settings
        },
    ] {
        assert!(
            store
                .save(Choices {
                    syncplay: invalid,
                    ..store.snapshot()
                })
                .is_err()
        );
        assert_eq!(store.snapshot().syncplay, settings);
    }
}
