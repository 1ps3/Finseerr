//! Bounded, on-demand chapter thumbnail loading and caching for `Timeline`.
//! Decodes strictly in memory with decompression limits, coalesces rapid hover
//! and drag movement onto a single background worker without polling, guards
//! against stale responses with a monotonic generation counter, and releases
//! evicted or cleared GPUI textures promptly.
use super::Timeline;
use crate::jellyfin::{Server, valid_id};
use gpui::{Context, DevicePixels, RenderImage, Size, Task};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Cursor,
    sync::Arc,
};

pub(super) const MAX_CACHED_THUMBNAILS: usize = 24;
pub(super) const MAX_CACHED_BYTES: usize = 8 * 1024 * 1024;
const MAX_FAILED_INDICES: usize = 128;
const THUMBNAIL_REQUEST_WIDTH: u32 = 320;
const MAX_THUMB_PIXEL_WIDTH: u32 = 320;
const MAX_THUMB_PIXEL_HEIGHT: u32 = 240;
const MAX_DECODE_DIMENSION: u32 = 4096;
const MAX_DECODE_ALLOC_BYTES: u64 = 32 * 1024 * 1024;
const MIN_THUMBNAIL_TRACK_WIDTH: f32 = 136.;
const PREFERRED_CARD_WIDTH: f32 = 192.;
const CARD_HORIZONTAL_PADDING: f32 = 8.;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChapterEntry {
    pub(super) index: usize,
    pub(super) start_seconds: f64,
    pub(super) tag: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CardLayout {
    pub(super) left: f32,
    pub(super) card_width: f32,
    pub(super) thumb_width: f32,
    pub(super) thumb_height: f32,
}

pub(super) fn preview_card_geometry(
    track_width: f32,
    value: f64,
    max: f64,
    image_size: Size<DevicePixels>,
) -> Option<CardLayout> {
    if !track_width.is_finite()
        || track_width < MIN_THUMBNAIL_TRACK_WIDTH
        || !value.is_finite()
        || !max.is_finite()
        || max <= 0.
    {
        return None;
    }
    let card_width = PREFERRED_CARD_WIDTH.min(track_width);
    let thumb_width = (card_width - CARD_HORIZONTAL_PADDING).max(1.);
    let aspect =
        (image_size.width.0.max(1) as f32 / image_size.height.0.max(1) as f32).clamp(4. / 3., 2.4);
    let thumb_height = (thumb_width / aspect).clamp(64., 112.);
    let fraction = (value / max).clamp(0., 1.) as f32;
    let left =
        (track_width * fraction - card_width * 0.5).clamp(0., (track_width - card_width).max(0.));
    Some(CardLayout {
        left,
        card_width,
        thumb_width,
        thumb_height,
    })
}

fn fit_dimensions(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let scale_w = max_width as f64 / width.max(1) as f64;
    let scale_h = max_height as f64 / height.max(1) as f64;
    let scale = scale_w.min(scale_h).min(1.0);
    let target_w = ((width as f64 * scale).round() as u32).clamp(1, max_width);
    let target_h = ((height as f64 * scale).round() as u32).clamp(1, max_height);
    (target_w, target_h)
}

/// Decode JPEG, PNG or WebP chapter thumbnail bytes strictly in memory with
/// dimension/allocation caps, downscaling oversized responses to fit the
/// preview budget and converting RGBA pixels to GPUI's BGRA `RenderImage`.
pub(super) fn decode_thumbnail(bytes: Vec<u8>) -> Option<(Arc<RenderImage>, usize)> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    if !matches!(
        format,
        image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return None;
    }
    let rgba = decoded.to_rgba8();
    let mut pixels = if width > MAX_THUMB_PIXEL_WIDTH || height > MAX_THUMB_PIXEL_HEIGHT {
        let (target_w, target_h) =
            fit_dimensions(width, height, MAX_THUMB_PIXEL_WIDTH, MAX_THUMB_PIXEL_HEIGHT);
        image::imageops::thumbnail(&rgba, target_w, target_h)
    } else {
        rgba
    };
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let byte_len = pixels.as_raw().len();
    let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        pixels
    )]));
    Some((image, byte_len))
}

struct CacheEntry<V> {
    value: V,
    bytes: usize,
    touched: u64,
}

pub(super) struct ThumbnailCache<V> {
    entries: HashMap<usize, CacheEntry<V>>,
    total_bytes: usize,
    clock: u64,
    max_entries: usize,
    max_bytes: usize,
}

impl<V> ThumbnailCache<V> {
    pub(super) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            clock: 0,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    pub(super) fn contains(&self, index: usize) -> bool {
        self.entries.contains_key(&index)
    }

    pub(super) fn get_and_touch(&mut self, index: usize) -> Option<&V> {
        if !self.entries.contains_key(&index) {
            return None;
        }
        let tick = self.next_tick();
        let entry = self.entries.get_mut(&index)?;
        entry.touched = tick;
        Some(&entry.value)
    }

    pub(super) fn insert(
        &mut self,
        index: usize,
        value: V,
        bytes: usize,
        pin: Option<usize>,
    ) -> Vec<V> {
        if bytes > self.max_bytes {
            return vec![value];
        }
        let mut evicted = Vec::new();
        if let Some(previous) = self.entries.remove(&index) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
            evicted.push(previous.value);
        }
        let tick = self.next_tick();
        self.entries.insert(
            index,
            CacheEntry {
                value,
                bytes,
                touched: tick,
            },
        );
        self.total_bytes = self.total_bytes.saturating_add(bytes);

        while self.entries.len() > self.max_entries || self.total_bytes > self.max_bytes {
            let mut unpinned: Option<(u64, usize)> = None;
            let mut fallback: Option<(u64, usize)> = None;
            for (&key, entry) in &self.entries {
                let candidate = (entry.touched, key);
                if Some(key) != pin && unpinned.is_none_or(|best| candidate < best) {
                    unpinned = Some(candidate);
                }
                if fallback.is_none_or(|best| candidate < best) {
                    fallback = Some(candidate);
                }
            }
            let Some((_, victim)) = unpinned.or(fallback) else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                evicted.push(removed.value);
            }
        }
        evicted
    }

    pub(super) fn clear(&mut self) -> Vec<V> {
        self.total_bytes = 0;
        self.entries.drain().map(|(_, entry)| entry.value).collect()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

struct FailedRing {
    set: HashSet<usize>,
    order: VecDeque<usize>,
    capacity: usize,
}

impl FailedRing {
    fn new(capacity: usize) -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    fn contains(&self, index: usize) -> bool {
        self.set.contains(&index)
    }

    fn insert(&mut self, index: usize) {
        if !self.set.insert(index) {
            return;
        }
        if self.order.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.set.remove(&oldest);
        }
        self.order.push_back(index);
    }

    fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.set.len()
    }
}

struct Source {
    server: Server,
    item_id: String,
}

enum Manifest {
    Idle,
    Pending,
    Loading,
    Ready(Vec<ChapterEntry>),
    Unavailable,
}

enum Job {
    Manifest {
        server: Server,
        item_id: String,
    },
    Image {
        server: Server,
        item_id: String,
        index: usize,
        tag: String,
    },
}

pub(super) struct PreviewController {
    generation: u64,
    source: Option<Source>,
    manifest: Manifest,
    desired: Option<usize>,
    worker_running: bool,
    worker: Option<Task<()>>,
    cache: ThumbnailCache<Arc<RenderImage>>,
    failed: FailedRing,
}

fn chapter_for_entries(entries: &[ChapterEntry], seconds: f64) -> Option<&ChapterEntry> {
    if !seconds.is_finite() || seconds < 0. {
        return None;
    }
    let pos = entries.partition_point(|entry| entry.start_seconds <= seconds);
    pos.checked_sub(1).and_then(|i| entries.get(i))
}

impl PreviewController {
    pub(super) fn new() -> Self {
        Self {
            generation: 0,
            source: None,
            manifest: Manifest::Idle,
            desired: None,
            worker_running: false,
            worker: None,
            cache: ThumbnailCache::new(MAX_CACHED_THUMBNAILS, MAX_CACHED_BYTES),
            failed: FailedRing::new(MAX_FAILED_INDICES),
        }
    }

    pub(super) fn set_source(
        &mut self,
        server: Server,
        item_id: String,
        cx: &mut Context<Timeline>,
    ) {
        self.clear(cx);
        if !valid_id(&item_id) {
            return;
        }
        self.source = Some(Source { server, item_id });
    }

    pub(super) fn clear(&mut self, cx: &mut Context<Timeline>) {
        self.generation = self.generation.wrapping_add(1);
        self.source = None;
        self.manifest = Manifest::Idle;
        self.desired = None;
        self.worker_running = false;
        self.worker = None;
        self.failed.clear();
        for image in self.cache.clear() {
            cx.drop_image(image, None);
        }
    }

    pub(super) fn cancel_active(&mut self) {
        self.desired = None;
    }

    pub(super) fn cached_at(&mut self, seconds: f64) -> Option<Arc<RenderImage>> {
        let index = match &self.manifest {
            Manifest::Ready(entries) => chapter_for_entries(entries, seconds)?.index,
            _ => return None,
        };
        self.cache.get_and_touch(index).cloned()
    }

    pub(super) fn request_at(&mut self, seconds: f64, cx: &mut Context<Timeline>) {
        if self.source.is_none() || !seconds.is_finite() || seconds < 0. {
            self.desired = None;
            return;
        }
        match &self.manifest {
            Manifest::Unavailable => {
                self.desired = None;
            }
            Manifest::Idle => {
                self.manifest = Manifest::Pending;
                if !self.worker_running {
                    self.start_worker(cx);
                }
            }
            Manifest::Pending | Manifest::Loading => {}
            Manifest::Ready(entries) => {
                let Some(entry) = chapter_for_entries(entries, seconds) else {
                    self.desired = None;
                    return;
                };
                if entry.tag.is_none() || self.failed.contains(entry.index) {
                    self.desired = None;
                    return;
                }
                if self.cache.get_and_touch(entry.index).is_some() {
                    self.desired = None;
                    return;
                }
                self.desired = Some(entry.index);
                if !self.worker_running {
                    self.start_worker(cx);
                }
            }
        }
    }

    fn desired_entry(&self, current_preview: Option<f64>) -> Option<&ChapterEntry> {
        let seconds = current_preview?;
        let Manifest::Ready(entries) = &self.manifest else {
            return None;
        };
        chapter_for_entries(entries, seconds)
    }

    fn next_job(&mut self, generation: u64, current_preview: Option<f64>) -> Option<Job> {
        if self.generation != generation {
            return None;
        }
        let Some(source) = self.source.as_ref() else {
            self.worker_running = false;
            return None;
        };
        match &self.manifest {
            Manifest::Pending => {
                let job = Job::Manifest {
                    server: source.server.clone(),
                    item_id: source.item_id.clone(),
                };
                self.manifest = Manifest::Loading;
                Some(job)
            }
            Manifest::Ready(entries) => {
                let entry = current_preview
                    .and_then(|seconds| chapter_for_entries(entries, seconds))
                    .or_else(|| {
                        self.desired
                            .and_then(|idx| entries.iter().find(|entry| entry.index == idx))
                    });
                if let Some(entry) = entry
                    && let Some(tag) = entry.tag.as_ref()
                    && !self.cache.contains(entry.index)
                    && !self.failed.contains(entry.index)
                {
                    self.desired = Some(entry.index);
                    return Some(Job::Image {
                        server: source.server.clone(),
                        item_id: source.item_id.clone(),
                        index: entry.index,
                        tag: tag.clone(),
                    });
                }
                self.desired = None;
                self.worker_running = false;
                None
            }
            Manifest::Idle | Manifest::Loading | Manifest::Unavailable => {
                self.desired = None;
                self.worker_running = false;
                None
            }
        }
    }

    pub(super) fn finish_manifest(
        &mut self,
        generation: u64,
        result: Result<Vec<(usize, f64, Option<String>)>, String>,
        current_preview: Option<f64>,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        match result {
            Ok(raw_entries) => {
                let entries: Vec<ChapterEntry> = raw_entries
                    .into_iter()
                    .map(|(index, start_seconds, tag)| ChapterEntry {
                        index,
                        start_seconds,
                        tag,
                    })
                    .collect();
                if entries.is_empty() || !entries.iter().any(|entry| entry.tag.is_some()) {
                    self.manifest = Manifest::Unavailable;
                    self.desired = None;
                    self.worker_running = false;
                    return false;
                }
                self.manifest = Manifest::Ready(entries);
                if let Some(entry) = self.desired_entry(current_preview)
                    && entry.tag.is_some()
                    && !self.cache.contains(entry.index)
                    && !self.failed.contains(entry.index)
                {
                    self.desired = Some(entry.index);
                    return true;
                }
                self.desired = None;
                self.worker_running = false;
                false
            }
            Err(_) => {
                self.manifest = Manifest::Unavailable;
                self.desired = None;
                self.worker_running = false;
                false
            }
        }
    }

    pub(super) fn finish_image(
        &mut self,
        generation: u64,
        index: usize,
        decoded: Option<(Arc<RenderImage>, usize)>,
        current_preview: Option<f64>,
        cx: &mut Context<Timeline>,
    ) -> bool {
        if self.generation != generation {
            if let Some((image, _)) = decoded {
                cx.drop_image(image, None);
            }
            return false;
        }
        let active_index = self.desired_entry(current_preview).map(|entry| entry.index);
        let succeeded = decoded.is_some();
        match decoded {
            Some((image, byte_len)) => {
                let evicted = self.cache.insert(index, image, byte_len, active_index);
                for old in evicted {
                    cx.drop_image(old, None);
                }
                if active_index == Some(index) {
                    cx.notify();
                }
            }
            None => {
                self.failed.insert(index);
            }
        }
        if let Some(entry) = self.desired_entry(current_preview)
            && entry.tag.is_some()
            && !self.cache.contains(entry.index)
            && !self.failed.contains(entry.index)
            && (succeeded || entry.index != index)
        {
            self.desired = Some(entry.index);
            return true;
        }
        self.desired = None;
        self.worker_running = false;
        false
    }

    fn start_worker(&mut self, cx: &mut Context<Timeline>) {
        let generation = self.generation;
        let executor = cx.background_executor().clone();
        self.worker_running = true;
        self.worker = Some(cx.spawn(async move |this, cx| {
            loop {
                let next_job = this
                    .update(cx, |timeline, _| {
                        timeline.previews.next_job(generation, timeline.preview)
                    })
                    .ok()
                    .flatten();
                let Some(job) = next_job else {
                    break;
                };
                match job {
                    Job::Manifest { server, item_id } => {
                        let result = executor
                            .spawn(async move { server.chapter_thumbnails(&item_id) })
                            .await;
                        let keep_going = this
                            .update(cx, |timeline, _| {
                                timeline.previews.finish_manifest(
                                    generation,
                                    result,
                                    timeline.preview,
                                )
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                    Job::Image {
                        server,
                        item_id,
                        index,
                        tag,
                    } => {
                        let decoded = executor
                            .spawn(async move {
                                let raw = server
                                    .chapter_image(
                                        &item_id,
                                        index,
                                        Some(&tag),
                                        THUMBNAIL_REQUEST_WIDTH,
                                    )
                                    .ok()?;
                                decode_thumbnail(raw)
                            })
                            .await;
                        let keep_going = this
                            .update(cx, |timeline, cx| {
                                timeline.previews.finish_image(
                                    generation,
                                    index,
                                    decoded,
                                    timeline.preview,
                                    cx,
                                )
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                }
            }
        }));
    }

    #[cfg(test)]
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(super) fn cached_len(&self) -> usize {
        self.cache.len()
    }

    #[cfg(test)]
    pub(super) fn has_source(&self) -> bool {
        self.source.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 120, 40, 255]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn thumbnail_cache_enforces_entry_and_byte_bounds_and_preserves_pinned_entry() {
        let mut cache = ThumbnailCache::new(3, 100);
        assert!(cache.insert(0, "a", 40, Some(0)).is_empty());
        assert!(cache.insert(1, "b", 40, Some(1)).is_empty());
        // Touch 0 so 1 becomes least recently used.
        assert_eq!(cache.get_and_touch(0), Some(&"a"));
        // Adding 40 bytes pushes total to 120 > 100; evicts LRU unpinned entry 1.
        let evicted = cache.insert(2, "c", 40, Some(2));
        assert_eq!(evicted, vec!["b"]);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 80);

        // Oversized single entry (> max_bytes) is rejected immediately and returned.
        let rejected = cache.insert(3, "huge", 101, Some(3));
        assert_eq!(rejected, vec!["huge"]);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 80);

        // Pinning entry 0 forces eviction of newer entry 2 when budget is exceeded.
        let evicted = cache.insert(4, "d", 40, Some(0));
        assert_eq!(evicted, vec!["c"]);
        assert!(cache.contains(0));
        assert!(cache.contains(4));
        assert!(!cache.contains(2));
    }

    #[test]
    fn failed_ring_is_strictly_bounded_and_retains_most_recent() {
        let mut ring = FailedRing::new(3);
        for index in 0..5 {
            ring.insert(index);
        }
        assert_eq!(ring.len(), 3);
        assert!(!ring.contains(0));
        assert!(!ring.contains(1));
        assert!(ring.contains(2));
        assert!(ring.contains(3));
        assert!(ring.contains(4));
        ring.clear();
        assert_eq!(ring.len(), 0);
    }

    #[test]
    fn decode_thumbnail_downscales_oversized_images_and_rejects_invalid_bytes() {
        assert!(decode_thumbnail(b"not-an-image".to_vec()).is_none());

        let (image, byte_len) = decode_thumbnail(sample_png(640, 360)).unwrap();
        let size = image.size(0);
        assert_eq!(size.width.0, 320);
        assert_eq!(size.height.0, 180);
        assert_eq!(byte_len, 320 * 180 * 4);
        // Verify RGBA [200, 120, 40, 255] was converted to BGRA [40, 120, 200, 255].
        let raw = image.as_bytes(0).unwrap();
        assert_eq!(&raw[..4], &[40, 120, 200, 255]);
    }

    #[test]
    fn chapter_lookup_uses_verified_jellyfin_indices_and_skips_before_first() {
        let entries = vec![
            ChapterEntry {
                index: 4,
                start_seconds: 10.0,
                tag: Some("t4".into()),
            },
            ChapterEntry {
                index: 1,
                start_seconds: 60.0,
                tag: None,
            },
            ChapterEntry {
                index: 7,
                start_seconds: 120.0,
                tag: Some("t7".into()),
            },
        ];
        assert!(chapter_for_entries(&entries, 5.0).is_none());
        assert_eq!(chapter_for_entries(&entries, 10.0).unwrap().index, 4);
        assert_eq!(chapter_for_entries(&entries, 59.9).unwrap().index, 4);
        let untagged = chapter_for_entries(&entries, 80.0).unwrap();
        assert_eq!(untagged.index, 1);
        assert!(untagged.tag.is_none());
        assert_eq!(chapter_for_entries(&entries, 200.0).unwrap().index, 7);
    }

    #[test]
    fn card_geometry_clamps_within_track_and_falls_back_when_narrow() {
        let hd = Size {
            width: DevicePixels(320),
            height: DevicePixels(180),
        };
        assert!(preview_card_geometry(100., 30., 120., hd).is_none());
        assert!(preview_card_geometry(400., 30., 0., hd).is_none());

        let left_edge = preview_card_geometry(400., 0., 120., hd).unwrap();
        assert_eq!(left_edge.left, 0.);
        assert_eq!(left_edge.card_width, 192.);

        let right_edge = preview_card_geometry(400., 120., 120., hd).unwrap();
        assert_eq!(right_edge.left, 400. - 192.);

        let compact = preview_card_geometry(160., 60., 120., hd).unwrap();
        assert_eq!(compact.card_width, 160.);
        assert_eq!(compact.left, 0.);
    }
}
