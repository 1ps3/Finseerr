use super::*;
use gpui::Div;

fn release_date(value: &str) -> String {
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = value.split('-');
    let year = parts.next().unwrap_or_default();
    if year.len() != 4 || !year.bytes().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    if let (Some(month), Some(day)) = (parts.next(), parts.next())
        && let Ok(m @ 1..=12) = month.parse::<usize>()
        && let Ok(d @ 1..=31) = day.parse::<usize>()
    {
        return format!("{d} {} {year}", months[m - 1]);
    }
    year.to_owned()
}

#[test]
fn release_dates_have_a_compact_year_fallback() {
    assert_eq!(release_date("2026-12-09"), "9 Dec 2026");
    assert_eq!(release_date("2001"), "2001");
    assert_eq!(release_date(""), "");
}

pub(crate) struct Preview<'a> {
    pub poster: Option<&'a Poster>,
    pub title: &'a str,
    pub date: &'a str,
    pub runtime: &'a str,
    pub score: Option<String>,
    pub status: Option<String>,
    pub action: HikButton,
    pub synopsis: &'a str,
}

impl Preview<'_> {
    pub(crate) fn render(self, t: &HikTheme) -> Div {
        let date = release_date(self.date);
        let date = [date.as_str(), self.runtime]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let image = div()
            .w_full()
            .h(px(254.))
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(match self.poster {
                Some(p) => p.sidebar(t),
                None => div()
                    .w(px(166.))
                    .h(px(238.))
                    .rounded(px(12.))
                    .bg(t.bg_well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(logo::mark(46.)),
            })
            .child(
                div()
                    .absolute()
                    .bottom(px(16.))
                    .w(px(150.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().children(self.score.map(|label| {
                        div()
                            .rounded_full()
                            .px(px(9.))
                            .py(px(4.))
                            .bg(gpui::black().opacity(0.84))
                            .text_color(crate::ratings::gold(false))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::ratings::score_text(label, false))
                    })))
                    .children(self.status.as_deref().map(crate::availability::badge)),
            );
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_color(t.text_primary)
            .child(image)
            .child(
                div()
                    .w_full()
                    .h(px(46.))
                    .flex_none()
                    .line_height(px(23.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(self.title.to_owned()),
            )
            .child(
                div()
                    .w_full()
                    .h(px(18.))
                    .flex_none()
                    .line_height(px(18.))
                    .text_size(px(13.))
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(date),
            )
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .debug_selector(|| "rail-primary".into())
                    .child(self.action.full_width(true)),
            )
            .child(
                div()
                    .debug_selector(|| "rail-synopsis".into())
                    .w_full()
                    .h(px(80.))
                    .flex_none()
                    .line_height(px(20.))
                    .text_size(px(13.))
                    .text_color(t.text_secondary)
                    .line_clamp(4)
                    .text_ellipsis()
                    .child(
                        self.synopsis
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
            )
    }
}
