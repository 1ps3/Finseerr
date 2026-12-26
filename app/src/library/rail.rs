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

const MOVIE_TAG_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/film-strip.svg");
const TV_TAG_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/television-simple.svg");
const ACTOR_TAG_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/user.svg");

pub(crate) fn media_tag(tag: &'static str) -> Div {
    let icon = match tag {
        "MOVIE" => Some(MOVIE_TAG_ICON),
        "TV" => Some(TV_TAG_ICON),
        "ACTOR" => Some(ACTOR_TAG_ICON),
        _ => None,
    };
    if let Some(svg_bytes) = icon {
        return div()
            .size(px(24.))
            .rounded(px(6.))
            .bg(gpui::black().opacity(0.76))
            .border_1()
            .border_color(gpui::white().opacity(0.16))
            .flex()
            .items_center()
            .justify_center()
            .child(
                gpui::svg()
                    .data(svg_bytes)
                    .size(px(14.))
                    .text_color(gpui::white().opacity(0.94)),
            );
    }
    div()
        .rounded(px(6.))
        .px(px(6.))
        .py(px(2.))
        .bg(gpui::black().opacity(0.76))
        .border_1()
        .border_color(gpui::white().opacity(0.14))
        .text_color(gpui::white().opacity(0.92))
        .text_size(px(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .child(tag)
}

pub(crate) struct Preview<'a> {
    pub poster: Option<&'a Poster>,
    pub title: &'a str,
    pub date: &'a str,
    pub runtime: &'a str,
    pub media_tag: Option<&'static str>,
    pub score: Option<String>,
    pub status: Option<String>,
    pub action: HikButton,
    pub synopsis: &'a str,
    pub width: f32,
}

#[derive(IntoElement)]
struct RailCinemaCard {
    poster: Option<Poster>,
    title: String,
    subtitle: String,
    media_tag: Option<&'static str>,
    score: Option<String>,
    status: Option<String>,
    action: HikButton,
    width: f32,
    theme: HikTheme,
}

impl RenderOnce for RailCinemaCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let card_h = 128.;
        let has_poster = self.poster.is_some();
        let scale = window.scale_factor();
        let media = match &self.poster {
            Some(p) => {
                let dw = (self.width * scale).round().clamp(1., 2048.) as u32;
                let dh = (card_h * scale).round().clamp(1., 2048.) as u32;
                if let Some(scrimmed) =
                    artwork::rail_scrimmed_image(&p.image, dw, dh, 0.5, 0.3, window, cx)
                {
                    CardMedia::image(scrimmed)
                        .fit(gpui::ObjectFit::Cover)
                        .position(0.5, 0.5)
                        .height(px(card_h))
                        .inset(px(0.))
                        .radius(px(10.))
                        .fade(0.)
                        .blend_strength(0.)
                        .hover_zoom(artwork::POSTER_HOVER_SCALE)
                } else {
                    CardMedia::image(p.image.clone())
                        .fit(gpui::ObjectFit::Cover)
                        .position(0.5, 0.3)
                        .height(px(card_h))
                        .inset(px(0.))
                        .radius(px(10.))
                        .fade(0.)
                        .blend_strength(0.)
                        .hover_zoom(artwork::POSTER_HOVER_SCALE)
                }
            }
            None => CardMedia::element(
                div()
                    .size_full()
                    .rounded(px(10.))
                    .bg(self.theme.bg_well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(logo::mark(38.)),
            )
            .height(px(card_h))
            .inset(px(0.))
            .radius(px(10.))
            .fade(0.)
            .blend_strength(0.),
        };
        let title_color = if has_poster {
            gpui::white()
        } else {
            self.theme.text_primary
        };
        let subtitle_color = if has_poster {
            gpui::white().opacity(0.84)
        } else {
            self.theme.text_secondary
        };
        let mut card = HikInteractiveCard::new("rail-cinema-card", px(self.width))
            .height(px(card_h))
            .radius(px(10.))
            .border(false)
            .media(media)
            .tint(CardTint::Off)
            .aria_label(self.title.clone())
            .overlay(
                div()
                    .absolute()
                    .inset_0()
                    .px(px(10.))
                    .pb(px(9.))
                    .pt(px(34.))
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .w_full()
                                    .line_height(px(17.))
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(title_color)
                                    .line_clamp(2)
                                    .text_ellipsis()
                                    .child(self.title),
                            )
                            .when(!self.subtitle.is_empty(), |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .line_height(px(14.))
                                        .text_size(px(11.))
                                        .truncate()
                                        .text_color(subtitle_color)
                                        .child(self.subtitle),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(|| "rail-primary".into())
                            .child(self.action),
                    ),
            );
        if let Some(accent) = self.poster.as_ref().and_then(|p| p.accent) {
            card = card.glow_accent(accent);
        }
        if let Some(label) = self.score {
            card = card.top_left_badge(
                div()
                    .rounded_full()
                    .px(px(7.))
                    .py(px(2.))
                    .bg(gpui::black().opacity(0.78))
                    .border_1()
                    .border_color(gpui::white().opacity(0.14))
                    .text_color(crate::ratings::gold(false))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::ratings::score_text(label, false)),
            );
        }
        if let Some(status) = self.status.as_deref() {
            card = card.top_right_badge(crate::availability::badge(status));
        } else if let Some(tag) = self.media_tag {
            card = card.top_right_badge(media_tag(tag));
        }
        card
    }
}

impl Preview<'_> {
    pub(crate) fn render(self, t: &HikTheme) -> Div {
        let date = release_date(self.date);
        let subtitle = [date.as_str(), self.runtime]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let card = RailCinemaCard {
            poster: self.poster.cloned(),
            title: self.title.to_owned(),
            subtitle,
            media_tag: self.media_tag,
            score: self.score,
            status: self.status,
            action: self.action,
            width: self.width,
            theme: *t,
        };
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_color(t.text_primary)
            .child(card)
            .child(
                div()
                    .debug_selector(|| "rail-synopsis".into())
                    .w_full()
                    .h(px(60.))
                    .flex_none()
                    .line_height(px(20.))
                    .text_size(px(12.5))
                    .text_color(t.text_secondary)
                    .line_clamp(3)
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
