use super::viewport::RowWindow;
use std::collections::{HashMap, HashSet};

pub(super) const MAX_POSTER_WORKERS: usize = 6;
pub(super) const MAX_CACHED_POSTERS: usize = 120;

#[derive(Debug, Default)]
pub(super) struct PosterPlan {
    /// Deduplicated title indices ordered from highest to lowest fetch priority.
    pub(super) priority_fetch: Vec<usize>,
    /// Indices allowed to remain cached near the viewport or sidebar.
    pub(super) retain: HashSet<usize>,
    /// Actively visible and sidebar-pinned indices evicted only as a last resort.
    pub(super) pinned: HashSet<usize>,
}

pub(super) fn plan_poster_targets(
    selected: Option<usize>,
    continuing: &[usize],
    grid: &[usize],
    window: &RowWindow,
) -> PosterPlan {
    let mut plan = PosterPlan::default();
    let mut queued = HashSet::new();
    let mut enqueue = |index: usize, pin: bool| {
        plan.retain.insert(index);
        if pin {
            plan.pinned.insert(index);
        }
        if queued.insert(index) {
            plan.priority_fetch.push(index);
        }
    };

    if let Some(index) = selected {
        enqueue(index, true);
    }
    for &index in continuing {
        enqueue(index, true);
    }

    let visible_range = window.item_range(window.visible.clone(), grid.len());
    for &index in &grid[visible_range] {
        enqueue(index, true);
    }

    let materialized_range = window.item_range(window.materialized.clone(), grid.len());
    for &index in &grid[materialized_range] {
        enqueue(index, false);
    }
    drop(enqueue);

    let keep_range = window.item_range(window.poster_keep.clone(), grid.len());
    for &index in &grid[keep_range] {
        plan.retain.insert(index);
    }

    plan
}

pub(super) struct PosterCache<V> {
    entries: HashMap<usize, (V, u64)>,
    failed: HashSet<usize>,
    clock: u64,
    capacity: usize,
}

impl<V> PosterCache<V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            failed: HashSet::new(),
            clock: 0,
            capacity: capacity.max(1),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    pub(super) fn get(&self, index: usize) -> Option<&V> {
        self.entries.get(&index).map(|(value, _)| value)
    }

    pub(super) fn contains(&self, index: usize) -> bool {
        self.entries.contains_key(&index)
    }

    pub(super) fn is_failed(&self, index: usize) -> bool {
        self.failed.contains(&index)
    }

    pub(super) fn mark_failed(&mut self, index: usize) {
        self.failed.insert(index);
    }

    pub(super) fn insert(
        &mut self,
        index: usize,
        value: V,
        retain: &HashSet<usize>,
        pinned: &HashSet<usize>,
    ) -> Vec<V> {
        self.failed.remove(&index);
        let tick = self.next_tick();
        let mut evicted = Vec::new();
        if let Some((previous, _)) = self.entries.insert(index, (value, tick)) {
            evicted.push(previous);
        }
        evicted.extend(self.enforce_bounds(retain, pinned));
        evicted
    }

    pub(super) fn prune(&mut self, retain: &HashSet<usize>, pinned: &HashSet<usize>) -> Vec<V> {
        let tick = self.next_tick();
        for &index in pinned {
            if let Some((_, touched)) = self.entries.get_mut(&index) {
                *touched = tick;
            }
        }
        self.enforce_bounds(retain, pinned)
    }

    pub(super) fn clear(&mut self) -> Vec<V> {
        self.failed.clear();
        self.entries.drain().map(|(_, (value, _))| value).collect()
    }

    /// A new query renumbers titles. Keep already decoded posters for the
    /// same Jellyfin items, and return only the images the caller must free.
    pub(super) fn reindex(&mut self, mut next: impl FnMut(usize) -> Option<usize>) -> Vec<V> {
        let mut keep = HashMap::new();
        let mut evicted = Vec::new();
        for (index, entry) in self.entries.drain() {
            if let Some(new) = next(index) {
                if let Some((image, _)) = keep.insert(new, entry) {
                    evicted.push(image);
                }
            } else {
                evicted.push(entry.0);
            }
        }
        self.entries = keep;
        self.failed.clear();
        evicted
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    fn enforce_bounds(&mut self, retain: &HashSet<usize>, pinned: &HashSet<usize>) -> Vec<V> {
        let mut evicted = Vec::new();
        let drop_outside: Vec<usize> = self
            .entries
            .keys()
            .copied()
            .filter(|index| !retain.contains(index) && !pinned.contains(index))
            .collect();
        for index in drop_outside {
            if let Some((value, _)) = self.entries.remove(&index) {
                evicted.push(value);
            }
        }

        while self.entries.len() > self.capacity {
            let mut unpinned: Option<(u64, usize)> = None;
            let mut fallback: Option<(u64, usize)> = None;
            for (&index, (_, touched)) in &self.entries {
                let candidate = (*touched, index);
                if !pinned.contains(&index) && unpinned.is_none_or(|best| candidate < best) {
                    unpinned = Some(candidate);
                }
                if fallback.is_none_or(|best| candidate < best) {
                    fallback = Some(candidate);
                }
            }
            let Some((_, index)) = unpinned.or(fallback) else {
                break;
            };
            if let Some((value, _)) = self.entries.remove(&index) {
                evicted.push(value);
            }
        }

        evicted
    }
}
