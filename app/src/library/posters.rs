use super::viewport::RowWindow;
use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

pub(super) const MAX_POSTER_WORKERS: usize = 6;
pub(super) const MAX_CACHED_POSTERS: usize = 120;
pub(super) const MAX_RAIL_BACKDROP_WORKERS: usize = 2;
pub(super) const MAX_CACHED_RAIL_BACKDROPS: usize = 20;

#[derive(Debug, Default)]
pub(super) struct PosterPlan {
    /// Deduplicated title indices ordered from highest to lowest fetch priority.
    pub(super) priority_fetch: Vec<usize>,
    /// Indices allowed to remain cached near the viewport or sidebar.
    pub(super) retain: HashSet<usize>,
    /// Actively visible and sidebar-pinned indices evicted only as a last resort.
    pub(super) pinned: HashSet<usize>,
}

/// Plans visible-first poster targets for a virtualized row window (used by `saved_watchlist_grid`).
pub(super) fn plan_window_poster_targets(total_items: usize, window: &RowWindow) -> PosterPlan {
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

    let visible_range = window.item_range(window.visible.clone(), total_items);
    for index in visible_range {
        enqueue(index, true);
    }

    let materialized_range = window.item_range(window.materialized.clone(), total_items);
    for index in materialized_range {
        enqueue(index, false);
    }
    drop(enqueue);

    let keep_range = window.item_range(window.poster_keep.clone(), total_items);
    for index in keep_range {
        plan.retain.insert(index);
    }

    plan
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

    pub(super) fn touch(&mut self, index: usize) -> bool {
        if !self.entries.contains_key(&index) {
            return false;
        }
        let tick = self.next_tick();
        if let Some((_, touched)) = self.entries.get_mut(&index) {
            *touched = tick;
        }
        true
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

    /// Insert `value` into a bounded LRU cache without pruning entries outside
    /// a viewport retain set. Evicts the least recently touched entry once
    /// `capacity` is exceeded, avoiding `pinned` unless no other entry exists.
    pub(super) fn insert_lru(&mut self, index: usize, value: V, pinned: Option<usize>) -> Vec<V> {
        self.failed.remove(&index);
        let tick = self.next_tick();
        let mut evicted = Vec::new();
        if let Some((previous, _)) = self.entries.insert(index, (value, tick)) {
            evicted.push(previous);
        }
        self.evict_excess(&mut evicted, |key| Some(key) == pinned);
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

    pub(super) fn any_value(&self, mut pred: impl FnMut(&V) -> bool) -> bool {
        self.entries.values().any(|(value, _)| pred(value))
    }

    /// A new query renumbers titles. Keep already decoded posters for the
    /// same Jellyfin items, and return only the images the caller must free.
    #[cfg(test)]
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

    /// Remap cached artwork from an old title list to a new one by matching
    /// artwork target keys (e.g. `(account, item_id)`). Returns only values
    /// whose `asset_id` is no longer present anywhere in the rebuilt cache.
    pub(super) fn remap<K, Id, OldKeys, NewKeys>(
        &mut self,
        old_len: usize,
        new_len: usize,
        mut old_keys: impl FnMut(usize) -> OldKeys,
        mut new_keys: impl FnMut(usize) -> NewKeys,
        mut asset_id: impl FnMut(&V) -> Id,
    ) -> Vec<V>
    where
        K: Eq + std::hash::Hash,
        Id: Eq + std::hash::Hash,
        OldKeys: IntoIterator<Item = K>,
        NewKeys: IntoIterator<Item = K>,
        V: Clone,
    {
        let old_entries: Vec<(usize, V, u64)> = self
            .entries
            .drain()
            .map(|(i, (v, tick))| (i, v, tick))
            .collect();
        let mut by_key: HashMap<K, (V, u64)> = HashMap::with_capacity(old_entries.len());
        for (i, v, tick) in &old_entries {
            if *i < old_len {
                for key in old_keys(*i) {
                    by_key.entry(key).or_insert_with(|| (v.clone(), *tick));
                }
            }
        }
        let mut matched = Vec::new();
        for new_idx in 0..new_len {
            for key in new_keys(new_idx) {
                if let Some((v, tick)) = by_key.get(&key) {
                    matched.push((new_idx, v, *tick));
                    break;
                }
            }
        }
        // A single series image may match many episodes. Limit the remapped
        // entries even when no subsequent insert or viewport prune runs.
        if matched.len() > self.capacity {
            matched.select_nth_unstable_by_key(self.capacity, |&(i, _, tick)| {
                (std::cmp::Reverse(tick), i)
            });
            matched.truncate(self.capacity);
        }
        let mut keep = HashMap::with_capacity(matched.len());
        let mut kept_ids = HashSet::new();
        for (i, v, tick) in matched {
            kept_ids.insert(asset_id(v));
            keep.insert(i, (v.clone(), tick));
        }
        let mut evicted = Vec::new();
        let mut dropped_ids = HashSet::new();
        for (_, v, _) in old_entries {
            let id = asset_id(&v);
            if !kept_ids.contains(&id) && dropped_ids.insert(id) {
                evicted.push(v);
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

        self.evict_excess(&mut evicted, |key| pinned.contains(&key));
        evicted
    }

    fn evict_excess(&mut self, evicted: &mut Vec<V>, pinned: impl Fn(usize) -> bool) {
        while self.entries.len() > self.capacity {
            let Some(&index) = self
                .entries
                .iter()
                .min_by_key(|&(&i, &(_, tick))| (pinned(i), tick, i))
                .map(|(index, _)| index)
            else {
                break;
            };
            if let Some((value, _)) = self.entries.remove(&index) {
                evicted.push(value);
            }
        }
    }
}

/// Bounded LRU poster cache keyed by stable entry ID (used for unmatched watchlist cards).
pub(super) struct KeyedPosterCache<K, V> {
    entries: HashMap<K, (V, u64)>,
    failed: HashSet<K>,
    clock: u64,
    capacity: usize,
}

impl<K: Eq + Hash + Clone + Ord, V> KeyedPosterCache<K, V> {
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

    pub(super) fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.entries.get(key).map(|(value, _)| value)
    }

    pub(super) fn contains<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.entries.contains_key(key)
    }

    pub(super) fn is_failed<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.failed.contains(key)
    }

    pub(super) fn mark_failed(&mut self, key: K) {
        self.failed.insert(key);
    }

    pub(super) fn clear_failed(&mut self) {
        self.failed.clear();
    }

    pub(super) fn insert(
        &mut self,
        key: K,
        value: V,
        retain: &HashSet<K>,
        pinned: &HashSet<K>,
    ) -> Vec<V> {
        self.failed.remove(&key);
        let tick = self.next_tick();
        let mut evicted = Vec::new();
        if let Some((previous, _)) = self.entries.insert(key, (value, tick)) {
            evicted.push(previous);
        }
        evicted.extend(self.enforce_bounds(retain, pinned));
        evicted
    }

    pub(super) fn prune(&mut self, retain: &HashSet<K>, pinned: &HashSet<K>) -> Vec<V> {
        let tick = self.next_tick();
        for key in pinned {
            if let Some((_, touched)) = self.entries.get_mut(key) {
                *touched = tick;
            }
        }
        self.enforce_bounds(retain, pinned)
    }

    pub(super) fn clear(&mut self) -> Vec<V> {
        self.failed.clear();
        self.entries.drain().map(|(_, (value, _))| value).collect()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    fn enforce_bounds(&mut self, retain: &HashSet<K>, pinned: &HashSet<K>) -> Vec<V> {
        let mut evicted = Vec::new();
        let drop_outside: Vec<K> = self
            .entries
            .keys()
            .filter(|key| !retain.contains(*key) && !pinned.contains(*key))
            .cloned()
            .collect();
        for key in drop_outside {
            if let Some((value, _)) = self.entries.remove(&key) {
                evicted.push(value);
            }
        }

        while self.entries.len() > self.capacity {
            let mut unpinned: Option<(u64, &K)> = None;
            let mut fallback: Option<(u64, &K)> = None;
            for (key, (_, touched)) in &self.entries {
                let candidate = (*touched, key);
                if !pinned.contains(key) && unpinned.is_none_or(|best| candidate < best) {
                    unpinned = Some(candidate);
                }
                if fallback.is_none_or(|best| candidate < best) {
                    fallback = Some(candidate);
                }
            }
            let Some((_, key)) = unpinned.or(fallback) else {
                break;
            };
            let key = key.clone();
            if let Some((value, _)) = self.entries.remove(&key) {
                evicted.push(value);
            }
        }

        evicted
    }
}
