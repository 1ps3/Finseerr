//! Only fetch external ratings for a settled selection, never for a whole grid.
use super::*;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Default, Clone, Copy)]
pub(crate) struct Scores {
    imdb: Option<f64>,
    rotten: Option<f64>,
}
impl Scores {
    pub(crate) fn parse(data: &serde_json::Value) -> Self {
        Self {
            imdb: data["imdb"]["criticsScore"]
                .as_f64()
                .filter(|s| (0.0..=10.).contains(s)),
            rotten: data["rt"]["criticsScore"]
                .as_f64()
                .filter(|s| (0.0..=100.).contains(s)),
        }
    }
    fn badge(self, rotten: bool, local: Option<&Movie>, tmdb: Option<f64>) -> Option<String> {
        let critics = || {
            self.rotten.map(tomatometer).or_else(|| {
                local
                    .and_then(|m| m.critic_score)
                    .map(|n| format!("{n:.0}%"))
            })
        };
        let audience = || {
            self.imdb
                .map(|n| format!("★ {n:.1}"))
                .or_else(|| local.and_then(Movie::score).map(|n| format!("★ {n:.1}")))
                .or_else(|| tmdb.map(|n| format!("★ {n:.1}")))
        };
        if rotten {
            critics().or_else(audience)
        } else {
            audience().or_else(critics)
        }
    }

    fn both(self, fallback: &str) -> String {
        if self.imdb.is_none() && self.rotten.is_none() {
            return fallback.to_string();
        }
        [
            self.imdb.map(|n| format!("★ {n:.1}")),
            self.rotten.map(tomatometer),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("   ·   ")
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    scope: Option<uuid::Uuid>,
    entries: VecDeque<(u64, Scores, Instant)>,
    pending: Option<(u64, gpui::Task<()>)>,
}
impl Cache {
    pub(crate) fn get(&self, id: Option<u64>) -> Scores {
        self.entries
            .iter()
            .find(|e| Some(e.0) == id)
            .map(|e| e.1)
            .unwrap_or_default()
    }
    pub(crate) fn details(&self, id: Option<u64>, fallback: &str) -> String {
        self.get(id).both(fallback)
    }
}

impl Session {
    pub(crate) fn refresh_ratings(&mut self, page: PageId, w: &Window, cx: &mut Context<Self>) {
        let connection = self.catalog.current();
        let scope = connection.map(|c| c.client.rating_scope);
        if scope != self.ratings.scope {
            self.ratings = Cache {
                scope,
                ..Default::default()
            };
        }
        let Some(connection) = connection else { return };
        let id = match page {
            PageId::Details => self.details.rating_id(),
            PageId::Discovery => self.discovery.rating_id(),
            PageId::Library if self.rail_presence.is_rendered(w) => self.library.rating_id(),
            _ => None,
        };
        let Some(id) = id.filter(|id| *id != 0) else {
            self.ratings.pending = None;
            return;
        };
        if self.ratings.pending.as_ref().is_some_and(|p| p.0 == id) {
            return;
        }
        self.ratings.pending = None;
        if self
            .ratings
            .entries
            .iter()
            .any(|entry| entry.0 == id && entry.2.elapsed() < Duration::from_secs(1800))
        {
            return;
        }
        let client = connection.client.clone();
        let worker = cx.background_executor().clone();
        let job = cx.spawn(async move |this, cx| {
            if page != PageId::Details {
                worker.timer(Duration::from_millis(350)).await;
            }
            let scores = worker.spawn(async move { client.ratings(id) }).await;
            let _ = this.update(cx, |v, cx| {
                if v.ratings.scope != scope {
                    return;
                }
                let entries = &mut v.ratings.entries;
                entries.retain(|entry| entry.0 != id);
                if entries.len() >= 128 {
                    entries.pop_front();
                }
                entries.push_back((id, scores.unwrap_or_default(), Instant::now()));
                cx.notify();
            });
        });
        self.ratings.pending = Some((id, job));
    }

    pub(crate) fn rating_badge_with(
        &self,
        rotten_tomatoes: bool,
        id: Option<u64>,
        local: Option<&Movie>,
        tmdb: Option<f64>,
    ) -> Option<String> {
        self.ratings.get(id).badge(rotten_tomatoes, local, tmdb)
    }

    pub(crate) fn rating_badge(
        &self,
        id: Option<u64>,
        local: Option<&Movie>,
        tmdb: Option<f64>,
    ) -> Option<String> {
        self.rating_badge_with(self.preferences.snapshot().rotten_tomatoes, id, local, tmdb)
    }
}
#[test]
fn combined_scores_use_the_current_seerr_account() {
    use serde_json::json;
    let (url, server) = crate::seerr::tests::mock(vec![
        (200, "", json!({"initialized":true})),
        (
            200,
            "Set-Cookie: connect.sid=rating-test; HttpOnly\r\n",
            json!({"id":5}),
        ),
        (200, "", json!({"id":5})),
        (
            200,
            "",
            json!({"rt":{"criticsScore":0},"imdb":{"criticsScore":8.1}}),
        ),
        (404, "", json!({})),
    ]);
    let client = crate::seerr::Seerr::login(&url, "test", "test", false).unwrap();
    let scores = client.ratings(99).unwrap();
    assert_eq!(scores.both(""), "★ 8.1   ·   ✹ 0%");
    assert!(client.ratings(98).is_none());
    let calls = server.join().unwrap();
    assert!(
        calls[3]
            .0
            .starts_with("GET /seerr/api/v1/movie/99/ratingscombined ")
    );
    assert!(calls[3].0.contains("connect.sid=rating-test"));
}
#[test]
fn compact_scores_preserve_scale_and_tomatometer_threshold() {
    assert_eq!(tomatometer(59.), "✹ 59%");
    assert_eq!(tomatometer(60.), "🍅 60%");
    let pair =
        Scores::parse(&serde_json::json!({"imdb":{"criticsScore":7.4},"rt":{"criticsScore":88}}));
    assert_eq!(pair.badge(false, None, None).unwrap(), "★ 7.4");
    assert_eq!(pair.badge(true, None, None).unwrap(), "🍅 88%");
    assert_eq!(pair.both(""), "★ 7.4   ·   🍅 88%");
    let invalid =
        Scores::parse(&serde_json::json!({"imdb":{"criticsScore":74},"rt":{"criticsScore":-1}}));
    assert_eq!(invalid.badge(false, None, Some(7.1)).unwrap(), "★ 7.1");
    assert_eq!(invalid.both("★ 7.1"), "★ 7.1");
}

/// Warm gold on dark artwork, darker ochre on light cards for legibility.
pub(crate) fn gold(light: bool) -> gpui::Hsla {
    gpui::rgb(if light { 0x815600 } else { 0xffd36b }).into()
}

fn tomatometer(score: f64) -> String {
    let icon = if score >= 60. { "🍅" } else { "✹" };
    format!("{icon} {score:.0}%")
}

pub(crate) fn highlighted(text: String, score_len: usize, light: bool) -> gpui::StyledText {
    let offset = text.len() - score_len;
    let mut spans = Vec::new();
    let mut start = offset;
    for part in text[offset..].split("   ·   ") {
        let color = if part.starts_with('✹') {
            gpui::rgb(if light { 0x27702d } else { 0x91da79 }).into()
        } else if part.starts_with('🍅') {
            gpui::rgb(if light { 0xb32824 } else { 0xff8982 }).into()
        } else {
            gold(light)
        };
        if !part.is_empty() {
            spans.push((
                start..start + part.len(),
                gpui::HighlightStyle {
                    color: Some(ink_here(color, InkFor::Words)),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
        }
        start += part.len() + "   ·   ".len();
    }
    gpui::StyledText::new(text).with_highlights(spans)
}

pub(crate) fn score_text(text: String, light: bool) -> gpui::StyledText {
    let len = text.len();
    highlighted(text, len, light)
}
