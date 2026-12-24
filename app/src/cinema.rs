//! Persist only presentation preferences. A screening snapshots these at Play.
use super::*;
use hik_gpui::settings::{SettingsCategory, SettingsControl, SettingsRow};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    pub enabled: bool,
    pub fullscreen: bool,
    pub region: String,
    pub count: usize,
    pub fade: bool,
    pub branding: bool,
    pub music: bool,
    pub ambience: bool,
    pub audience_during_movie: bool,
    pub breaks: bool,
    pub threshold: u32,
    pub fallback_percent: u8,
    pub warning: bool,
    pub minutes: u32,
    pub background: String,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: true,
            fullscreen: true,
            region: "AU".into(),
            count: 3,
            fade: false,
            branding: true,
            music: true,
            ambience: true,
            audience_during_movie: false,
            breaks: true,
            threshold: 120,
            fallback_percent: 50,
            warning: true,
            minutes: 0,
            background: "curtains".into(),
        }
    }
}
fn switch(
    id: &'static str,
    label: &'static str,
    opt: &Options,
    field: fn(&mut Options) -> &mut bool,
    cx: &mut Context<Session>,
) -> SettingsRow {
    let value = *field(&mut opt.clone());
    let toggle = cx.new(|cx| HikSwitch::new(id, label, SwitchState::new(value), cx));
    cx.subscribe(&toggle, move |v, _, e: &SwitchChanged, cx| {
        v.edit_preferences(|s| *field(&mut s.cinema) = e.on, cx);
        cx.notify()
    })
    .detach();
    SettingsRow::new(id, label, move |_, _, cx| {
        SettingsControl::focusable(toggle.clone(), cx)
    })
}
fn select(
    shell: &HikAppShell<Session>,
    id: &'static str,
    label: &'static str,
    choices: Vec<(&'static str, &'static str)>,
    current: &str,
    set: fn(&mut Options, &str),
    cx: &mut Context<Session>,
) -> SettingsRow {
    let index = choices.iter().position(|(v, _)| *v == current).unwrap_or(0);
    let items = choices
        .into_iter()
        .map(|(v, l)| SelectItem::new(v, l))
        .collect();
    let field = cx.new(|cx| {
        HikSelect::new(
            id,
            label,
            SelectState::new(items, index),
            shell.overlays(),
            cx,
        )
    });
    cx.subscribe(&field, move |v, _, e: &SelectChanged, cx| {
        v.edit_preferences(|s| set(&mut s.cinema, &e.0.value), cx);
        cx.notify()
    })
    .detach();
    SettingsRow::new(id, label, move |_, _, cx| {
        let f = field.clone();
        SettingsControl::custom([f.focus_handle(cx)], move |_, _| {
            div().w(px(192.)).max_w_full().child(f.clone())
        })
    })
}
pub fn settings(
    shell: &HikAppShell<Session>,
    o: &Options,
    cx: &mut Context<Session>,
) -> SettingsCategory {
    SettingsCategory::new("cinema", "Cinema Mode")
        .row(
            switch("cinema-mode", "Cinema Mode", o, |s| &mut s.enabled, cx)
                .initial_focus()
                .description(
                    "Offer a cinema screening when starting a movie. Resume skips the pre-show.",
                ),
        )
        .row(switch(
            "cinema-full",
            "Enter fullscreen",
            o,
            |s| &mut s.fullscreen,
            cx,
        ))
        .row(select(
            shell,
            "cinema-region",
            "Cinema region",
            vec![
                ("AU", "Australia"),
                ("NZ", "New Zealand"),
                ("US", "United States"),
                ("GB", "United Kingdom"),
                ("CA", "Canada"),
            ],
            &o.region,
            |s, v| s.region = v.into(),
            cx,
        ))
        .row(
            select(
                shell,
                "trailer-count",
                "Trailers",
                vec![
                    ("0", "None"),
                    ("1", "1"),
                    ("2", "2"),
                    ("3", "3"),
                    ("4", "4"),
                    ("5", "5"),
                    ("6", "6"),
                    ("7", "7"),
                    ("8", "8"),
                ],
                &o.count.to_string(),
                |s, v| s.count = v.parse().unwrap_or(3),
                cx,
            )
            .description("Checks Jellyfin first, then Vimeo, Apple TV and YouTube. Public services may receive a film title and year or video ID. Wikidata can match a TMDB ID to Apple TV."),
        )
        .row(
            select(
                shell,
                "reveal",
                "Introduction",
                vec![("curtain", "Velvet curtains"), ("fade", "Fade to black")],
                if o.fade { "fade" } else { "curtain" },
                |s, v| s.fade = v == "fade",
                cx,
            )
            .description("Fade to black is a silent two-second transition."),
        )
        .row(switch(
            "show-logo",
            "FinSeerr logo",
            o,
            |s| &mut s.branding,
            cx,
        ))
        .row(switch("music", "Orchestral music", o, |s| &mut s.music, cx))
        .row(switch(
            "ambience",
            "Theatre ambience",
            o,
            |s| &mut s.ambience,
            cx,
        ))
        .row(
            switch(
                "cinema-movie-ambience",
                "Audience sounds during movie",
                o,
                |s| &mut s.audience_during_movie,
                cx,
            )
            .description(
                "Play occasional subtle popcorn bags, sweet wrappers, coughs, and hushes in the theatre while a movie plays.",
            ),
        )
}
pub fn break_settings(
    shell: &HikAppShell<Session>,
    o: &Options,
    cx: &mut Context<Session>,
) -> SettingsCategory {
    let fallback_stepper = cx.new(|cx| {
        HikStepper::new(
            "break-fallback-pct",
            "Fallback time (%)",
            StepperState::new(i32::from(o.fallback_percent.clamp(10, 90)), 10, 90, 5),
            cx,
        )
    });
    cx.subscribe(&fallback_stepper, |v, _, e: &StepperChanged, cx| {
        let pct = e.value.clamp(10, 90) as u8;
        v.edit_preferences(|s| s.cinema.fallback_percent = pct, cx);
        cx.notify();
    })
    .detach();
    SettingsCategory::new("breaks", "Ice Cream Break")
        .row(
            switch("ice-cream", "Ice Cream Break", o, |s| &mut s.breaks, cx)
                .initial_focus()
                .description(
                    "Pause at a suitable Jellyfin chapter near halfway, or at the fallback percentage if no chapter fits.",
                ),
        )
        .row(select(
            shell,
            "break-min",
            "For movies longer than",
            vec![
                ("60", "1 hour"),
                ("90", "1 hour 30 min"),
                ("105", "1 hour 45 min"),
                ("120", "2 hours"),
                ("135", "2 hours 15 min"),
                ("150", "2 hours 30 min"),
                ("165", "2 hours 45 min"),
                ("180", "3 hours"),
                ("210", "3 hours 30 min"),
                ("240", "4 hours"),
            ],
            &o.threshold.to_string(),
            |s, v| s.threshold = v.parse().unwrap_or(120),
            cx,
        ))
        .row(
            SettingsRow::new("break-fallback-pct", "Fallback time (%)", move |_, _, cx| {
                SettingsControl::focusable(fallback_stepper.clone(), cx)
            })
            .description("Percentage of movie runtime used when no chapter is near halfway."),
        )
        .row(
            switch(
                "break-alert",
                "60-second warning",
                o,
                |s| &mut s.warning,
                cx,
            )
            .description("Show a countdown with the option to skip this break."),
        )
        .row(select(
            shell,
            "break-bg",
            "Background",
            vec![
                ("curtains", "Velvet curtains"),
                ("blur", "Blurred artwork"),
                ("black", "Black"),
            ],
            &o.background,
            |s, v| s.background = v.into(),
            cx,
        ))
        .row(select(
            shell,
            "return-time",
            "Resume",
            vec![
                ("0", "Manually"),
                ("1", "After 1 minute"),
                ("3", "After 3 minutes"),
                ("5", "After 5 minutes"),
                ("10", "After 10 minutes"),
                ("15", "After 15 minutes"),
                ("20", "After 20 minutes"),
                ("30", "After 30 minutes"),
            ],
            &o.minutes.to_string(),
            |s, v| s.minutes = v.parse().unwrap_or(0),
            cx,
        ))
}

pub fn intermission(
    chapters: &[(f64, String)],
    duration: f64,
    resume: f64,
    o: &Options,
) -> Option<f64> {
    if !o.breaks || !duration.is_finite() || duration <= f64::from(o.threshold) * 60. {
        return None;
    }
    let fallback = duration * (f64::from(o.fallback_percent.clamp(10, 90)) / 100.);
    let score = |(t, name): &(f64, String)| {
        let named = name.to_lowercase().contains("intermission");
        (if named { 0. } else { duration }) + (t - fallback).abs()
    };
    chapters
        .iter()
        .filter(|(t, _)| (*t - fallback).abs() <= duration * 0.15)
        .min_by(|a, b| score(a).total_cmp(&score(b)))
        .map(|(t, _)| *t)
        .or(Some(fallback))
        .filter(|t| *t > resume)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn breaks_follow_chapters_and_fallback_when_missing() {
        let o = Options {
            enabled: false,
            ..Default::default()
        };
        let marks = vec![
            (10., "Opening".into()),
            (4000., "Chapter".into()),
            (4300., "Intermission".into()),
        ];
        assert_eq!(intermission(&marks, 8000., 0., &o), Some(4300.));
        assert_eq!(intermission(&marks, 7200., 0., &o), None);
        assert_eq!(intermission(&marks, 8000., 4300., &o), None);
        // No suitable chapter falls back to configured fallback_percent (default 50%).
        assert_eq!(intermission(&marks[..1], 8000., 0., &o), Some(4000.));
        assert_eq!(intermission(&[], 8000., 0., &o), Some(4000.));
        assert_eq!(intermission(&[], 8000., 4500., &o), None);
        assert_eq!(intermission(&marks[..2], 8000., 0., &o), Some(4000.));
        let custom = Options {
            fallback_percent: 60,
            ..o
        };
        assert_eq!(intermission(&[], 8000., 0., &custom), Some(4800.));
    }
}
