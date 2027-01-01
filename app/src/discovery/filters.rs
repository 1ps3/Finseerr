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

const MAX_JELLYFIN_YEAR_SPAN: u32 = 50;

/// All Jellyfin genre names that `Filters::matches_movie` maps to genre `index`.
/// Kept in sync with `Filters::matches_movie` so server-side `Genres` never drops matches.
fn jellyfin_genre_names(index: usize) -> &'static [&'static str] {
    match index {
        0 => &["Action", "Action & Adventure"],
        1 => &["Adventure", "Action & Adventure"],
        8 => &["Fantasy", "Sci-Fi & Fantasy"],
        14 => &["Science Fiction", "Sci-Fi", "Sci Fi", "Sci-Fi & Fantasy"],
        16 => &["War", "War & Politics"],
        _ => GENRES.get(index).map(std::slice::from_ref).unwrap_or(&[]),
    }
}

pub(super) fn tv_label(index: usize) -> &'static str {
    match index {
        0 => "Action & Adventure",
        8 => "Sci-Fi & Fantasy",
        16 => "War & Politics",
        _ => GENRES.get(index).copied().unwrap_or("Genre"),
    }
}

pub(super) fn tv_alias(index: usize) -> bool {
    matches!(index, 1 | 14)
}

pub(super) fn media_tag(index: usize) -> Option<&'static str> {
    match (
        MOVIE.get(index).copied().unwrap_or(0) != 0,
        TV.get(index).copied().unwrap_or(0) != 0,
    ) {
        (true, false) => Some("FILM"),
        (false, true) => Some("TV"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FilterChipKind {
    Genre(usize),
    Network,
    Kind,
    Availability,
    Sort,
    Language,
    Rating,
    Years,
    Runtime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FilterChip {
    pub kind: FilterChipKind,
    pub label: String,
    pub role: Choice,
}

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
            (Choice::Must, "Must have "),
            (Choice::Can, "Any of "),
            (Choice::Exclude, "Exclude "),
        ] {
            let names: Vec<_> = GENRES
                .iter()
                .enumerate()
                .filter_map(|(i, &name)| {
                    if self.genres[i] != choice {
                        return None;
                    }
                    if self.kind == "tv" {
                        if tv_alias(i) {
                            return None;
                        }
                        Some(tv_label(i))
                    } else {
                        Some(name)
                    }
                })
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

    pub(super) fn chips(&self) -> Vec<FilterChip> {
        let mut out = Vec::new();
        for role in [Choice::Must, Choice::Can, Choice::Exclude] {
            for (i, &name) in GENRES.iter().enumerate() {
                if self.genres[i] != role {
                    continue;
                }
                if self.kind == "tv" && tv_alias(i) {
                    continue;
                }
                let label = if self.kind == "tv" { tv_label(i) } else { name };
                out.push(FilterChip {
                    kind: FilterChipKind::Genre(i),
                    label: label.to_owned(),
                    role,
                });
            }
        }
        if let Some((_, name, _)) = NETWORKS.iter().find(|(id, _, _)| self.network == Some(*id)) {
            out.push(FilterChip {
                kind: FilterChipKind::Network,
                label: (*name).to_owned(),
                role: Choice::Off,
            });
        }
        for (kind, value) in [
            (FilterChipKind::Kind, &self.kind),
            (FilterChipKind::Availability, &self.availability),
            (FilterChipKind::Sort, &self.sort),
        ] {
            if let Some(label) = match value.as_str() {
                "movie" => Some("Movies"),
                "tv" => Some("TV shows"),
                "person" => Some("Actors"),
                "owned" => Some("In library"),
                "missing" => Some("Missing"),
                "requested" => Some("Requested"),
                "release_date.desc" => Some("Newest"),
                "release_date.asc" => Some("Oldest"),
                "vote_average.desc" => Some("Top rated"),
                _ => None,
            } {
                out.push(FilterChip {
                    kind,
                    label: label.to_owned(),
                    role: Choice::Off,
                });
            }
        }
        if let Some(rating) = self.rating {
            out.push(FilterChip {
                kind: FilterChipKind::Rating,
                label: format!("> {}", rating as f64 / 100.),
                role: Choice::Off,
            });
        }
        if !self.language.is_empty() {
            out.push(FilterChip {
                kind: FilterChipKind::Language,
                label: self.language.to_uppercase(),
                role: Choice::Off,
            });
        }
        for (kind, min, max, unit) in [
            (FilterChipKind::Years, self.from, self.until, ""),
            (FilterChipKind::Runtime, self.min, self.max, "m"),
        ] {
            let label = match (min, max) {
                (0, 0) => None,
                (0, end) => Some(format!("≤{end}{unit}")),
                (start, 0) => Some(format!("{start}+{unit}")),
                (start, end) if start == end => Some(format!("{start}{unit}")),
                (start, end) => Some(format!("{start}–{end}{unit}")),
            };
            if let Some(label) = label {
                out.push(FilterChip {
                    kind,
                    label,
                    role: Choice::Off,
                });
            }
        }
        out
    }

    pub(super) fn remove_chip(&mut self, chip: &FilterChipKind) {
        match *chip {
            FilterChipKind::Genre(i) => {
                if i < self.genres.len() {
                    self.genres[i] = Choice::Off;
                    if self.kind == "tv" {
                        if i == 0 {
                            self.genres[1] = Choice::Off;
                        } else if i == 8 {
                            self.genres[14] = Choice::Off;
                        }
                    }
                }
            }
            FilterChipKind::Network => self.network = None,
            FilterChipKind::Kind => {
                self.kind.clear();
                self.network = None;
            }
            FilterChipKind::Availability => self.availability.clear(),
            FilterChipKind::Sort => self.sort.clear(),
            FilterChipKind::Language => self.language.clear(),
            FilterChipKind::Rating => self.rating = None,
            FilterChipKind::Years => {
                self.from = 0;
                self.until = 0;
            }
            FilterChipKind::Runtime => {
                self.min = 0;
                self.max = 0;
            }
        }
    }

    pub(super) fn contradiction(&self, local: bool) -> Option<String> {
        if local {
            return None;
        }
        if self.kind == "tv" {
            let unsupported: Vec<_> = GENRES
                .iter()
                .enumerate()
                .filter_map(|(i, &name)| {
                    (self.genres[i] == Choice::Must && TV[i] == 0).then_some(name)
                })
                .collect();
            if !unsupported.is_empty() {
                return Some(format!(
                    "TMDB TV shows don’t use {} — switch to Movies or remove Must have.",
                    unsupported.join(", ")
                ));
            }
            for (a, b, combined) in [(0, 1, "Action & Adventure"), (8, 14, "Sci-Fi & Fantasy")] {
                let conflict = (self.genres[a] == Choice::Must
                    && self.genres[b] == Choice::Exclude)
                    || (self.genres[b] == Choice::Must && self.genres[a] == Choice::Exclude);
                if conflict {
                    return Some(format!(
                        "TMDB combines {combined} on TV, so one can’t be required while the other is excluded."
                    ));
                }
            }
        } else if self.kind == "movie" {
            let unsupported: Vec<_> = GENRES
                .iter()
                .enumerate()
                .filter_map(|(i, &name)| {
                    (self.genres[i] == Choice::Must && MOVIE[i] == 0).then_some(name)
                })
                .collect();
            if !unsupported.is_empty() {
                return Some(format!(
                    "{} only applies to TV shows — switch to TV or remove Must have.",
                    unsupported.join(", ")
                ));
            }
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn require_genre(&mut self, index: usize) {
        self.genres[index] = Choice::Must;
    }

    /// Builds a conservative Jellyfin `GET /Items` filter guaranteed to be a
    /// superset of `Filters::matches_movie`. Client-side `matches_movie` still
    /// enforces multi-Must, Exclude, runtime bounds, and strict `>` rating.
    pub fn jellyfin_filter(&self) -> crate::jellyfin::LibraryFilter {
        let mut genres = Vec::new();
        let mut push_genre = |index: usize| {
            for &name in jellyfin_genre_names(index) {
                if !genres.iter().any(|g: &String| g == name) {
                    genres.push(name.to_owned());
                }
            }
        };
        // Every matching item must satisfy every `Choice::Must` genre. Jellyfin's
        // `Genres` param uses OR semantics, so forwarding one required genre (with
        // all aliases recognized by `matches_movie`) narrows server results strictly
        // more than unioning multiple Must genres; multi-Must, Can, and Exclude
        // combinations are refined client-side.
        if let Some(must_idx) = self.genres.iter().position(|&c| c == Choice::Must) {
            push_genre(must_idx);
        } else {
            // Without a Must genre, every match must hit at least one `Choice::Can`
            // genre. Exclude-only filters omit `Genres` so nothing is dropped.
            for (i, &choice) in self.genres.iter().enumerate() {
                if choice == Choice::Can {
                    push_genre(i);
                }
            }
        }

        let years = if self.from > 0
            && self.until > 0
            && self.from <= self.until
            && self.until - self.from < MAX_JELLYFIN_YEAR_SPAN
        {
            (self.from..=self.until).collect()
        } else {
            Vec::new()
        };

        crate::jellyfin::LibraryFilter {
            genres,
            years,
            min_rating_hundredths: self.rating,
        }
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
        let mut present = [false; 24];
        for genre in &m.genres {
            let s = genre.trim();
            if s.eq_ignore_ascii_case("Science Fiction") || s.eq_ignore_ascii_case("Sci Fi") {
                present[14] = true;
                continue;
            }
            if s.eq_ignore_ascii_case("Sci-Fi & Fantasy") {
                present[14] = true;
                present[8] = true;
                continue;
            }
            if s.eq_ignore_ascii_case("Action & Adventure") {
                present[0] = true;
                present[1] = true;
                continue;
            }
            if s.eq_ignore_ascii_case("War & Politics") {
                present[16] = true;
                continue;
            }
            if let Some(i) = GENRES.iter().position(|name| name.eq_ignore_ascii_case(s)) {
                present[i] = true;
            }
        }
        let mut any_selected = false;
        let mut any_hit = false;
        for (choice, hit) in self.genres.iter().zip(present) {
            match choice {
                Choice::Exclude if hit => return false,
                Choice::Must if !hit => return false,
                Choice::Can => {
                    any_selected = true;
                    any_hit |= hit;
                }
                _ => {}
            }
        }
        !any_selected || any_hit
    }
    pub fn matches_genres(&self, ids: &[u32], tv: bool) -> bool {
        let mut any_selected = false;
        let mut any_hit = false;
        let map = if tv { TV } else { MOVIE };
        for (choice, id) in self.genres.iter().zip(map) {
            let hit = id != 0 && ids.contains(&id);
            match choice {
                Choice::Exclude if hit => return false,
                Choice::Must if !hit => return false,
                Choice::Can => {
                    any_selected = true;
                    any_hit |= hit;
                }
                _ => {}
            }
        }
        !any_selected || any_hit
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
    pub fn queries(&self, tv: bool, page: u32) -> Vec<Query> {
        if (!tv && self.network.is_some()) || (!self.kind.is_empty() && (self.kind == "tv") != tv) {
            return Vec::new();
        }
        let mut required = Vec::new();
        let mut optional = Vec::new();
        let mut excluded = Vec::new();
        let mut any_selected = false;
        for (&choice, id) in self.genres.iter().zip(if tv { TV } else { MOVIE }) {
            match choice {
                Choice::Must if id == 0 => return Vec::new(),
                Choice::Must => required.push(id),
                Choice::Can => {
                    any_selected = true;
                    if id != 0 {
                        optional.push(id);
                    }
                }
                Choice::Exclude if id != 0 => excluded.push(id),
                _ => {}
            }
        }
        if required.iter().any(|id| excluded.contains(id)) {
            return Vec::new();
        }
        let mut seen = std::collections::HashSet::new();
        required.retain(|id| seen.insert(*id));
        seen.clear();
        optional.retain(|id| !excluded.contains(id) && seen.insert(*id));
        if any_selected && optional.is_empty() {
            return Vec::new();
        }
        // If an optional genre shares the same TMDB ID as a required genre (e.g. TV Action & Adventure),
        // any match of `required` already satisfies the optional group.
        let satisfied_by_required = optional.iter().any(|id| required.contains(id));
        if satisfied_by_required {
            optional.clear();
        }
        let build = |genre: String| Query {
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
        };
        let to_csv = |ids: &[u32]| ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        if required.is_empty() {
            let genre = optional
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join("|");
            vec![build(genre)]
        } else if optional.is_empty() {
            vec![build(to_csv(&required))]
        } else if optional.len() <= 3 {
            // Exact distributed queries: A AND (B OR C) = (A AND B) OR (A AND C).
            optional
                .into_iter()
                .map(|opt| {
                    let mut ids = required.clone();
                    ids.push(opt);
                    build(to_csv(&ids))
                })
                .collect()
        } else {
            // Larger mixed sets query the required superset and filter Any-of locally.
            vec![build(to_csv(&required))]
        }
    }

    #[cfg(test)]
    pub fn query(&self, tv: bool, page: u32) -> Option<Query> {
        self.queries(tv, page).into_iter().next()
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
    pub(super) fn sync_from(&mut self, filters: &Filters, cx: &mut Context<Session>) {
        self.genres = filters.genres;
        self.network = filters.network;
        let rating = filters
            .rating
            .map(|r| (r as f64 / 100.).to_string())
            .unwrap_or_default();
        self.rating.set(&rating, cx);
        for ((_, selector), value) in self.selectors.iter().zip([
            &filters.kind,
            &filters.availability,
            &filters.sort,
            &filters.language,
        ]) {
            let val = if value.is_empty() { "any" } else { value };
            selector.update(cx, |s, cx| s.set_by_value(val, cx));
        }
        for ((_, input), num) in
            self.bounds
                .iter()
                .zip([filters.from, filters.until, filters.min, filters.max])
        {
            let text = if num == 0 {
                String::new()
            } else {
                num.to_string()
            };
            input.update(cx, |f, cx| f.set_text(text, cx));
        }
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
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.page == PageId::Library;
        let tv_only = !local
            && self.discovery.controls.selectors[0]
                .1
                .read(cx)
                .selected()
                .is_some_and(|item| item.value == "tv");
        let controls = if local {
            &mut self.discovery.local_controls
        } else {
            &mut self.discovery.controls
        };
        controls.genres[index] = choice;
        if tv_only {
            if index == 0 {
                controls.genres[1] = Choice::Off;
            } else if index == 8 {
                controls.genres[14] = Choice::Off;
            }
        }
        self.error = None;
        cx.notify();
    }
    fn network_choices(&self, t: &HikTheme, cx: &Context<Self>) -> gpui::Div {
        let controls = &self.discovery.controls;
        let menu = &self.discovery.menu;
        let selected = controls.network.filter(|_| {
            controls.selectors[0]
                .1
                .read(cx)
                .selected()
                .is_some_and(|item| item.value == "tv")
        });
        let buttons = NETWORKS.iter().enumerate().map(|(idx, &(id, name, path))| {
            let active = selected == Some(id);
            let logo = self.discovery.image(Some(Art::Network(
                path,
                gpui::Rgba::from(t.ctrl_text).into(),
            )));
            let button = HikButton::new(
                format!("network-{id}"),
                if logo.is_some() { " " } else { name },
            )
            .full_width(true)
            .aria_label(name)
            .tooltip(HikTooltip::new(name))
            .track_focus(&menu.network_focus[idx])
            .aria_toggled(if active {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .when(active, |b| b.variant(ButtonVariant::Active))
            .on_click(cx.listener(move |v, _, _, cx| {
                let controls = &mut v.discovery.controls;
                controls.network = (!active).then_some(id);
                if !active {
                    controls.selectors[0]
                        .1
                        .update(cx, |s, cx| s.set_by_value("tv", cx));
                    v.discovery.menu.sync_media_control("tv", cx);
                }
                v.error = None;
                cx.notify();
            }));
            div()
                .relative()
                .flex_1()
                .min_w(px(76.))
                .child(button)
                .when_some(logo, |el, image| {
                    let (max_w, max_h) = match id {
                        213 => (48., 13.5),  // Netflix
                        2739 => (50., 17.0), // Disney+ (tall arc)
                        1024 => (52., 16.0), // Prime Video
                        2552 => (46., 15.0), // Apple TV+
                        453 => (42., 13.0),  // Hulu
                        49 => (42., 13.0),   // HBO
                        _ => (46., 14.0),
                    };
                    let (width, height) = artwork::contained_size(image.size(0), max_w, max_h);
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .overflow_hidden()
                            .rounded(px(8.))
                            .px(px(8.))
                            .py(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                gpui::img(image)
                                    .w(px(width))
                                    .h(px(height))
                                    .opacity(if active { 1.0 } else { 0.86 }),
                            )
                            .when(active, |frame| {
                                frame.child(
                                    div()
                                        .absolute()
                                        .bottom(px(2.))
                                        .w(px(22.))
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
            .gap(px(7.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.text_secondary)
                    .child(format!("Original TV network  ·  {current}")),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(buttons),
            )
    }

    pub(super) fn filters_modal_sections(
        &self,
        local: bool,
        time: bool,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> (gpui::Div, gpui::Div, Vec<FocusHandle>) {
        let menu = &self.discovery.menu;
        let controls = if local {
            &self.discovery.local_controls
        } else {
            &self.discovery.controls
        };
        let mut stops = Vec::new();
        let selected_media = if local {
            match self.library.kind_filter.read(cx).selected() {
                "movies" => "movie",
                "tv" => "tv",
                _ => "any",
            }
        } else if time {
            "movie"
        } else {
            controls.selectors[0]
                .1
                .read(cx)
                .selected()
                .map_or("any", |item| match item.value.as_ref() {
                    "movie" => "movie",
                    "tv" => "tv",
                    "person" => "person",
                    _ => "any",
                })
        };
        let is_actors = !local && !time && selected_media == "person";
        let active_mode = menu.active_genre_mode(cx);

        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(11.))
            .px(px(18.))
            .py(px(13.));

        if !local && !time {
            stops.extend(menu.media_control.read(cx).focus_handles().iter().cloned());
            body = body.child(
                Page::row()
                    .justify_between()
                    .child(hik_eyebrow("SCOPE", t))
                    .child(menu.media_control.clone()),
            );
        }

        if is_actors {
            body = body.child(
                div()
                    .w_full()
                    .rounded(px(10.))
                    .bg(t.bg_well)
                    .border_1()
                    .border_color(t.border_subtle)
                    .px(px(14.))
                    .py(px(12.))
                    .text_size(px(12.5))
                    .text_color(t.text_secondary)
                    .child("Actor mode searches people by name in the Search bar. Choose Movies, TV shows, or Movies & TV to filter titles."),
            );
        } else {
            stops.extend(menu.mode_control.read(cx).focus_handles().iter().cloned());
            let genre_indices: Vec<usize> = (0..GENRES.len())
                .filter(|&i| {
                    if controls.genres[i] != Choice::Off {
                        return !(selected_media == "tv" && !local && tv_alias(i));
                    }
                    if time || selected_media == "movie" {
                        MOVIE[i] != 0
                    } else if !local && selected_media == "tv" {
                        TV[i] != 0 && !tv_alias(i)
                    } else {
                        true
                    }
                })
                .collect();
            for &i in &genre_indices {
                stops.push(menu.genre_focus[i].clone());
            }
            let genres = genre_indices.into_iter().map(|i| {
                let display_label = (!local && selected_media == "tv").then(|| tv_label(i));
                let tag = (!local && selected_media == "any")
                    .then(|| media_tag(i))
                    .flatten();
                genre::button(
                    i,
                    controls.genres[i],
                    active_mode,
                    display_label,
                    tag,
                    Some(menu.genre_focus[i].clone()),
                    t,
                    cx,
                )
            });

            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(
                        Page::row()
                            .justify_between()
                            .child(hik_eyebrow("GENRES", t))
                            .child(menu.mode_control.clone()),
                    )
                    .child(Page::row().gap(px(7.)).children(genres)),
            );

            let draft = controls.read(cx);
            let (summary_text, warn_text) = match &draft {
                Ok(f) => {
                    let summary = if f.active() {
                        f.summary()
                    } else {
                        "No filters active — showing all titles.".into()
                    };
                    (summary, f.contradiction(local))
                }
                Err(err) => (
                    "Check the number fields below before applying.".into(),
                    Some(err.clone()),
                ),
            };
            body = body.child(
                div()
                    .w_full()
                    .rounded(px(10.))
                    .bg(t.bg_well)
                    .border_1()
                    .border_color(if warn_text.is_some() {
                        t.accent_warn
                    } else {
                        t.border_subtle
                    })
                    .px(px(12.))
                    .py(px(9.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(t.text_primary)
                            .child(summary_text),
                    )
                    .when_some(warn_text, |el, warn| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(t.accent_warn)
                                .child(warn),
                        )
                    }),
            );

            let mut fields = Page::row().gap(px(12.)).items_start();
            for (label, selector) in controls.selectors.iter().skip(1).filter(|_| !local) {
                stops.push(selector.focus_handle(cx));
                fields = fields.child(
                    div()
                        .w(px(204.))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.text_secondary)
                                .child(*label),
                        )
                        .child(selector.clone()),
                );
            }
            stops.extend(controls.rating.focus_stops(cx));
            fields = fields.child(
                div()
                    .w(px(204.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child("Rating above"),
                    )
                    .child(controls.rating.field("discover-rating", "rating", cx)),
            );
            if !time {
                stops.push(controls.bounds[0].1.focus_handle(cx));
                stops.push(controls.bounds[1].1.focus_handle(cx));
                fields = fields.child(
                    div()
                        .w(px(204.))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.text_secondary)
                                .child("Release years"),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(div().flex_1().min_w_0().child(controls.bounds[0].1.clone()))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.text_secondary)
                                        .child("–"),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(controls.bounds[1].1.clone()),
                                ),
                        ),
                );
            }
            stops.push(controls.bounds[2].1.focus_handle(cx));
            stops.push(controls.bounds[3].1.focus_handle(cx));
            fields = fields.child(
                div()
                    .w(px(204.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child("Runtime (min)"),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().child(controls.bounds[2].1.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.text_secondary)
                                    .child("–"),
                            )
                            .child(div().flex_1().min_w_0().child(controls.bounds[3].1.clone())),
                    ),
            );
            body = body.child(hik_divider(t)).child(fields);

            if !local && !time && selected_media != "movie" {
                stops.extend(menu.network_focus.iter().cloned());
                body = body.child(self.network_choices(t, cx));
            }
        }

        if let Some(message) = self.error.as_ref() {
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.accent_danger)
                    .child(message.clone()),
            );
        }

        stops.push(menu.reset_focus.clone());
        stops.push(menu.cancel_focus.clone());
        if !local && !is_actors {
            stops.push(menu.spin_focus.clone());
        }
        stops.push(menu.apply_focus.clone());

        let reset = HikButton::new("reset-filters", "Reset")
            .track_focus(&menu.reset_focus)
            .on_click(cx.listener(move |v, _, _, cx| {
                if local {
                    v.discovery.local_controls.reset(cx);
                } else {
                    v.discovery.controls.reset(cx);
                    v.discovery.menu.sync_media_control("any", cx);
                }
                v.error = None;
                cx.notify();
            }));
        let cancel = HikButton::new("cancel-filters", "Cancel")
            .track_focus(&menu.cancel_focus)
            .on_click(cx.listener(|v, _, w, cx| v.dismiss_filter_modal(false, w, cx)));
        let apply = HikButton::new("apply-filters", "Apply filters")
            .variant(ButtonVariant::PrimaryCta)
            .track_focus(&menu.apply_focus)
            .on_click(cx.listener(|v, _, w, cx| v.apply_from_menu(false, w, cx)));
        let mut right_actions = div().flex().items_center().gap(px(8.)).child(cancel);
        if !local && !is_actors {
            right_actions = right_actions.child(
                HikButton::new("apply-spin", "Spin with filters")
                    .track_focus(&menu.spin_focus)
                    .on_click(cx.listener(|v, _, w, cx| v.apply_from_menu(true, w, cx))),
            );
        }
        right_actions = right_actions.child(apply);

        let footer = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(reset)
            .child(right_actions);

        (body, footer, stops)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skip_impossible_media_queries_and_plan_mixed_groups() {
        let mut f = Filters::default();
        f.genres[10] = Choice::Can;
        assert!(f.query(true, 1).is_none());
        assert_eq!(f.query(false, 1).unwrap().genre, "27");
        f.genres[0] = Choice::Can;
        assert_eq!(f.query(true, 1).unwrap().genre, "10759");
        f.genres[1] = Choice::Can;
        assert_eq!(f.query(true, 1).unwrap().genre, "10759");

        // Must + 1 Any => single exact comma query.
        let mut exact = Filters::default();
        exact.genres[0] = Choice::Must; // Action
        exact.genres[6] = Choice::Can; // Drama
        let q: Vec<_> = exact
            .queries(false, 1)
            .into_iter()
            .map(|q| q.genre)
            .collect();
        assert_eq!(q, vec!["28,18"]);

        // Must + 2 Any => exact distributed queries.
        exact.genres[13] = Choice::Can; // Romance
        let q: Vec<_> = exact
            .queries(false, 1)
            .into_iter()
            .map(|q| q.genre)
            .collect();
        assert_eq!(q, vec!["28,18", "28,10749"]);
        // On TV, Romance isn't mapped, so only Action&Adventure + Drama runs.
        let tv_q: Vec<_> = exact
            .queries(true, 1)
            .into_iter()
            .map(|q| q.genre)
            .collect();
        assert_eq!(tv_q, vec!["10759,18"]);

        // Must + 5 Any => superset query on required genres so we don't fan out 5+ calls.
        for i in [7, 12, 18] {
            exact.genres[i] = Choice::Can;
        }
        let q: Vec<_> = exact
            .queries(false, 1)
            .into_iter()
            .map(|q| q.genre)
            .collect();
        assert_eq!(q, vec!["28"]);
    }

    #[test]
    fn all_required_any_optional_and_no_excluded_genres() {
        let mut f = Filters::default();
        assert!(f.matches_genres(&[], false));
        f.genres[0] = Choice::Must; // Action
        for i in [6, 7, 12, 13, 18] {
            f.genres[i] = Choice::Can; // Drama, Family, Mystery, Romance, TV Movie
        }
        f.genres[10] = Choice::Exclude; // Horror
        // Action alone lacks an Any-of genre.
        assert!(!f.matches_genres(&[28], false));
        // Action + any single Any-of genre qualifies!
        assert!(f.matches_genres(&[28, 18], false));
        assert!(f.matches_genres(&[28, 10749], false));
        assert!(f.matches_genres(&[28, 10751, 9648], false));
        // Missing required Action fails even with multiple Any-of hits.
        assert!(!f.matches_genres(&[18, 10751, 10749], false));
        // Excluded Horror rejects even when Action + Drama match.
        assert!(!f.matches_genres(&[28, 18, 27], false));
        // On TV, Action & Adventure + Drama matches even though Romance/TV Movie have no TV ID.
        assert!(f.matches_genres(&[10759, 18], true));
        assert!(!f.matches_genres(&[10759], true));
    }

    #[test]
    fn matches_movie_handles_tv_compound_and_tv_only_genres() {
        let show = Movie::parse(
            &serde_json::json!({
                "Id": "tv-1",
                "Type": "Series",
                "Name": "Compound Show",
                "Genres": ["Sci-Fi & Fantasy", "Action & Adventure", "War & Politics", "Kids", "Reality"]
            }),
            "srv:user",
        )
        .unwrap();
        for genre in [
            "Action",
            "Adventure",
            "Fantasy",
            "Sci-Fi",
            "War",
            "Kids",
            "Reality",
        ] {
            let idx = GENRES.iter().position(|&g| g == genre).unwrap();
            let mut f = Filters::default();
            f.genres[idx] = Choice::Must;
            assert!(f.matches_movie(&show), "expected {genre} to match");
        }
    }

    #[test]
    fn jellyfin_filter_forwards_supported_genres_years_and_rating_conservatively() {
        // Default / runtime-only filter emits no server-side query params.
        let runtime_only = Filters {
            min: 90,
            max: 120,
            ..Default::default()
        };
        assert!(runtime_only.jellyfin_filter().query_params().is_empty());

        // Single Must genre expands aliases (e.g. Sci-Fi -> Science Fiction | Sci-Fi | Sci Fi | Sci-Fi & Fantasy).
        let mut sci_fi = Filters::default();
        sci_fi.genres[14] = Choice::Must;
        let jf = sci_fi.jellyfin_filter();
        assert_eq!(
            jf.genres,
            vec!["Science Fiction", "Sci-Fi", "Sci Fi", "Sci-Fi & Fantasy"]
        );

        // Multi-Must forwards ONE required genre (strict superset, smaller than OR-ing both).
        let mut multi_must = Filters::default();
        multi_must.genres[3] = Choice::Must; // Comedy
        multi_must.genres[10] = Choice::Must; // Horror
        multi_must.genres[6] = Choice::Exclude; // Drama
        let jf = multi_must.jellyfin_filter();
        assert_eq!(jf.genres, vec!["Comedy"]);

        // Can-only unions deduplicated aliases across selected Any-of genres.
        let mut any_genres = Filters::default();
        any_genres.genres[0] = Choice::Can; // Action
        any_genres.genres[1] = Choice::Can; // Adventure (shares Action & Adventure)
        any_genres.genres[10] = Choice::Exclude; // Horror (refined client-side)
        let jf = any_genres.jellyfin_filter();
        assert_eq!(jf.genres, vec!["Action", "Action & Adventure", "Adventure"]);

        // Exclude-only omits Genres completely so nothing is dropped server-side.
        let mut exclude_only = Filters::default();
        exclude_only.genres[10] = Choice::Exclude;
        assert!(exclude_only.jellyfin_filter().genres.is_empty());

        // Bounded year/decade ranges forward comma-separated Years; wide or open-ended omit Years.
        let decade = Filters {
            from: 1990,
            until: 1999,
            ..Default::default()
        };
        assert_eq!(
            decade.jellyfin_filter().years,
            (1990..=1999).collect::<Vec<_>>()
        );

        let single_year = Filters {
            from: 2024,
            until: 2024,
            ..Default::default()
        };
        assert_eq!(single_year.jellyfin_filter().years, vec![2024]);

        let max_span = Filters {
            from: 1975,
            until: 2024, // 50 inclusive years
            ..Default::default()
        };
        assert_eq!(max_span.jellyfin_filter().years.len(), 50);

        let too_wide = Filters {
            from: 1970,
            until: 2025, // 56 inclusive years > MAX_JELLYFIN_YEAR_SPAN
            ..Default::default()
        };
        assert!(too_wide.jellyfin_filter().years.is_empty());

        let open_from = Filters {
            from: 2020,
            ..Default::default()
        };
        assert!(open_from.jellyfin_filter().years.is_empty());

        let open_until = Filters {
            until: 1999,
            ..Default::default()
        };
        assert!(open_until.jellyfin_filter().years.is_empty());

        // Rating formats cleanly without floating-point noise.
        for (hundredths, expected) in [(700, "7"), (750, "7.5"), (725, "7.25"), (0, "0")] {
            let rated = Filters {
                rating: Some(hundredths),
                ..Default::default()
            };
            let params = rated.jellyfin_filter().query_params();
            assert_eq!(params, vec![("MinCommunityRating", expected.to_owned())]);
        }
    }

    #[test]
    fn jellyfin_filter_is_always_a_superset_of_matches_movie() {
        // Every genre string recognized by `Filters::matches_movie`.
        let mut all_names: Vec<&str> = GENRES.to_vec();
        all_names.extend([
            "Science Fiction",
            "Sci Fi",
            "Sci-Fi & Fantasy",
            "Action & Adventure",
            "War & Politics",
        ]);
        for &genre_name in &all_names {
            let item = Movie::parse(
                &serde_json::json!({
                    "Id": "item-1",
                    "Type": "Movie",
                    "Name": "Sample",
                    "ProductionYear": 1995,
                    "CommunityRating": 8.1,
                    "RunTimeTicks": 60_000_000_000_u64,
                    "Genres": [genre_name],
                }),
                "srv:me",
            )
            .unwrap();
            for idx in 0..GENRES.len() {
                for role in [Choice::Must, Choice::Can] {
                    let mut f = Filters::default();
                    f.genres[idx] = role;
                    if f.matches_movie(&item) {
                        let server_genres = f.jellyfin_filter().genres;
                        assert!(
                            server_genres
                                .iter()
                                .any(|g| g.eq_ignore_ascii_case(genre_name)),
                            "server Genres {server_genres:?} would drop {genre_name:?} matched by GENRES[{idx}] ({:?})",
                            GENRES[idx]
                        );
                    }
                }
            }
        }
    }
}
