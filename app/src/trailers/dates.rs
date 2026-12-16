use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Day {
    pub year: i32,
    month: i32,
    day: i32,
}

impl Day {
    pub fn parse(text: &str) -> Option<Self> {
        let (year, month, day) = match text.as_bytes() {
            [_, _, _, _, b'-', _, _, b'-', _, _]
            | [_, _, _, _, b'-', _, _, b'-', _, _, b'T', ..] => {
                (text.get(..4)?, text.get(5..7)?, text.get(8..10)?)
            }
            [_, _, _, _, _, _, _, _] => (text.get(..4)?, text.get(4..6)?, text.get(6..8)?),
            _ => return None,
        };
        if ![year, month, day]
            .iter()
            .all(|v| v.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let date = Day {
            year: year.parse().ok()?,
            month: month.parse().ok()?,
            day: day.parse().ok()?,
        };
        ((1880..=9998).contains(&date.year) && (1..=date.days_in_month()).contains(&date.day))
            .then_some(date)
    }
    fn days_in_month(self) -> i32 {
        match self.month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0) => 29,
            2 => 28,
            _ => 0,
        }
    }
    pub fn offset(mut self, days: i32) -> Self {
        self.day += days;
        while self.day < 1 {
            self.month -= 1;
            if self.month == 0 {
                self.month = 12;
                self.year -= 1;
            }
            self.day += self.days_in_month();
        }
        while self.day > self.days_in_month() {
            self.day -= self.days_in_month();
            self.month += 1;
            if self.month > 12 {
                self.month = 1;
                self.year += 1;
            }
        }
        self
    }
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

pub(super) fn theatrical(raw: &Value, region: &str) -> Option<Day> {
    if !matches!(region, "AU" | "US" | "GB" | "CA" | "NZ") {
        return None;
    }
    // Seerr returns TMDB's release dates verbatim. Only types 2 (limited)
    // and 3 (theatrical) are cinema screenings, not festivals or streaming.
    let first = raw["releases"]["results"]
        .as_array()?
        .iter()
        .filter(|r| r["iso_3166_1"] == region)
        .filter_map(|r| r["release_dates"].as_array())
        .flatten()
        .filter(|r| matches!(r["type"].as_u64(), Some(2 | 3)))
        .filter_map(|r| Day::parse(r["release_date"].as_str()?))
        .min()?;
    // When only an anniversary re-release survives, don't reconstruct a
    // modern programme for a much older film.
    if let Some(primary) = raw["releaseDate"].as_str().and_then(Day::parse)
        && (first.year - primary.year).abs() > 2
    {
        return None;
    }
    Some(first)
}
