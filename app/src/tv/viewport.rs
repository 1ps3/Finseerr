//! Pure viewport windowing, artwork prioritization, and bounded spoiler-label
//! caching for the TV Series episode grid.
use super::model;
use crate::jellyfin::Movie;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

/// Horizontal and vertical gutter between episode cards.
pub(super) const EPISODE_GAP: f32 = 14.0;
pub(super) const EPISODE_TARGET_WIDTH: f32 = 202.0;
pub(super) const EPISODE_MIN_WIDTH: f32 = 180.0;
pub(super) const EPISODE_MAX_WIDTH: f32 = 310.0;

/// Mount two rows above and below the viewport so Tab / Shift+Tab focus
/// traversal and wheel scrolling always meet materialized episode cards.
pub(super) const ROW_OVERSCAN: usize = 2;

/// Keep decoded episode thumbnails slightly wider than the mounted row window
/// so small back-and-forth scrolls do not re-fetch or re-blur artwork.
pub(super) const ART_KEEP_OVERSCAN: usize = 4;

/// Thumbnail cache budget, expanded only to fit a larger visible viewport.
pub(super) const MAX_CACHED_EPISODE_THUMBS: usize = 96;

/// Quantize blurred spoiler footer widths into 32px buckets so dragging the
/// window horizontally does not invalidate every episode on every resize pixel.
pub(super) const BLUR_WIDTH_BUCKET: f32 = 32.0;

/// Maximum GPU-backed blurred spoiler footer textures retained per series view.
pub(super) const MAX_BLURRED_LABELS: usize = 64;

/// Compute responsive `(columns, card_width, card_height)` for the episode grid.
pub(super) fn episode_grid_layout(width: f32, compact: bool) -> (usize, f32, f32) {
    let (cols, card_w) = if compact {
        (1, width.floor().clamp(EPISODE_MIN_WIDTH, EPISODE_MAX_WIDTH))
    } else {
        crate::browse::dynamic_grid(
            width,
            EPISODE_TARGET_WIDTH,
            EPISODE_MIN_WIDTH,
            EPISODE_MAX_WIDTH,
            EPISODE_GAP,
        )
    };
    let card_h = (card_w * 10.0 / 16.0).round();
    (cols, card_w, card_h)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EpisodeLayout {
    pub(super) cols: usize,
    pub(super) card_w: f32,
    pub(super) card_h: f32,
    pub(super) row_stride: f32,
}

impl Default for EpisodeLayout {
    fn default() -> Self {
        Self::for_width(960.0, false)
    }
}

impl EpisodeLayout {
    pub(super) fn for_width(width: f32, compact: bool) -> Self {
        let (cols, card_w, card_h) = episode_grid_layout(width, compact);
        Self {
            cols: cols.max(1),
            card_w,
            card_h,
            row_stride: card_h + EPISODE_GAP,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EpisodeGridMetrics {
    pub(super) grid_width: f32,
    pub(super) viewport_height: f32,
    pub(super) vis_top: f32,
    pub(super) vis_bottom: f32,
    pub(super) scroll_y: f32,
    pub(super) max_scroll_y: f32,
}

impl Default for EpisodeGridMetrics {
    fn default() -> Self {
        Self::initial(960.0, 720.0)
    }
}

impl EpisodeGridMetrics {
    pub(super) fn initial(grid_width: f32, viewport_height: f32) -> Self {
        let viewport_height = if viewport_height.is_finite() && viewport_height > 0.0 {
            viewport_height
        } else {
            720.0
        };
        Self {
            grid_width: if grid_width.is_finite() && grid_width >= 1.0 {
                grid_width.floor()
            } else {
                960.0
            },
            viewport_height,
            vis_top: 0.0,
            vis_bottom: viewport_height,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct EpisodeRowWindow {
    pub(super) layout: EpisodeLayout,
    pub(super) compact: bool,
    pub(super) total_items: usize,
    pub(super) total_rows: usize,
    pub(super) visible: Range<usize>,
    pub(super) materialized: Range<usize>,
    pub(super) art_keep: Range<usize>,
}

impl Default for EpisodeRowWindow {
    fn default() -> Self {
        Self {
            layout: EpisodeLayout::default(),
            compact: false,
            total_items: 0,
            total_rows: 0,
            visible: 0..0,
            materialized: 0..0,
            art_keep: 0..0,
        }
    }
}

impl EpisodeRowWindow {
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
        remaining as f32 * self.layout.card_h + (remaining - 1) as f32 * EPISODE_GAP
    }

    pub(super) fn total_height(&self) -> f32 {
        total_height_for_rows(self.total_rows, self.layout)
    }
}

fn total_height_for_rows(total_rows: usize, layout: EpisodeLayout) -> f32 {
    if total_rows == 0 {
        0.0
    } else {
        total_rows as f32 * layout.card_h + (total_rows - 1) as f32 * EPISODE_GAP
    }
}

pub(super) fn compute_episode_window(
    total_items: usize,
    compact: bool,
    metrics: EpisodeGridMetrics,
) -> EpisodeRowWindow {
    let layout = EpisodeLayout::for_width(metrics.grid_width, compact);
    let total_rows = total_items.div_ceil(layout.cols);
    if total_rows == 0 {
        return EpisodeRowWindow {
            layout,
            compact,
            total_items: 0,
            total_rows: 0,
            visible: 0..0,
            materialized: 0..0,
            art_keep: 0..0,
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
        vis_top + layout.card_h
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
    let keep_start = first_vis.saturating_sub(ART_KEEP_OVERSCAN);
    let keep_end = (last_vis + ART_KEEP_OVERSCAN).min(total_rows);

    EpisodeRowWindow {
        layout,
        compact,
        total_items,
        total_rows,
        visible,
        materialized: mat_start..mat_end,
        art_keep: keep_start..keep_end,
    }
}

/// Recompute scroll metrics when a window resize changes card dimensions or
/// column count so the top visible episode stays anchored in place.
pub(super) fn reanchor_episode_metrics_on_resize(
    total_items: usize,
    compact: bool,
    previous: &EpisodeRowWindow,
    metrics: EpisodeGridMetrics,
) -> (EpisodeGridMetrics, Option<f32>) {
    if total_items == 0 || previous.total_rows == 0 {
        return (metrics, None);
    }
    let next_layout = EpisodeLayout::for_width(metrics.grid_width, compact);
    if next_layout == previous.layout && compact == previous.compact {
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
        next_layout.card_h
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
        let adjusted = EpisodeGridMetrics {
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
    let adjusted = EpisodeGridMetrics {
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

/// Prioritized episode thumbnail target derived from the active viewport window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EpisodeArtTarget {
    pub(super) ep_id: String,
    pub(super) make_blur: bool,
    pub(super) pinned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct EpisodeArtPlan {
    /// Deduplicated episode thumbnail fetches ordered visible-first, then overscan.
    pub(super) priority_fetch: Vec<EpisodeArtTarget>,
    /// Episode IDs allowed to remain in the thumbnail cache near the viewport.
    pub(super) retain: HashSet<String>,
    /// Actively visible (or hero-fallback) episode IDs protected from eviction.
    pub(super) pinned: HashSet<String>,
}

/// Plan lazy viewport-aware episode thumbnail loading and cache retention.
///
/// Only visible + overscan episodes are queued for fetching, visible rows strictly
/// precede overscan rows, and `make_blur` is set ONLY when spoilers are active and
/// the episode is actually hidden (`!played && !revealed`).
pub(super) fn plan_episode_art(
    episodes: &[Movie],
    window: &EpisodeRowWindow,
    hide_spoilers: bool,
    revealed: &HashSet<String>,
    fallback_backdrop_ep: Option<&str>,
) -> EpisodeArtPlan {
    let mut plan = EpisodeArtPlan::default();
    let mut queued = HashSet::new();
    let mut enqueue_ep = |ep: &Movie, pinned: bool| {
        if !ep.has_poster {
            return;
        }
        plan.retain.insert(ep.id.clone());
        if pinned {
            plan.pinned.insert(ep.id.clone());
        }
        if queued.insert(ep.id.clone()) {
            let make_blur = hide_spoilers && model::is_spoiler_hidden(ep, revealed);
            plan.priority_fetch.push(EpisodeArtTarget {
                ep_id: ep.id.clone(),
                make_blur,
                pinned,
            });
        }
    };

    if let Some(fallback_id) = fallback_backdrop_ep
        && let Some(ep) = episodes.iter().find(|ep| ep.id == fallback_id)
    {
        enqueue_ep(ep, true);
    }

    let visible_range = window.item_range(window.visible.clone(), episodes.len());
    for ep in &episodes[visible_range] {
        enqueue_ep(ep, true);
    }

    let materialized_range = window.item_range(window.materialized.clone(), episodes.len());
    for ep in &episodes[materialized_range] {
        enqueue_ep(ep, false);
    }
    drop(enqueue_ep);

    // Avoid fetching overscan images that would immediately evict one another.
    plan.priority_fetch
        .truncate(MAX_CACHED_EPISODE_THUMBS.max(plan.pinned.len()));

    let keep_range = window.item_range(window.art_keep.clone(), episodes.len());
    for ep in &episodes[keep_range] {
        if ep.has_poster {
            plan.retain.insert(ep.id.clone());
        }
    }

    plan
}

/// Round available spoiler footer width to the nearest 32px bucket so live
/// window resizing stays cache-warm across wide width bands.
pub(super) fn blur_width_bucket(avail_w: f32) -> u32 {
    let clamped = if avail_w.is_finite() {
        avail_w.max(120.0)
    } else {
        120.0
    };
    (((clamped / BLUR_WIDTH_BUCKET).round()) * BLUR_WIDTH_BUCKET).clamp(128.0, 320.0) as u32
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

/// Content + visual-state signature for an episode's blurred spoiler footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BlurLabelSignature {
    pub(super) width_bucket: u32,
    pub(super) dark_surface: bool,
    pub(super) has_meta: bool,
    pub(super) rating_len: usize,
    pub(super) title_hash: u64,
    pub(super) meta_hash: u64,
}

impl BlurLabelSignature {
    pub(super) fn new(
        avail_w: f32,
        dark_surface: bool,
        title: &str,
        meta: &str,
        rating_len: usize,
    ) -> Self {
        Self {
            width_bucket: blur_width_bucket(avail_w),
            dark_surface,
            has_meta: !meta.is_empty(),
            rating_len,
            title_hash: hash_str(title),
            meta_hash: hash_str(meta),
        }
    }
}

struct BlurredLabelEntry<V> {
    signature: BlurLabelSignature,
    value: V,
    last_used: u64,
}

/// Bounded per-episode LRU cache for blurred spoiler footer textures.
///
/// Keying by `ep_id` with a `BlurLabelSignature` ensures that when an episode's
/// `width_bucket` or `dark_surface` flips (e.g. light-theme thumbnail arrival or
/// bucket boundary resize), the superseded texture is immediately returned for
/// `window.drop_image(...)` rather than leaking alongside the new variant.
pub(super) struct BlurredLabelCache<V> {
    entries: HashMap<String, BlurredLabelEntry<V>>,
    clock: u64,
    capacity: usize,
    hits: u64,
    misses: u64,
}

impl<V> Default for BlurredLabelCache<V> {
    fn default() -> Self {
        Self::new(MAX_BLURRED_LABELS)
    }
}

impl<V> BlurredLabelCache<V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
            capacity: capacity.max(1),
            hits: 0,
            misses: 0,
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    /// Fetch a matching cached texture (zero heap allocation on hit) or build,
    /// store, and return any replaced / LRU-evicted textures that the caller
    /// must free via `window.drop_image(...)`.
    pub(super) fn get_or_insert_with(
        &mut self,
        ep_id: &str,
        signature: BlurLabelSignature,
        min_capacity: usize,
        build: impl FnOnce() -> V,
    ) -> (V, Vec<V>)
    where
        V: Clone,
    {
        let tick = self.next_tick();
        if let Some(entry) = self.entries.get_mut(ep_id)
            && entry.signature == signature
        {
            entry.last_used = tick;
            self.hits = self.hits.saturating_add(1);
            return (entry.value.clone(), Vec::new());
        }

        self.misses = self.misses.saturating_add(1);
        let value = build();
        let mut evicted = Vec::new();
        if let Some(old) = self.entries.insert(
            ep_id.to_owned(),
            BlurredLabelEntry {
                signature,
                value: value.clone(),
                last_used: tick,
            },
        ) {
            evicted.push(old.value);
        }

        let limit = self.capacity.max(min_capacity).max(1);
        while self.entries.len() > limit {
            let oldest = self
                .entries
                .iter()
                .filter(|(k, _)| k.as_str() != ep_id)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone());
            let Some(oldest_key) = oldest else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                evicted.push(removed.value);
            }
        }

        (value, evicted)
    }

    pub(super) fn clear(&mut self) -> Vec<V> {
        self.entries.drain().map(|(_, e)| e.value).collect()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn hits(&self) -> u64 {
        self.hits
    }

    #[cfg(test)]
    pub(super) fn misses(&self) -> u64 {
        self.misses
    }
}
