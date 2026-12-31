//! Continuous Discovery results, using the same pinned browsing frame as Library.
use super::*;
use gpui::Div;

#[derive(Default)]
pub(super) struct Windowed {
    pub fetching: bool,
    top: usize,
    rows: usize,
    paused: bool,
    error: Option<String>,
}

fn range(count: usize, cols: usize, top: usize, rows: usize) -> std::ops::Range<usize> {
    let first = top
        .saturating_sub(2)
        .min(count.div_ceil(cols).saturating_sub(1));
    let end = (top + rows.max(1) + 3) * cols;
    first * cols..end.min(count)
}
impl Discovery {
    pub(super) fn result_range(&self) -> std::ops::Range<usize> {
        let row = self.active_grid_row();
        let count = self.rows.get(row).map_or(0, |r| r.entries.len());
        range(
            count,
            self.card_layout().0,
            self.results.top,
            self.results.rows,
        )
    }
}
impl Session {
    pub(super) fn more_results(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let row_index = self.discovery.active_grid_row();
        if self.page != PageId::Discovery
            || !self.discovery.single_feed()
            || self.discovery.results.fetching
            || !self.discovery.rows.get(row_index).is_some_and(|r| r.more)
        {
            return;
        }
        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            return;
        };
        let accounts = self.discovery_accounts(cx);
        let d = &mut self.discovery;
        d.results.fetching = true;
        d.results.error = None;
        let epoch = self.epoch;
        let page = d.page.saturating_add(1);
        let query = d.query.clone();
        let filters = d.applied.clone();
        let executor = cx.background_executor().clone();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = executor
                .spawn(async move { data::batch(&query, page, &filters, &client, &accounts) })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    let d = &mut v.discovery;
                    if v.epoch != epoch
                        || !d.results.fetching
                        || !d.single_feed()
                        || row_index >= d.rows.len()
                    {
                        return;
                    }
                    d.results.fetching = false;
                    match result {
                        Ok((mut next, last)) => {
                            let row = &mut d.rows[row_index];
                            let mut seen: HashSet<_> = row.entries.iter().map(Entry::key).collect();
                            next.entries.retain(|e| seen.insert(e.key()));
                            d.results.paused = next.entries.is_empty();
                            row.more = next.more && last < u32::MAX;
                            row.entries.extend(next.entries);
                            if next.note.is_some() {
                                row.note = next.note;
                            }
                            d.page = last;
                            v.mount_discovery_row(row_index, w, cx);
                        }
                        Err(e) => d.results.error = Some(e),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
    pub(super) fn discovery_results(
        &self,
        row_index: usize,
        row: &Shelf,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.))
            .text_color(t.text_secondary);
        if d.loading.contains(&row_index) {
            return body.child(browse::loading_bar("search-loading", "Loading titles", t));
        }
        let (cols, width) = d.card_layout();
        let count = row.entries.len();
        let stride = ui::card_height(width) + 14.;
        let visible = d.result_range();
        let start = visible.start / cols;
        let total = count.div_ceil(cols);
        let scroll = d.scroll.clone();
        let owner = cx.weak_entity();
        let epoch = self.epoch;
        let current = (d.results.top, d.results.rows);
        let paused = d.results.paused || d.results.error.is_some() || count == 0;
        let load = row.more && !paused && !d.results.fetching && d.search_note.is_none();
        let measure = gpui::canvas(
            move |bounds, w, cx| {
                let viewport = scroll.bounds();
                if viewport.size.height <= px(0.) {
                    return;
                }
                let top =
                    ((viewport.top() - bounds.top()).as_f32().max(0.) / stride).floor() as usize;
                let rows = (viewport.size.height.as_f32() / stride).ceil() as usize;
                let near_end = load && top + rows + 2 >= total;
                if current != (top, rows) || near_end {
                    let owner = owner.clone();
                    w.defer(cx, move |w, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if v.page != PageId::Discovery || v.epoch != epoch {
                                return;
                            }
                            if current != (top, rows) {
                                v.discovery.results.top = top;
                                v.discovery.results.rows = rows;
                                v.mount_discovery_row(row_index, w, cx);
                                cx.notify();
                            }
                            if near_end {
                                v.more_results(w, cx);
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        if let Some(note) = &row.note {
            body = body.child(note.clone());
        }
        if count == 0 && row.note.is_none() {
            body = body.child(if row.more {
                "No matches in this batch."
            } else {
                "No matches"
            });
        }
        let mut grid = div()
            .relative()
            .w_full()
            .flex_none()
            .h(px((total as f32 * stride - 14.).max(0.)))
            .child(measure);
        let choices = self.preferences.snapshot();
        for (line, chunk) in row.entries[visible.clone()].chunks(cols).enumerate() {
            let r = start + line;
            grid = grid.child(
                div()
                    .absolute()
                    .top(px(r as f32 * stride))
                    .left_0()
                    .flex()
                    .gap(px(14.))
                    .children(chunk.iter().enumerate().map(|(col, e)| {
                        self.discovery_card((row_index, r * cols + col), e, width, &choices, t, cx)
                    })),
            );
        }
        body = body.child(grid);
        if let Some(error) = &d.results.error {
            body = body.child(error.clone());
        }
        if d.results.fetching {
            body = body.child(crate::browse::loading_bar_compact(
                "append",
                "Loading more titles",
                t,
            ));
        } else if paused && row.more {
            body = body.child(
                Page::row().child(
                    HikButton::new(
                        "resume-search",
                        if d.results.error.is_some() {
                            "Retry"
                        } else {
                            "Keep searching"
                        },
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.more_results(w, cx))),
                ),
            );
        }
        body
    }
}
#[test]
fn result_window_keeps_overscan_and_reaches_last_partial_row() {
    assert_eq!(range(0, 6, 0, 3), 0..0);
    assert_eq!(range(1000, 6, 10, 3), 48..96);
    assert_eq!(range(101, 6, 16, 3), 84..101);
    assert_eq!(range(101, 10, 20, 3), 100..101);
}
