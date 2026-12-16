use std::ops::Range;

/// Target minimum card width used to determine multi-column breakpoints.
pub(super) const TARGET_CARD_WIDTH: f32 = 156.0;
/// Lower bound keeping narrow single-column artwork and footers readable.
pub(super) const MIN_CARD_WIDTH: f32 = 120.0;
/// Upper bound matching the widest 2-column card so single-column widths stay balanced.
pub(super) const MAX_CARD_WIDTH: f32 = 242.0;
/// Horizontal and vertical gutter between grid cards.
pub(super) const CARD_GAP: f32 = 16.0;
/// Height-to-width ratio targeting ~2:3 poster artwork across responsive card widths.
pub(super) const POSTER_ASPECT_RATIO: f32 = 1.43;
/// Fixed vertical budget below the poster for the 2-line footer and progress indicator.
pub(super) const CARD_FOOTER_HEIGHT: f32 = 58.0;

/// Materialize two rows above and below the viewport so Tab / Shift+Tab
/// traversal and smooth scrolling always meet mounted cards.
pub(super) const ROW_OVERSCAN: usize = 2;

/// Keep decoded posters slightly wider than the mounted row window so short
/// back-and-forth scrolls do not re-fetch artwork.
pub(super) const POSTER_KEEP_OVERSCAN: usize = 4;

/// Trigger the next bounded batch before the viewer reaches the final row.
pub(super) const PREFETCH_ROWS: f32 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CardLayout {
    pub(super) cols: usize,
    pub(super) card_width: f32,
    pub(super) poster_height: f32,
    pub(super) card_height: f32,
    pub(super) row_stride: f32,
}

impl Default for CardLayout {
    fn default() -> Self {
        Self::for_width(TARGET_CARD_WIDTH)
    }
}

impl CardLayout {
    pub(super) fn for_width(width: f32) -> Self {
        let (cols, card_width) = if !width.is_finite() || width <= 0.0 {
            (1, TARGET_CARD_WIDTH)
        } else {
            let cols = columns_for_width(width);
            let total_gaps = (cols.saturating_sub(1) as f32) * CARD_GAP;
            let raw = (width - total_gaps) / cols as f32;
            let card_width = if raw.is_finite() {
                raw.floor().clamp(MIN_CARD_WIDTH, MAX_CARD_WIDTH)
            } else {
                TARGET_CARD_WIDTH
            };
            (cols, card_width)
        };
        let poster_height = (card_width * POSTER_ASPECT_RATIO).round();
        let card_height = poster_height + CARD_FOOTER_HEIGHT;
        let row_stride = card_height + CARD_GAP;
        Self {
            cols,
            card_width,
            poster_height,
            card_height,
            row_stride,
        }
    }

    pub(super) fn prefetch_distance(self) -> f32 {
        self.row_stride * PREFETCH_ROWS
    }

    #[cfg(test)]
    pub(super) fn row_width(self) -> f32 {
        self.cols as f32 * self.card_width + self.cols.saturating_sub(1) as f32 * CARD_GAP
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GridMetrics {
    pub(super) grid_width: f32,
    pub(super) viewport_height: f32,
    pub(super) vis_top: f32,
    pub(super) vis_bottom: f32,
    pub(super) scroll_y: f32,
    pub(super) max_scroll_y: f32,
}

impl Default for GridMetrics {
    fn default() -> Self {
        Self {
            grid_width: 900.0,
            viewport_height: 700.0,
            vis_top: 0.0,
            vis_bottom: 700.0,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RowWindow {
    pub(super) layout: CardLayout,
    pub(super) total_rows: usize,
    pub(super) visible: Range<usize>,
    pub(super) materialized: Range<usize>,
    pub(super) poster_keep: Range<usize>,
}

impl Default for RowWindow {
    fn default() -> Self {
        Self {
            layout: CardLayout::default(),
            total_rows: 0,
            visible: 0..0,
            materialized: 0..0,
            poster_keep: 0..0,
        }
    }
}

impl RowWindow {
    pub(super) fn item_range(&self, rows: Range<usize>, total_items: usize) -> Range<usize> {
        let cols = self.layout.cols.max(1);
        let start = rows.start.saturating_mul(cols).min(total_items);
        let end = rows.end.saturating_mul(cols).min(total_items);
        start..end.max(start)
    }

    pub(super) fn top_spacer(&self) -> f32 {
        self.materialized.start as f32 * self.layout.row_stride
    }

    pub(super) fn bottom_spacer(&self) -> f32 {
        if self.materialized.end >= self.total_rows || self.materialized.is_empty() {
            return 0.0;
        }
        let remaining = self.total_rows - self.materialized.end;
        remaining as f32 * self.layout.card_height + (remaining - 1) as f32 * CARD_GAP
    }

    pub(super) fn total_height(&self) -> f32 {
        total_height_for_rows(self.total_rows, self.layout)
    }
}

fn total_height_for_rows(total_rows: usize, layout: CardLayout) -> f32 {
    if total_rows == 0 {
        0.0
    } else {
        total_rows as f32 * layout.card_height + (total_rows - 1) as f32 * CARD_GAP
    }
}

pub(super) fn columns_for_width(width: f32) -> usize {
    if !width.is_finite() || width <= TARGET_CARD_WIDTH {
        return 1;
    }
    (((width + CARD_GAP) / (TARGET_CARD_WIDTH + CARD_GAP)).floor() as usize).max(1)
}

pub(super) fn compute_window(total_items: usize, metrics: GridMetrics) -> RowWindow {
    let layout = CardLayout::for_width(metrics.grid_width);
    let total_rows = total_items.div_ceil(layout.cols);
    if total_rows == 0 {
        return RowWindow {
            layout,
            total_rows: 0,
            visible: 0..0,
            materialized: 0..0,
            poster_keep: 0..0,
        };
    }

    let vis_top = if metrics.vis_top.is_finite() {
        metrics.vis_top.max(0.0)
    } else {
        0.0
    };
    let vis_bottom = if metrics.vis_bottom.is_finite() {
        metrics.vis_bottom.max(vis_top)
    } else {
        vis_top + layout.card_height
    };

    let first_vis = ((vis_top / layout.row_stride).floor() as usize).min(total_rows - 1);
    let last_vis = if vis_bottom <= 0.0 {
        1
    } else {
        ((vis_bottom / layout.row_stride).ceil() as usize)
            .max(first_vis + 1)
            .min(total_rows)
    };

    let visible = first_vis..last_vis;
    let mat_start = first_vis.saturating_sub(ROW_OVERSCAN);
    let mat_end = (last_vis + ROW_OVERSCAN).min(total_rows);
    let keep_start = first_vis.saturating_sub(POSTER_KEEP_OVERSCAN);
    let keep_end = (last_vis + POSTER_KEEP_OVERSCAN).min(total_rows);

    RowWindow {
        layout,
        total_rows,
        visible,
        materialized: mat_start..mat_end,
        poster_keep: keep_start..keep_end,
    }
}

/// Recomputes scroll metrics when a resize changes card dimensions or column
/// count so the top visible title stays anchored and `max_scroll_y` reflects
/// the resized grid height before the next paint commits layout bounds.
pub(super) fn reanchor_metrics_on_resize(
    total_items: usize,
    previous: &RowWindow,
    metrics: GridMetrics,
) -> (GridMetrics, Option<f32>) {
    if total_items == 0 || previous.total_rows == 0 {
        return (metrics, None);
    }
    let next_layout = CardLayout::for_width(metrics.grid_width);
    if next_layout == previous.layout {
        return (metrics, None);
    }
    if !metrics.vis_top.is_finite() || !metrics.scroll_y.is_finite() {
        return (metrics, None);
    }

    let old_layout = previous.layout;
    let old_total_height = previous.total_height();
    let new_total_rows = total_items.div_ceil(next_layout.cols);
    let new_total_height = total_height_for_rows(new_total_rows, next_layout);
    let viewport_h = if metrics.viewport_height.is_finite() && metrics.viewport_height > 0.0 {
        metrics.viewport_height
    } else {
        next_layout.card_height
    };
    let vis_top = metrics.vis_top.max(0.0);
    let scroll_y = metrics.scroll_y.max(0.0);
    let header_h = (scroll_y - vis_top).max(0.0);
    let projected_max_scroll_y = if metrics.max_scroll_y.is_finite() && metrics.max_scroll_y > 0.0 {
        (metrics.max_scroll_y + (new_total_height - old_total_height)).max(0.0)
    } else {
        (header_h + new_total_height - viewport_h).max(0.0)
    };

    if vis_top <= 0.5 {
        let clamped_scroll_y = scroll_y.min(projected_max_scroll_y);
        let raw_vis_bottom = if metrics.vis_bottom.is_finite() {
            metrics.vis_bottom.max(vis_top)
        } else {
            vis_top + viewport_h
        };
        let new_vis_bottom = (raw_vis_bottom - (scroll_y - clamped_scroll_y)).max(vis_top);
        let adjusted = GridMetrics {
            grid_width: metrics.grid_width,
            viewport_height: viewport_h,
            vis_top,
            vis_bottom: new_vis_bottom,
            scroll_y: clamped_scroll_y,
            max_scroll_y: projected_max_scroll_y,
        };
        let scroll_update = ((clamped_scroll_y - scroll_y).abs() > 0.5).then_some(clamped_scroll_y);
        return (adjusted, scroll_update);
    }

    let old_row_f = vis_top / old_layout.row_stride;
    let old_row = (old_row_f.floor() as usize).min(previous.total_rows - 1);
    let row_frac = (old_row_f - old_row as f32).clamp(0.0, 1.0);
    let anchor_item = old_row.saturating_mul(old_layout.cols).min(total_items - 1);
    let new_row = anchor_item / next_layout.cols;
    let desired_vis_top = (new_row as f32 + row_frac) * next_layout.row_stride;
    let desired_scroll_y = (header_h + desired_vis_top).clamp(0.0, projected_max_scroll_y);
    let new_vis_top = (desired_scroll_y - header_h).max(0.0);
    let new_vis_bottom = new_vis_top + viewport_h;
    let adjusted = GridMetrics {
        grid_width: metrics.grid_width,
        viewport_height: viewport_h,
        vis_top: new_vis_top,
        vis_bottom: new_vis_bottom,
        scroll_y: desired_scroll_y,
        max_scroll_y: projected_max_scroll_y,
    };
    let scroll_update = ((desired_scroll_y - scroll_y).abs() > 0.5).then_some(desired_scroll_y);
    (adjusted, scroll_update)
}

pub(super) fn should_load_more(
    metrics: GridMetrics,
    total_items: usize,
    has_more: bool,
    busy: bool,
    loading_more: bool,
) -> bool {
    if !has_more
        || busy
        || loading_more
        || total_items == 0
        || !metrics.viewport_height.is_finite()
        || metrics.viewport_height <= 0.0
        || !metrics.scroll_y.is_finite()
        || !metrics.max_scroll_y.is_finite()
    {
        return false;
    }
    let prefetch = CardLayout::for_width(metrics.grid_width).prefetch_distance();
    let remaining = (metrics.max_scroll_y.max(0.0) - metrics.scroll_y.max(0.0)).max(0.0);
    remaining <= prefetch
}
