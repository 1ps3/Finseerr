//! Optional hundredths. An empty field removes the threshold, including for unrated titles.
use super::*;

pub(crate) struct DecimalStepper {
    input: Entity<HikTextInput>,
    minus_focus: FocusHandle,
    plus_focus: FocusHandle,
    max: u32,
}
fn parse(text: &str, max: u32) -> Result<Option<u32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let invalid = || {
        format!(
            "Enter a number from 0 to {} with up to two decimal places.",
            max / 100
        )
    };
    if whole.is_empty() && fraction.is_empty()
        || fraction.len() > 2
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    let hundredths = format!("{whole}{fraction:0<2}")
        .parse::<u32>()
        .map_err(|_| invalid())?;
    if hundredths > max {
        return Err(invalid());
    }
    Ok(Some(hundredths))
}

impl DecimalStepper {
    pub(crate) fn new(
        id: &'static str,
        label: &'static str,
        max: u32,
        cx: &mut Context<Session>,
    ) -> Self {
        Self {
            input: cx.new(|cx| HikTextInput::new(id, label, "", "Any", cx)),
            minus_focus: cx.focus_handle().tab_stop(true),
            plus_focus: cx.focus_handle().tab_stop(true),
            max,
        }
    }
    pub(crate) fn focus_stops(&self, cx: &App) -> [FocusHandle; 3] {
        [
            self.minus_focus.clone(),
            self.input.focus_handle(cx),
            self.plus_focus.clone(),
        ]
    }
    pub(crate) fn read(&self, cx: &App) -> Result<Option<u32>, String> {
        parse(self.input.read(cx).text(), self.max)
    }
    pub(crate) fn set(&self, text: &str, cx: &mut Context<Session>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }
    pub(crate) fn field(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &Context<Session>,
    ) -> gpui::Div {
        let max = self.max;
        let button = |up: bool| {
            let field = self.input.clone();
            let focus = if up {
                &self.plus_focus
            } else {
                &self.minus_focus
            };
            let (suffix, symbol, action) = if up {
                ("plus", "+", "Increase")
            } else {
                ("minus", "−", "Decrease")
            };
            HikButton::new(format!("{id}-{suffix}"), symbol)
                .aria_label(format!("{action} {label} by one"))
                .track_focus(focus)
                .on_click(cx.listener(move |_, _, _, cx| {
                    field.update(cx, |input, cx| {
                        let Ok(value) = parse(input.text(), max) else {
                            return;
                        };
                        let n = value.unwrap_or(0);
                        let next = if up {
                            n.saturating_add(100).min(max)
                        } else {
                            n.saturating_sub(100)
                        };
                        input.set_text((next as f64 / 100.).to_string(), cx);
                    });
                    cx.notify();
                }))
        };
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(button(false))
            .child(div().min_w_0().flex_1().child(self.input.clone()))
            .child(button(true))
    }
}

#[test]
fn decimal_thresholds_use_exact_hundredths() {
    for (text, expected) in [
        ("", None),
        ("0", Some(0)),
        ("6.2", Some(620)),
        ("6.25", Some(625)),
        (".02", Some(2)),
        ("10.00", Some(1000)),
    ] {
        assert_eq!(parse(text, 1000).unwrap(), expected);
    }
    for text in ["10.01", "6.205", "-1", "NaN", "1e1", "1..2", "."] {
        assert!(parse(text, 1000).is_err());
    }
}
