//! Persistent, bounded, privacy-preserving LRU disk cache for encoded artwork.
//!
//! Files are stored under the platform cache directory as `<sha256-hex>.img` so
//! server URLs, access tokens, usernames, and media titles never appear on disk.
//! Writes use atomic temp-file renames without `fsync` (expendable cache),
//! mtime touches are throttled for immutable entries, pruning is amortized onto
//! a background thread, and every filesystem error degrades silently to a miss.
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

pub(crate) const MAX_CACHE_BYTES: u64 = 128 * 1024 * 1024;
pub(crate) const MAX_CACHE_FILES: usize = 2_000;
pub(crate) const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const UNTAGGED_JELLYFIN_TTL: Duration = Duration::from_secs(30 * 60);

const TOUCH_INTERVAL: Duration = Duration::from_secs(10 * 60);
const PRUNE_WRITE_INTERVAL: usize = 32;
const STALE_TEMP_AGE: Duration = Duration::from_secs(10 * 60);
const FUTURE_MTIME_GRACE: Duration = Duration::from_secs(5);
const KEY_VERSION: &[u8] = b"finseerr-art-v1";
const TEMP_PREFIX: &str = ".tmp-";
const TEMP_SUFFIX: &str = ".part";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CacheKey(String);

impl CacheKey {
    pub(crate) fn file_name(&self) -> String {
        format!("{}.img", self.0)
    }

    #[cfg(test)]
    pub(crate) fn hex(&self) -> &str {
        &self.0
    }
}

fn push_field(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    buf.extend_from_slice(bytes);
}

/// Derive a hashed cache key for a Jellyfin artwork request without exposing
/// URLs, tokens, usernames, or media titles in the key or resulting filename.
pub(crate) fn jellyfin_key(
    account_id: &str,
    item_id: &str,
    kind: &str,
    width: u32,
    tag: Option<&str>,
) -> CacheKey {
    let mut preimage = Vec::with_capacity(128);
    push_field(&mut preimage, KEY_VERSION);
    push_field(&mut preimage, b"jellyfin");
    push_field(&mut preimage, account_id.as_bytes());
    push_field(&mut preimage, item_id.as_bytes());
    push_field(&mut preimage, kind.as_bytes());
    push_field(&mut preimage, &width.to_be_bytes());
    match tag {
        Some(tag) => {
            push_field(&mut preimage, b"tag");
            push_field(&mut preimage, tag.as_bytes());
        }
        None => {
            push_field(&mut preimage, b"untagged");
        }
    }
    CacheKey(sha256_hex(&preimage))
}

/// Derive a hashed cache key for a normalized TMDB artwork path (`t/p/{size}/...`).
pub(crate) fn seerr_key(normalized_path: &str) -> CacheKey {
    let mut preimage = Vec::with_capacity(96);
    push_field(&mut preimage, KEY_VERSION);
    push_field(&mut preimage, b"tmdb");
    push_field(&mut preimage, normalized_path.as_bytes());
    CacheKey(sha256_hex(&preimage))
}

/// Verify that encoded bytes start with a supported static image signature
/// (JPEG, PNG, or WebP) so error pages or corrupt files never poison the cache.
pub(crate) fn is_supported_image(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8, 0xff])
        || data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        || (data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP")
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CacheConfig {
    pub max_bytes: u64,
    pub max_files: usize,
    pub max_entry_bytes: usize,
    pub touch_interval: Duration,
    pub prune_interval: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_bytes: MAX_CACHE_BYTES,
            max_files: MAX_CACHE_FILES,
            max_entry_bytes: MAX_ENTRY_BYTES,
            touch_interval: TOUCH_INTERVAL,
            prune_interval: PRUNE_WRITE_INTERVAL,
        }
    }
}

pub(crate) struct ArtworkDiskCache {
    dir: PathBuf,
    config: CacheConfig,
    writes_since_prune: AtomicUsize,
    pruning: Arc<AtomicBool>,
}

impl ArtworkDiskCache {
    /// Return the process-wide artwork disk cache rooted in the OS cache dir.
    /// Disabled automatically in unit tests so tests remain hermetic.
    pub(crate) fn global() -> Option<&'static Self> {
        if cfg!(test) {
            return None;
        }
        static GLOBAL: OnceLock<Option<ArtworkDiskCache>> = OnceLock::new();
        GLOBAL
            .get_or_init(|| {
                let dir = default_cache_dir()?;
                fs::create_dir_all(&dir).ok()?;
                Some(Self::at(dir))
            })
            .as_ref()
    }

    pub(crate) fn at(dir: PathBuf) -> Self {
        Self::with_config(dir, CacheConfig::default())
    }

    pub(crate) fn with_config(dir: PathBuf, config: CacheConfig) -> Self {
        // Short sessions may never reach the normal write threshold. Recheck
        // existing caches on the first write after a restart.
        let writes = if config.prune_interval > 0
            && fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some())
        {
            config.prune_interval - 1
        } else {
            0
        };
        Self {
            dir,
            config,
            writes_since_prune: AtomicUsize::new(writes),
            pruning: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn path_for(&self, key: &CacheKey) -> PathBuf {
        self.dir.join(key.file_name())
    }

    /// Look up cached artwork bytes.
    ///
    /// - `max_age == None`: immutable entry (tagged Jellyfin or TMDB path); valid
    ///   indefinitely until LRU-evicted, and updates mtime on hit (throttled).
    /// - `max_age == Some(ttl)`: untagged Jellyfin entry; expires once `ttl` has
    ///   elapsed since write, and never refreshes mtime on read so stale artwork
    ///   cannot stay pinned forever.
    pub(crate) fn get(&self, key: &CacheKey, max_age: Option<Duration>) -> Option<Vec<u8>> {
        self.get_at(key, max_age, SystemTime::now())
    }

    fn get_at(
        &self,
        key: &CacheKey,
        max_age: Option<Duration>,
        now: SystemTime,
    ) -> Option<Vec<u8>> {
        let path = self.path_for(key);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let len = meta.len();
        if len == 0 || len > self.config.max_entry_bytes as u64 {
            let _ = fs::remove_file(&path);
            return None;
        }
        let modified = meta.modified().ok();
        if let Some(ttl) = max_age {
            let Some(mtime) = modified else {
                let _ = fs::remove_file(&path);
                return None;
            };
            let age = match now.duration_since(mtime) {
                Ok(elapsed) => elapsed,
                Err(skew) if skew.duration() <= FUTURE_MTIME_GRACE => Duration::ZERO,
                Err(_) => {
                    let _ = fs::remove_file(&path);
                    return None;
                }
            };
            if age >= ttl {
                let _ = fs::remove_file(&path);
                return None;
            }
        }
        let file = fs::File::open(&path).ok()?;
        let limit = self.config.max_entry_bytes as u64;
        let mut buf = Vec::with_capacity((len as usize).min(self.config.max_entry_bytes));
        if file.take(limit + 1).read_to_end(&mut buf).is_err()
            || buf.is_empty()
            || buf.len() > self.config.max_entry_bytes
            || !is_supported_image(&buf)
        {
            let _ = fs::remove_file(&path);
            return None;
        }
        // Only touch immutable entries so TTL-bounded untagged entries expire on schedule.
        if max_age.is_none() {
            let needs_touch = modified.is_none_or(|mtime| {
                now.duration_since(mtime)
                    .is_ok_and(|age| age >= self.config.touch_interval)
            });
            if needs_touch && let Ok(file) = fs::File::options().write(true).open(&path) {
                let _ = file.set_modified(now);
            }
        }
        Some(buf)
    }

    /// Atomically write encoded artwork bytes to disk without `fsync`, and
    /// schedule background LRU pruning every `prune_interval` writes.
    pub(crate) fn put(&self, key: &CacheKey, data: &[u8]) -> bool {
        if data.is_empty() || data.len() > self.config.max_entry_bytes || !is_supported_image(data)
        {
            return false;
        }
        if !self.dir.is_dir() && fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        let dest = self.path_for(key);
        let Ok(mut temp) = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .suffix(TEMP_SUFFIX)
            .tempfile_in(&self.dir)
        else {
            return false;
        };
        if temp.write_all(data).is_err() {
            return false;
        }
        if temp.persist(&dest).is_err() {
            return false;
        }
        let writes = self.writes_since_prune.fetch_add(1, Ordering::Relaxed) + 1;
        if self.config.prune_interval > 0 && writes >= self.config.prune_interval {
            self.schedule_prune();
        }
        true
    }

    fn schedule_prune(&self) {
        if self
            .pruning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        self.writes_since_prune.store(0, Ordering::Relaxed);
        let dir = self.dir.clone();
        let max_bytes = self.config.max_bytes;
        let max_files = self.config.max_files;
        let pruning = Arc::clone(&self.pruning);
        let spawned = std::thread::Builder::new()
            .name("art-cache-prune".into())
            .spawn(move || {
                struct Reset(Arc<AtomicBool>);
                impl Drop for Reset {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _reset = Reset(pruning);
                prune_dir(&dir, max_bytes, max_files, SystemTime::now());
            });
        if spawned.is_err() {
            self.pruning.store(false, Ordering::Release);
        }
    }

    #[cfg(test)]
    pub(crate) fn prune_now(&self) {
        prune_dir(
            &self.dir,
            self.config.max_bytes,
            self.config.max_files,
            SystemTime::now(),
        );
    }

    #[cfg(test)]
    pub(crate) fn is_pruning(&self) -> bool {
        self.pruning.load(Ordering::Acquire)
    }
}

fn default_cache_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    #[cfg(windows)]
    let root = {
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        if !base.is_absolute() {
            return None;
        }
        base.join(crate::ID.product).join("cache")
    };
    #[cfg(target_os = "macos")]
    let root = {
        let base = PathBuf::from(std::env::var_os("HOME")?);
        if !base.is_absolute() {
            return None;
        }
        base.join("Library").join("Caches").join(crate::ID.product)
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let root = {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|h| h.join(".cache"))
            })?;
        base.join("finseerr")
    };
    Some(root.join("artwork-cache"))
}

fn prune_dir(dir: &Path, max_bytes: u64, max_files: usize, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX) {
            if now.duration_since(modified).unwrap_or_default() >= STALE_TEMP_AGE {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if !name
            .strip_suffix(".img")
            .is_some_and(|stem| stem.len() == 64 && stem.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            continue;
        }
        let size = meta.len();
        total_bytes = total_bytes.saturating_add(size);
        files.push((modified, size, path));
    }
    if files.len() <= max_files && total_bytes <= max_bytes {
        return;
    }
    // Keep newest entries first; once either budget would be exceeded, evict all older files.
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    let mut kept_bytes = 0u64;
    let mut kept_files = 0usize;
    let mut evicting = false;
    for (_, size, path) in files {
        if !evicting && kept_files < max_files && kept_bytes.saturating_add(size) <= max_bytes {
            kept_files += 1;
            kept_bytes = kept_bytes.saturating_add(size);
        } else {
            evicting = true;
            let _ = fs::remove_file(&path);
        }
    }
}

/// FIPS 180-4 SHA-256 returning 64 lowercase hexadecimal characters.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for word in h {
        for byte in word.to_be_bytes() {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sample_jpeg(size: usize, fill: u8) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe0];
        out.resize(size.max(4), fill);
        out
    }

    fn sample_png() -> Vec<u8> {
        vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01]
    }

    fn sample_webp() -> Vec<u8> {
        b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec()
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn cache_keys_are_hashed_filenames_without_plaintext_leaks() {
        let jf = jellyfin_key(
            "srv-secret-host:user-token-99",
            "item-secret-title",
            "Primary",
            420,
            Some("tag-v1"),
        );
        let name = jf.file_name();
        assert_eq!(jf.hex().len(), 64);
        assert!(
            jf.hex()
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_eq!(name, format!("{}.img", jf.hex()));
        for forbidden in [
            "srv-secret-host",
            "user-token-99",
            "item-secret-title",
            "Primary",
            "tag-v1",
            "http",
        ] {
            assert!(!name.contains(forbidden));
        }

        // Distinct inputs always hash distinctly, including tagged vs untagged.
        assert_ne!(
            jf,
            jellyfin_key(
                "srv-secret-host:user-token-99",
                "item-secret-title",
                "Primary",
                420,
                Some("tag-v2"),
            )
        );
        assert_ne!(
            jf,
            jellyfin_key(
                "srv-secret-host:user-token-99",
                "item-secret-title",
                "Primary",
                420,
                None,
            )
        );
        assert_ne!(
            jf,
            jellyfin_key(
                "srv-secret-host:user-token-99",
                "item-secret-title",
                "Backdrop",
                420,
                Some("tag-v1"),
            )
        );
        assert_ne!(
            jf,
            jellyfin_key(
                "srv-secret-host:user-token-99",
                "item-secret-title",
                "Primary",
                780,
                Some("tag-v1"),
            )
        );
        let seerr = seerr_key("t/p/w500/secret-poster.jpg");
        assert_eq!(seerr.hex().len(), 64);
        assert!(!seerr.file_name().contains("secret-poster"));
        assert!(!seerr.file_name().contains("tmdb"));
        assert_ne!(seerr, seerr_key("t/p/w780/secret-poster.jpg"));
    }

    #[test]
    fn global_cache_is_disabled_in_unit_tests() {
        assert!(ArtworkDiskCache::global().is_none());
    }

    #[test]
    fn hit_miss_atomic_write_and_corrupt_or_oversized_handling() {
        let dir = tempfile::TempDir::new().unwrap();
        let cache = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                max_bytes: 1024 * 1024,
                max_files: 32,
                max_entry_bytes: 128,
                touch_interval: Duration::from_secs(60),
                prune_interval: 0,
            },
        );

        let jpg_key = jellyfin_key("srv:u", "item1", "Primary", 420, Some("t1"));
        assert!(cache.get(&jpg_key, None).is_none());

        // Valid JPEG, PNG, and WebP are stored atomically with zero leftover temp files.
        let jpg = sample_jpeg(64, 0xaa);
        assert!(cache.put(&jpg_key, &jpg));
        assert_eq!(cache.get(&jpg_key, None).as_deref(), Some(jpg.as_slice()));

        let png_key = seerr_key("t/p/w500/a.png");
        let png = sample_png();
        assert!(cache.put(&png_key, &png));
        assert_eq!(cache.get(&png_key, None).as_deref(), Some(png.as_slice()));

        let webp_key = seerr_key("t/p/w500/b.webp");
        let webp = sample_webp();
        assert!(cache.put(&webp_key, &webp));
        assert_eq!(cache.get(&webp_key, None).as_deref(), Some(webp.as_slice()));

        for entry in fs::read_dir(dir.path()).unwrap().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            assert!(!name.starts_with(TEMP_PREFIX), "leftover temp file {name}");
        }

        // Empty, non-image, and oversized payloads are rejected silently.
        let bad_key = jellyfin_key("srv:u", "bad", "Primary", 420, Some("t"));
        assert!(!cache.put(&bad_key, &[]));
        assert!(!cache.put(&bad_key, b"<html>not an image</html>"));
        assert!(!cache.put(&bad_key, &sample_jpeg(129, 0xbb)));
        assert!(!cache.path_for(&bad_key).exists());

        // Corrupt or empty files on disk are treated as misses and self-healed.
        let corrupt_path = cache.path_for(&bad_key);
        fs::write(&corrupt_path, b"corrupt-bytes").unwrap();
        assert!(cache.get(&bad_key, None).is_none());
        assert!(!corrupt_path.exists());

        fs::write(&corrupt_path, b"").unwrap();
        assert!(cache.get(&bad_key, None).is_none());
        assert!(!corrupt_path.exists());

        // Oversized file planted on disk is also evicted as a miss.
        fs::write(&corrupt_path, sample_jpeg(256, 0xcc)).unwrap();
        assert!(cache.get(&bad_key, None).is_none());
        assert!(!corrupt_path.exists());
    }

    #[test]
    fn unwritable_cache_path_degrades_silently() {
        let dir = tempfile::TempDir::new().unwrap();
        let file_blocking_dir = dir.path().join("not-a-directory");
        fs::write(&file_blocking_dir, b"occupied").unwrap();
        let cache = ArtworkDiskCache::at(file_blocking_dir.join("nested"));
        let key = seerr_key("t/p/w342/poster.jpg");
        assert!(!cache.put(&key, &sample_jpeg(32, 0x11)));
        assert!(cache.get(&key, None).is_none());
    }

    #[test]
    fn untagged_ttl_expires_without_mtime_refresh_and_immutable_touch_is_throttled() {
        let dir = tempfile::TempDir::new().unwrap();
        let cache = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                max_bytes: 1024 * 1024,
                max_files: 32,
                max_entry_bytes: 4096,
                touch_interval: Duration::from_secs(600),
                prune_interval: 0,
            },
        );
        let ttl = Duration::from_secs(1800);
        let t0 = SystemTime::now() - Duration::from_secs(7200);

        let untagged = jellyfin_key("srv:u", "item", "Primary", 420, None);
        let tagged = jellyfin_key("srv:u", "item", "Primary", 420, Some("v1"));
        let payload = sample_jpeg(48, 0x42);
        assert!(cache.put(&untagged, &payload));
        assert!(cache.put(&tagged, &payload));
        set_mtime(&cache.path_for(&untagged), t0);
        set_mtime(&cache.path_for(&tagged), t0);

        // Reading untagged entry mid-TTL succeeds AND must NOT bump its mtime.
        let t_mid = t0 + Duration::from_secs(1200);
        assert_eq!(
            cache.get_at(&untagged, Some(ttl), t_mid).as_deref(),
            Some(payload.as_slice())
        );
        let mtime_after_read = fs::metadata(cache.path_for(&untagged))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(mtime_after_read, t0);

        // Past TTL, untagged entry expires and is removed.
        let t_expired = t0 + Duration::from_secs(1801);
        assert!(cache.get_at(&untagged, Some(ttl), t_expired).is_none());
        assert!(!cache.path_for(&untagged).exists());

        // Immutable entry within touch_interval does NOT update mtime.
        let t_soon = t0 + Duration::from_secs(300);
        assert_eq!(
            cache.get_at(&tagged, None, t_soon).as_deref(),
            Some(payload.as_slice())
        );
        assert_eq!(
            fs::metadata(cache.path_for(&tagged))
                .unwrap()
                .modified()
                .unwrap(),
            t0
        );

        // Immutable entry past touch_interval DOES stay valid AND updates mtime for LRU.
        assert_eq!(
            cache.get_at(&tagged, None, t_expired).as_deref(),
            Some(payload.as_slice())
        );
        let touched = fs::metadata(cache.path_for(&tagged))
            .unwrap()
            .modified()
            .unwrap();
        assert!(touched > t0);
    }

    #[test]
    fn lru_pruning_enforces_byte_and_file_count_caps_and_cleans_stale_temps() {
        let dir = tempfile::TempDir::new().unwrap();
        let cache = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                max_bytes: 250,
                max_files: 3,
                max_entry_bytes: 4096,
                touch_interval: Duration::from_secs(1),
                prune_interval: 0,
            },
        );
        let now = SystemTime::now();
        let k1 = jellyfin_key("srv:u", "1", "Primary", 420, Some("1"));
        let k2 = jellyfin_key("srv:u", "2", "Primary", 420, Some("2"));
        let k3 = jellyfin_key("srv:u", "3", "Primary", 420, Some("3"));
        let k4 = jellyfin_key("srv:u", "4", "Primary", 420, Some("4"));

        // 4 files x 100 bytes = 400 bytes (> max_bytes 250, > max_files 3).
        for (idx, key) in [&k1, &k2, &k3, &k4].into_iter().enumerate() {
            assert!(cache.put(key, &sample_jpeg(100, idx as u8)));
            set_mtime(
                &cache.path_for(key),
                now - Duration::from_secs(400 - (idx as u64) * 60),
            );
        }

        // Plant a stale temp file (should be cleaned) and an unrelated non-.img file (preserved).
        let stale_tmp = dir.path().join(".tmp-orphaned.part");
        fs::write(&stale_tmp, b"partial").unwrap();
        set_mtime(&stale_tmp, now - Duration::from_secs(3600));
        let unrelated = dir.path().join("README.txt");
        fs::write(&unrelated, b"keep me").unwrap();

        // Touch k1 so it becomes the most recently used file.
        assert!(cache.get_at(&k1, None, now).is_some());

        cache.prune_now();

        // Byte cap (250) fits at most 2x100B files: newest are k1 (touched) and k4.
        assert!(cache.path_for(&k1).exists(), "touched LRU entry must stay");
        assert!(cache.path_for(&k4).exists(), "newest entry must stay");
        assert!(!cache.path_for(&k2).exists(), "older entry must be evicted");
        assert!(!cache.path_for(&k3).exists(), "older entry must be evicted");
        assert!(!stale_tmp.exists(), "stale temp file must be removed");
        assert!(unrelated.exists(), "unrelated file must not be touched");

        // Now verify file-count cap independently when byte budget has plenty of room.
        let count_cache = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                max_bytes: 1024 * 1024,
                max_files: 2,
                max_entry_bytes: 4096,
                touch_interval: Duration::from_secs(600),
                prune_interval: 0,
            },
        );
        let k5 = jellyfin_key("srv:u", "5", "Primary", 420, Some("5"));
        assert!(count_cache.put(&k5, &sample_jpeg(16, 5)));
        set_mtime(&count_cache.path_for(&k1), now - Duration::from_secs(300));
        set_mtime(&count_cache.path_for(&k4), now - Duration::from_secs(120));
        set_mtime(&count_cache.path_for(&k5), now - Duration::from_secs(10));
        count_cache.prune_now();

        assert!(!count_cache.path_for(&k1).exists());
        assert!(count_cache.path_for(&k4).exists());
        assert!(count_cache.path_for(&k5).exists());
    }

    #[test]
    fn short_sessions_still_prune_on_restart_and_preserve_unrelated_files() {
        let dir = tempfile::TempDir::new().unwrap();
        let unrelated = dir.path().join("other.img");
        fs::write(&unrelated, b"leave alone").unwrap();
        let old = seerr_key("t/p/w342/old.jpg");
        let new = seerr_key("t/p/w342/new.jpg");
        let prior = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                prune_interval: 0,
                ..CacheConfig::default()
            },
        );
        assert!(prior.put(&old, &sample_jpeg(32, 1)));
        set_mtime(
            &prior.path_for(&old),
            SystemTime::now() - Duration::from_secs(120),
        );

        let cache = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                max_files: 1,
                ..CacheConfig::default()
            },
        );
        assert!(cache.put(&new, &sample_jpeg(32, 2)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while cache.is_pruning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!cache.path_for(&old).exists());
        assert!(cache.path_for(&new).exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn amortized_background_prune_triggers_after_write_interval() {
        let dir = tempfile::TempDir::new().unwrap();
        let cache = ArtworkDiskCache::with_config(
            dir.path().to_path_buf(),
            CacheConfig {
                max_bytes: 1024 * 1024,
                max_files: 2,
                max_entry_bytes: 4096,
                touch_interval: Duration::from_secs(600),
                prune_interval: 4,
            },
        );
        let now = SystemTime::now();
        let keys: Vec<_> = (0..4)
            .map(|i| jellyfin_key("srv:u", &format!("bg-{i}"), "Primary", 420, Some("t")))
            .collect();
        for (i, key) in keys.iter().enumerate() {
            assert!(cache.put(key, &sample_jpeg(32, i as u8)));
            set_mtime(
                &cache.path_for(key),
                now - Duration::from_secs(400 - (i as u64) * 60),
            );
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let img_count = fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".img"))
                .count();
            if img_count <= 2 && !cache.is_pruning() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "background prune did not finish in time (count={img_count})"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
