//! Per-destination season selection for a pending TV request.
use super::*;
use crate::seerr::Season;

#[cfg(all(test, debug_assertions))]
mod tests;

/// Summarise the sorted selection next to Confirm, even for long series.
pub(super) fn label(numbers: &[u32]) -> String {
    if let [single] = numbers {
        return format!("Season {single}");
    }
    let mut groups = vec![];
    for group in numbers.chunk_by(|a, b| a.checked_add(1) == Some(*b)) {
        let start = group[0];
        let end = group[group.len() - 1];
        groups.push(if start == end {
            start.to_string()
        } else {
            format!("{start}–{end}")
        });
    }
    format!("Seasons {}", groups.join(", "))
}

pub(super) struct SeasonPicker {
    pub destination: usize,
    all: Entity<HikCheckbox>,
    rows: Vec<(Season, Entity<HikCheckbox>)>,
}

impl SeasonPicker {
    fn new(destination: usize, seasons: Vec<Season>, cx: &mut Context<Session>) -> Self {
        let all = cx.new(|cx| {
            HikCheckbox::new("all-seasons", "All seasons", CheckboxState::Unchecked, cx)
                .disabled(seasons.iter().all(|s| s.unavailable.is_some()))
        });
        cx.subscribe(&all, |v, _, e: &CheckboxChanged, cx| {
            if let Some(picker) = &v.catalog.seasons {
                for (_, row) in picker.available() {
                    row.update(cx, |check, cx| check.set_state(e.state, cx));
                }
                cx.notify();
            }
        })
        .detach();

        let rows = seasons
            .into_iter()
            .map(|s| {
                let count = if s.episodes == 1 {
                    "episode"
                } else {
                    "episodes"
                };
                let mut label = format!("Season {}   ·   {} {count}", s.number, s.episodes);
                if let Some(reason) = &s.unavailable {
                    label.push_str("   ·   ");
                    label.push_str(reason);
                }
                let check = cx.new(|cx| {
                    HikCheckbox::new(
                        format!("season-{}", s.number),
                        label,
                        CheckboxState::Unchecked,
                        cx,
                    )
                    .disabled(s.unavailable.is_some())
                });
                cx.subscribe(&check, |v, _, _: &CheckboxChanged, cx| {
                    if let Some(picker) = &v.catalog.seasons {
                        let state = match picker.selected(cx).len() {
                            0 => CheckboxState::Unchecked,
                            n if n == picker.available().count() => CheckboxState::Checked,
                            _ => CheckboxState::Mixed,
                        };
                        picker.all.update(cx, |all, cx| all.set_state(state, cx));
                        cx.notify();
                    }
                })
                .detach();
                (s, check)
            })
            .collect();
        Self {
            destination,
            all,
            rows,
        }
    }

    fn available(&self) -> impl Iterator<Item = &(Season, Entity<HikCheckbox>)> {
        self.rows.iter().filter(|(s, _)| s.unavailable.is_none())
    }

    pub fn selected(&self, cx: &App) -> Vec<u32> {
        self.available()
            .filter(|(_, row)| row.read(cx).state() == CheckboxState::Checked)
            .map(|(s, _)| s.number)
            .collect()
    }

    pub(super) fn append_focus(&self, order: &mut Vec<FocusHandle>, cx: &App) {
        if self.available().next().is_some() {
            order.push(self.all.focus_handle(cx));
            order.extend(self.available().map(|(_, check)| check.focus_handle(cx)));
        }
    }

    pub fn set_busy(&self, busy: bool, cx: &mut Context<Session>) {
        self.all.update(cx, |all, cx| all.set_disabled(busy, cx));
        for (_, row) in self.available() {
            row.update(cx, |check, cx| check.set_disabled(busy, cx));
        }
    }
}

impl Session {
    pub(super) fn refresh_seasons(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Request || (self.busy && !self.catalog.needs_seasons()) {
            return;
        }
        let Some(r) = self.catalog.pending.as_ref().filter(|r| r.tv) else {
            return;
        };
        let id = r.id;
        let Some(index) = self.catalog.destination_index(cx) else {
            return;
        };
        let Some(connection) = self.catalog.connections.get(index) else {
            return;
        };
        let client = connection.client.clone();

        // Advance the page epoch to discard any delayed response from a prior destination.
        self.catalog.seasons = None;
        self.epoch += 1;
        self.busy = false;
        self.run(
            w,
            cx,
            move || Ok(client.series(id)?.seasons),
            move |v, mut seasons, _, cx| {
                if let Some(sent) = v.catalog.sent.get(&(index, true, id)) {
                    for season in &mut seasons {
                        if sent.contains(&season.number) && season.unavailable.is_none() {
                            season.unavailable = Some("Requested".into());
                        }
                    }
                }
                v.catalog.seasons = Some(SeasonPicker::new(index, seasons, cx));
            },
        );
    }

    pub(super) fn season_choices(
        &self,
        t: &HikTheme,
        refresh: &FocusHandle,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let section = div().w_full().flex().flex_col().gap(px(10.));
        if self.busy && self.catalog.needs_seasons() {
            return section.child("Checking seasons…");
        }
        let refresh = HikButton::new("refresh-seasons", "Refresh")
            .track_focus(refresh)
            .small(true)
            .disabled(self.busy)
            .on_click(cx.listener(|v, _, w, cx| v.refresh_seasons(w, cx)));
        let Some(picker) = &self.catalog.seasons else {
            return section.child(refresh);
        };
        let available = picker.available().count();
        let summary = match available {
            0 if picker.rows.is_empty() => {
                "Seerr listed no numbered seasons with episodes.".to_string()
            }
            0 => "No more seasons to request on this server.".to_string(),
            _ => format!("{} of {available} selected", picker.selected(cx).len()),
        };
        section
            .child(
                Page::row()
                    .justify_between()
                    .child(div().text_color(t.text_secondary).child(summary))
                    .child(refresh),
            )
            .when(available > 0, |el| el.child(picker.all.clone()))
            .children(picker.rows.iter().map(|(_, row)| row.clone()))
    }
}
