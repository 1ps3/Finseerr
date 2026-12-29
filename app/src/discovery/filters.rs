use super::*;
use crate::seerr::discovery::Query;
use genre::{Choice, GENRES};

// Seerr's NetworkSlider uses TMDB network IDs and public artwork paths.
// A network identifies a show's original broadcaster, independent of region.
pub(super) const NETWORKS: &[(u32, &str, &str)] = &[
    (213, "Netflix", "/wwemzKWzjKYJFfCeiB57q3r4Bcm.png"),
    (2739, "Disney+", "/gJ8VX6JSu3ciXHuC2dDGAo2lvwM.png"),
    (1024, "Prime Video", "/ifhbNuuVnlwYy5oXA5VIb2YR8AZ.png"),
    (2552, "Apple TV+", "/4KAy34EHvRM25Ih8wb82AuGU7zJ.png"),
    (453, "Hulu", "/pqUTCleNUiTLAVlelGxUgWn1ELh.png"),
    (49, "HBO", "/tuomPhY2UtuPTqqFnKMVHvSb724.png"),
];

const MOVIE: [u32; 24] = [
    28, 12, 16, 35, 80, 99, 18, 10751, 14, 36, 27, 10402, 9648, 10749, 878, 53, 10752, 37, 10770,
    0, 0, 0, 0, 0,
];
const TV: [u32; 24] = [
    10759, 10759, 16, 35, 80, 99, 18, 10751, 10765, 0, 0, 0, 9648, 0, 10765, 0, 10768, 37, 0,
    10762, 10763, 10764, 10766, 10767,
];

#[derive(Default, Clone, PartialEq)]
pub(crate) struct Filters {
    pub genres: [Choice; 24],
    pub network: Option<u32>,
    pub kind: String,
    pub availability: String,
    pub sort: String,
    pub language: String,
    /// Exclusive minimum in hundredths of a point.
    pub rating: Option<u32>,
    pub from: u32,
    pub until: u32,
    pub min: u32,
    pub max: u32,
}
impl Filters {
    pub fn active(&self) -> bool {
        self != &Self::default()
    }
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        for (choice, prefix) in [
            (Choice::Must, "Must include "),
            (Choice::Can, "Match half of "),
            (Choice::Exclude, "Exclude "),
        ] {
            let names: Vec<_> = GENRES
                .iter()
                .zip(self.genres)
                .filter_map(|(&name, state)| (state == choice).then_some(name))
                .collect();
            if !names.is_empty() {
                let label = if choice == Choice::Can && names.len() == 1 {
                    "Include "
                } else {
                    prefix
                };
                parts.push(format!("{label}{}", names.join(", ")));
            }
        }
        for value in [&self.kind, &self.availability, &self.sort] {
            if let Some(label) = match value.as_str() {
                "movie" => Some("Movies"),
                "tv" => Some("TV shows"),
                "person" => Some("Actors"),
                "owned" => Some("In library"),
                "missing" => Some("Missing"),
                "requested" => Some("Requested"),
                "release_date.desc" => Some("Newest first"),
                "release_date.asc" => Some("Oldest first"),
                "vote_average.desc" => Some("Highest rated"),
                _ => None,
            } {
                parts.push(label.into());
            }
        }
        if let Some((_, name, _)) = NETWORKS.iter().find(|(id, _, _)| self.network == Some(*id)) {
            parts.push((*name).into());
        }
        if let Some(rating) = self.rating {
            parts.push(format!("Above {}", rating as f64 / 100.));
        }
        if !self.language.is_empty() {
            parts.push(self.language.to_uppercase());
        }
        for (min, max, unit) in [(self.from, self.until, ""), (self.min, self.max, " min")] {
            match (min, max) {
                (0, 0) => {}
                (0, end) => parts.push(format!("Up to {end}{unit}")),
                (start, 0) => parts.push(format!("{start}+{unit}")),
                (start, end) if start == end => parts.push(format!("{start}{unit}")),
                (start, end) => parts.push(format!("{start}–{end}{unit}")),
            }
        }
        parts.join("   ·   ")
    }
    pub fn matches_movie(&self, m: &Movie) -> bool {
        if !self.active() {
            return true;
        }
        let year = m.year.parse::<u32>().ok();
        if self.from > 0 && year.is_none_or(|y| y < self.from)
            || self.until > 0 && year.is_none_or(|y| y > self.until)
            || self
                .rating
                .is_some_and(|min| m.score().is_none_or(|s| s <= min as f64 / 100.))
            || self.min > 0 && m.duration < self.min as f64 * 60.
            || self.max > 0 && (m.duration <= 0. || m.duration > self.max as f64 * 60.)
        {
            return false;
        }
        let mut ids = Vec::new();
        for genre in &m.genres {
            let s = genre.trim();
            if s.eq_ignore_ascii_case("Science Fiction") || s.eq_ignore_ascii_case("Sci Fi") {
                ids.push(878);
                continue;
            }
            if s.eq_ignore_ascii_case("Sci-Fi & Fantasy") {
                ids.extend([878, 14]);
                continue;
            }
            if s.eq_ignore_ascii_case("Action & Adventure") {
                ids.extend([28, 12]);
                continue;
            }
            if s.eq_ignore_ascii_case("War & Politics") {
                ids.push(10752);
                continue;
            }
            if let Some(i) = GENRES.iter().position(|name| name.eq_ignore_ascii_case(s)) {
                ids.push(MOVIE[i]);
            }
        }
        self.matches_genres(&ids, false)
    }
    pub fn matches_genres(&self, ids: &[u32], tv: bool) -> bool {
        let mut optional = 0;
        let mut hits = 0;
        let map = if tv { TV } else { MOVIE };
        for (choice, id) in self.genres.iter().zip(map) {
            let hit = id != 0 && ids.contains(&id);
            match choice {
                Choice::Exclude if hit => return false,
                Choice::Must if !hit => return false,
                Choice::Can => {
                    optional += 1;
                    hits += usize::from(hit);
                }
                _ => {}
            }
        }
        hits * 2 >= optional
    }
    pub fn accepts(&self, item: &Item) -> bool {
        let c = &item.credit;
        let year = c.date.get(..4).and_then(|s| s.parse::<u32>().ok());
        if self.kind == "person" {
            return item.person;
        }
        !item.person
            && (self.kind.is_empty() || (self.kind == "tv") == c.tv)
            && (self.language.is_empty() || self.language == item.language)
            && (self
                .rating
                .is_none_or(|min| c.score.is_some_and(|score| score > min as f64 / 100.)))
            && (self.from == 0 || year.is_some_and(|y| y >= self.from))
            && (self.until == 0 || year.is_some_and(|y| y <= self.until))
            && self.matches_genres(&item.genres, c.tv)
    }
    pub fn query(&self, tv: bool, page: u32) -> Option<Query> {
        if (!tv && self.network.is_some()) || (!self.kind.is_empty() && (self.kind == "tv") != tv) {
            return None;
        }
        let mut required = Vec::new();
        let mut optional = Vec::new();
        for (&choice, id) in self.genres.iter().zip(if tv { TV } else { MOVIE }) {
            match choice {
                Choice::Must if id == 0 => return None,
                Choice::Must => required.push(id.to_string()),
                Choice::Can if id != 0 => optional.push(id.to_string()),
                _ => {}
            }
        }
        // Count choices before deduplication: TV combines Action and Adventure.
        let can = self.genres.iter().filter(|&&c| c == Choice::Can).count();
        if optional.len() * 2 < can {
            return None;
        }
        for list in [&mut required, &mut optional] {
            let mut seen = std::collections::HashSet::new();
            list.retain(|id| seen.insert(id.clone()));
        }
        let genre = if required.is_empty() {
            optional.join("|")
        } else {
            required.join(",")
        };
        Some(Query {
            page,
            network: self.network,
            genre,
            sort: self.sort.clone(),
            language: self.language.clone(),
            from: if self.from > 0 {
                format!("{}-01-01", self.from)
            } else {
                String::new()
            },
            until: if self.until > 0 {
                format!("{}-12-31", self.until)
            } else {
                String::new()
            },
            min_minutes: self.min,
            max_minutes: self.max,
            min_score: self.rating.unwrap_or_default() as f64 / 100.,
            ..Query::default()
        })
    }
}

pub(super) struct Controls {
    pub genres: [Choice; 24],
    pub network: Option<u32>,
    pub rating: crate::decimal_stepper::DecimalStepper,
    pub selectors: Vec<(&'static str, Entity<HikSelect>)>,
    pub bounds: Vec<(&'static str, Entity<HikTextInput>)>,
}
impl Controls {
    pub fn new(shell: &HikAppShell<Session>, cx: &mut Context<Session>) -> Self {
        let mut selectors = vec![];
        let mut add = |id: &'static str, title: &'static str, items: Vec<SelectItem>| {
            let entity = cx.new(|cx| {
                HikSelect::new(id, title, SelectState::new(items, 0), shell.overlays(), cx)
            });
            selectors.push((title, entity));
        };
        let options = |pairs: &[(&'static str, &'static str)]| {
            pairs.iter().map(|&(k, v)| SelectItem::new(k, v)).collect()
        };
        add(
            "discover-type",
            "Media",
            options(&[
                ("any", "Movies & TV"),
                ("movie", "Movies"),
                ("tv", "TV shows"),
                ("person", "Actors"),
            ]),
        );
        add(
            "discover-status",
            "Availability",
            options(&[
                ("any", "All titles"),
                ("owned", "In library"),
                ("missing", "Missing"),
                ("requested", "Requested"),
            ]),
        );
        add(
            "discover-sort",
            "Sort by",
            options(&[
                ("any", "Popularity"),
                ("vote_average.desc", "Highest rated"),
                ("release_date.desc", "Newest first"),
                ("release_date.asc", "Oldest first"),
            ]),
        );
        add(
            "discover-language",
            "Original language",
            options(&[
                ("any", "Any language"),
                ("en", "English"),
                ("ar", "Arabic"),
                ("zh", "Chinese"),
                ("da", "Danish"),
                ("nl", "Dutch"),
                ("fi", "Finnish"),
                ("fr", "French"),
                ("de", "German"),
                ("hi", "Hindi"),
                ("it", "Italian"),
                ("ja", "Japanese"),
                ("ko", "Korean"),
                ("no", "Norwegian"),
                ("pl", "Polish"),
                ("pt", "Portuguese"),
                ("ru", "Russian"),
                ("es", "Spanish"),
                ("sv", "Swedish"),
                ("th", "Thai"),
                ("tr", "Turkish"),
            ]),
        );
        let bounds = [
            ("from-year", "From year", "1900"),
            ("until-year", "To year", "2026"),
            ("min-runtime", "Min minutes", "0"),
            ("max-runtime", "Max minutes", "180"),
        ]
        .into_iter()
        .map(|(id, label, hint)| {
            (
                label,
                cx.new(|cx| HikTextInput::new(id, label, "", hint, cx)),
            )
        })
        .collect();
        Self {
            genres: [Choice::Off; 24],
            network: None,
            rating: crate::decimal_stepper::DecimalStepper::new(
                "discover-rating",
                "Rating above",
                1000,
                cx,
            ),
            selectors,
            bounds,
        }
    }
    pub fn read(&self, cx: &App) -> Result<Filters, String> {
        let value = |i: usize| {
            self.selectors[i]
                .1
                .read(cx)
                .selected()
                .map(|s| s.value.to_string())
                .filter(|s| s != "any")
                .unwrap_or_default()
        };
        let mut nums = [0; 4];
        for (i, (label, field)) in self.bounds.iter().enumerate() {
            let text = field.read(cx).text();
            if text.trim().is_empty() {
                continue;
            }
            nums[i] = text
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| {
                    if i < 2 {
                        (1800..=9999).contains(n)
                    } else {
                        *n <= 10000
                    }
                })
                .ok_or_else(|| format!("Enter a valid number for {label}."))?;
        }
        let [from, until, min, max] = nums;
        if (until != 0 && from > until) || (max != 0 && min > max) {
            return Err("Check the year and runtime ranges. The minimum must come first.".into());
        }
        Ok(Filters {
            genres: self.genres,
            network: self.network.filter(|_| value(0) == "tv"),
            kind: value(0),
            availability: value(1),
            sort: value(2),
            rating: self.rating.read(cx)?,
            language: value(3),
            from,
            until,
            min,
            max,
        })
    }
    pub(super) fn sync_scope(&mut self, filters: &Filters, cx: &mut Context<Session>) {
        self.network = filters.network;
        let kind = if filters.kind.is_empty() {
            "any"
        } else {
            &filters.kind
        };
        self.selectors[0]
            .1
            .update(cx, |s, cx| s.set_by_value(kind, cx));
        for ((_, input), year) in self.bounds.iter().zip([filters.from, filters.until]) {
            let text = if year == 0 {
                String::new()
            } else {
                year.to_string()
            };
            input.update(cx, |f, cx| f.set_text(text, cx));
        }
    }
    pub fn reset(&mut self, cx: &mut Context<Session>) {
        self.network = None;
        self.genres.fill(Choice::Off);
        self.rating.set("", cx);
        for (_, s) in &self.selectors {
            s.update(cx, |s, cx| s.set_by_value("any", cx));
        }
        for (_, f) in &self.bounds {
            f.update(cx, |f, cx| f.set_text("", cx));
        }
    }
}

impl Session {
    pub(super) fn set_genre(
        &mut self,
        index: usize,
        choice: Choice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let controls = if self.page == PageId::Library {
            &mut self.discovery.local_controls
        } else {
            &mut self.discovery.controls
        };
        controls.genres[index] = choice;
        self.schedule_filter_auto_apply(w, cx);
        cx.notify();
    }
    fn network_choices(&self, t: &HikTheme, cx: &Context<Self>) -> gpui::Div {
        let controls = &self.discovery.controls;
        let selected = controls.network.filter(|_| {
            controls.selectors[0]
                .1
                .read(cx)
                .selected()
                .is_some_and(|item| item.value == "tv")
        });
        let buttons = NETWORKS.iter().map(|&(id, name, path)| {
            let active = selected == Some(id);
            let logo = self.discovery.image(Some(Art::Network(
                path,
                gpui::Rgba::from(t.ctrl_text).into(),
            )));
            let button = HikButton::new(
                format!("network-{id}"),
                if logo.is_some() { " " } else { name },
            )
            .width(px(86.))
            .aria_label(name)
            .tooltip(HikTooltip::new(name))
            .aria_toggled(if active {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .when(active, |b| b.variant(ButtonVariant::Active))
            .on_click(cx.listener(move |v, _, w, cx| {
                let controls = &mut v.discovery.controls;
                controls.network = (!active).then_some(id);
                if !active {
                    controls.selectors[0]
                        .1
                        .update(cx, |s, cx| s.set_by_value("tv", cx));
                }
                v.schedule_filter_auto_apply(w, cx);
                cx.notify();
            }));
            div()
                .relative()
                .flex_none()
                .child(button)
                .when_some(logo, |el, image| {
                    let (width, height) = artwork::contained_size(
                        image.size(0),
                        53.,
                        if id == 2739 { 25. } else { 19. },
                    );
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(gpui::img(image).w(px(width)).h(px(height)))
                            .when(active, |frame| {
                                frame.child(
                                    div()
                                        .absolute()
                                        .bottom(px(2.))
                                        .w(px(24.))
                                        .h(px(2.))
                                        .rounded_full()
                                        .bg(t.slider_accent),
                                )
                            }),
                    )
                })
        });
        let current = NETWORKS
            .iter()
            .find(|(id, _, _)| selected == Some(*id))
            .map_or("Any", |(_, name, _)| *name);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.text_secondary)
                    .child(format!("Original TV network  ·  {current}")),
            )
            .child(Page::row().gap(px(7.)).children(buttons))
    }

    pub(crate) fn filters_panel(&self, t: &HikTheme, cx: &Context<Self>) -> gpui::Div {
        let local = self.page == PageId::Library;
        let time = !local && self.discovery.machine.active();
        let controls = if local {
            &self.discovery.local_controls
        } else {
            &self.discovery.controls
        };
        let mut fields = Page::row().items_start();
        for (label, control) in controls
            .selectors
            .iter()
            .filter(|_| !local)
            .filter(|(label, _)| !time || *label != "Media")
            .map(|(l, s)| (l, s.clone().into_any_element()))
            .chain(std::iter::once((
                &"Rating above",
                controls
                    .rating
                    .field("discover-rating", "rating", cx)
                    .into_any_element(),
            )))
            .chain(
                controls
                    .bounds
                    .iter()
                    .skip(if time { 2 } else { 0 })
                    .map(|(l, s)| (l, s.clone().into_any_element())),
            )
        {
            fields = fields.child(
                div()
                    .w(px(178.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child(*label),
                    )
                    .child(control),
            );
        }
        let reset = HikButton::new("reset-filters", "Reset")
            .small(true)
            .on_click(cx.listener(move |v, _, w, cx| {
                if local {
                    v.discovery.local_controls.reset(cx);
                } else {
                    v.discovery.controls.reset(cx);
                }
                v.schedule_filter_auto_apply(w, cx);
                cx.notify();
            }));
        let genres = GENRES
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                !(local || time) || MOVIE[*i] != 0 || controls.genres[*i] != Choice::Off
            })
            .map(|(i, _)| genre::button(i, controls.genres[i], t, cx));
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(13.))
            .p(px(16.))
            .child(
                Page::row()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child("Genres and filters"))
                    .child(reset),
            )
            .child(
                div()
                    .text_color(t.text_secondary)
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .child("Click once for Can have, twice for Must have. Right-click or Shift+Space to exclude. Filters apply 2s after your last click (or when you move off); press Enter to apply now."),
            )
            .child(Page::row().gap(px(7.)).children(genres))
            .child(hik_divider(t))
            .when(!local && !time, |el|el.child(self.network_choices(t,cx)))
            .child(fields)
            .when_some(
                self.error.as_ref().filter(|_| controls.read(cx).is_err()),
                |el, message| el.child(div().text_size(px(13.)).text_color(t.text_primary).child(message.clone())),
            )
            .when(!local, |el| {
                el.child(
                    Page::row().justify_end().child(
                        HikButton::new("apply-spin", "Spin with filters")
                            .variant(ButtonVariant::PrimaryCta)
                            .on_click(cx.listener(|v, _, w, cx| v.apply_from_menu(true, w, cx))),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skip_impossible_media_queries_but_keep_half_matches() {
        let mut f = Filters::default();
        f.genres[10] = Choice::Can;
        assert!(f.query(true, 1).is_none());
        assert_eq!(f.query(false, 1).unwrap().genre, "27");
        f.genres[0] = Choice::Can;
        assert_eq!(f.query(true, 1).unwrap().genre, "10759");
        f.genres[1] = Choice::Can;
        assert_eq!(f.query(true, 1).unwrap().genre, "10759");
    }

    #[test]
    fn all_required_half_optional_and_no_excluded_genres() {
        let mut f = Filters::default();
        assert!(f.matches_genres(&[], false));
        f.genres[10] = Choice::Can;
        assert!(!f.matches_genres(&[], false));
        assert!(f.matches_genres(&[27], false));
        f.genres[10] = Choice::Must;
        f.genres[3] = Choice::Can;
        f.genres[4] = Choice::Can;
        f.genres[6] = Choice::Can;
        f.genres[1] = Choice::Exclude;
        assert!(f.matches_genres(&[27, 35, 80], false));
        assert!(!f.matches_genres(&[27, 35], false));
        assert!(!f.matches_genres(&[35, 80, 18], false));
        assert!(!f.matches_genres(&[27, 35, 80, 12], false));
        f.genres[6] = Choice::Off;
        assert!(f.matches_genres(&[27, 35], false));
    }

    #[test]
    fn matches_movie_handles_tv_compound_genres() {
        let show = Movie::parse(
            &serde_json::json!({
                "Id": "tv-1",
                "Type": "Series",
                "Name": "Compound Show",
                "Genres": ["Sci-Fi & Fantasy", "Action & Adventure", "War & Politics"]
            }),
            "srv:user",
        )
        .unwrap();
        for genre in ["Action", "Adventure", "Fantasy", "Sci-Fi", "War"] {
            let idx = GENRES.iter().position(|&g| g == genre).unwrap();
            let mut f = Filters::default();
            f.genres[idx] = Choice::Must;
            assert!(f.matches_movie(&show), "expected {genre} to match");
        }
    }
}
