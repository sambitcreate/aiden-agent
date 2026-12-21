//! Shared `ImageCache` coordinator (`W4-3`): global decoded-pixel budget ceilings, active-frame
//! and unsubmitted-composer pinning, decompression-bomb limits, gallery thumbnail sizing, and
//! bounded SHA-256 keys for large `data:` URLs.
//!
//! All evicted pixel handles are freed off the UI thread via [`crate::bg_drop`].

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{Clock, SystemClock};
use rune::ImageLimits;

use crate::bg_drop;

/// Global decoded-pixel ceiling while actively viewing/browsing images (`16 MiB`).
pub const ACTIVE_PIXEL_BUDGET_BYTES: usize = 16 * 1024 * 1024;
/// Tighter decoded-pixel ceiling applied on chat/tab switches (`2 MiB`).
pub const TAB_SWITCH_PIXEL_BUDGET_BYTES: usize = 2 * 1024 * 1024;
/// Tighter decoded-pixel ceiling applied when the window settles at rest (`2 MiB`).
pub const REST_PIXEL_BUDGET_BYTES: usize = 2 * 1024 * 1024;

/// Maximum gallery thumbnail display size in points (`<= 480 pt` keeps 2× Retina tiles `<= 960 px`,
/// fitting inside 1024×1024 GPU atlas shelves).
pub const GALLERY_THUMB_MAX_PT: f32 = 480.0;
/// Maximum single/compact gallery tile display size in points (`<= 320 pt`).
pub const GALLERY_SINGLE_MAX_PT: f32 = 320.0;

/// Decompression-bomb side limit per decoded image (`4096 px`).
pub const MAX_DECODE_SIDE_PX: u32 = 4_096;
/// Decompression-bomb total pixel limit (`4096 × 4096 = 16,777,216 px`).
pub const MAX_DECODE_PIXELS: u64 = (MAX_DECODE_SIDE_PX as u64) * (MAX_DECODE_SIDE_PX as u64);
/// Decompression-bomb decoded RGBA8 allocation cap (`64 MiB`).
pub const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
/// Tighter decoded allocation cap for preview thumbnails and snapshots (`32 MiB`).
pub const MAX_THUMB_DECODE_ALLOC_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum encoded image payload accepted before decoding (`32 MiB`).
pub const MAX_ENCODED_IMAGE_BYTES: usize = 32 * 1024 * 1024;
/// Animations exceeding `4 MiB` decoded frames stream rather than decoding every frame eagerly.
pub const STREAM_ANIMATIONS_OVER_BYTES: u64 = 4 * 1024 * 1024;

/// `data:` URLs longer than this byte length are hashed with SHA-256 instead of stored verbatim as
/// map keys.
pub const DATA_URL_HASH_THRESHOLD: usize = 256;

/// Operating ceiling tier for [`ImageBudget::enforce`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetTier {
    /// Active browsing (`16 MiB`).
    Active,
    /// Tab / route / chat switch trim (`2 MiB`).
    TabSwitch,
    /// Idle rest trim (`2 MiB`).
    Rest,
}

impl BudgetTier {
    /// Decoded pixel budget in bytes for this tier.
    #[must_use]
    pub const fn limit_bytes(self) -> usize {
        match self {
            Self::Active => ACTIVE_PIXEL_BUDGET_BYTES,
            Self::TabSwitch => TAB_SWITCH_PIXEL_BUDGET_BYTES,
            Self::Rest => REST_PIXEL_BUDGET_BYTES,
        }
    }
}

/// Logical owner bucket sharing the process-wide [`ImageBudget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImageBucket {
    /// Main shell & transcript/composer attachments (`shell_wiring`).
    Shell,
    /// Live device viewer canvas (`devices`).
    Devices,
    /// Create Images studio gallery & workflow tiles (`create_images`).
    CreateImages,
    /// Offscreen visual snapshot attachments (`turns/visual_snapshots`).
    VisualSnapshots,
}

/// Aggregate snapshot of budgeted decoded image bytes across all buckets (privacy-safe: numeric
/// totals only, zero keys/URLs/paths).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageBudgetStats {
    pub total_bytes: usize,
    pub entry_count: usize,
    pub shell_bytes: usize,
    pub devices_bytes: usize,
    pub create_images_bytes: usize,
    pub visual_snapshots_bytes: usize,
    pub pinned_count: usize,
    pub frame_protected_count: usize,
    pub total_evictions: u64,
}

/// Result of one [`ImageBudget::enforce`] pass.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EvictionReport {
    /// Keys evicted during this pass, grouped as `(bucket, key)` so callers can drop mirror slots.
    pub evicted: Vec<(ImageBucket, String)>,
    pub evicted_bytes: usize,
    pub remaining_bytes: usize,
}

/// Per-load decompression-bomb limits for standard desktop image decodes.
#[must_use]
pub const fn safe_decode_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(MAX_DECODE_SIDE_PX)
        .with_max_pixels(MAX_DECODE_PIXELS)
        .with_max_alloc(MAX_DECODE_ALLOC_BYTES)
        .with_stream_animations_over(STREAM_ANIMATIONS_OVER_BYTES)
}

/// Per-load decompression-bomb limits for gallery thumbnails and offscreen snapshots.
#[must_use]
pub const fn thumbnail_decode_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(MAX_DECODE_SIDE_PX)
        .with_max_pixels(MAX_DECODE_PIXELS)
        .with_max_alloc(MAX_THUMB_DECODE_ALLOC_BYTES)
}

/// Clamps a gallery thumbnail's point size so 2× Retina rasters stay within 1024×1024 GPU atlas
/// shelves (`<= 480 pt` gallery grid, `<= 320 pt` single/compact tile).
#[must_use]
pub fn gallery_thumbnail_pt(single_tile: bool, requested_pt: f32) -> f32 {
    let cap = if single_tile { GALLERY_SINGLE_MAX_PT } else { GALLERY_THUMB_MAX_PT };
    if !requested_pt.is_finite() || requested_pt <= 0.0 {
        return cap;
    }
    requested_pt.clamp(1.0, cap)
}

/// Validates raw RGBA8 dimensions and byte length against decompression-bomb caps before uploading.
#[must_use]
pub fn validate_raw_rgba(width: u32, height: u32, byte_len: usize) -> bool {
    if width == 0 || height == 0 || width > MAX_DECODE_SIDE_PX || height > MAX_DECODE_SIDE_PX {
        return false;
    }
    let pixels = (width as u64).saturating_mul(height as u64);
    if pixels > MAX_DECODE_PIXELS {
        return false;
    }
    let Some(expected) = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    expected as u64 <= MAX_DECODE_ALLOC_BYTES && byte_len == expected
}

/// Estimates decoded pixel + mipmap byte footprint for an RGBA8 image of `width × height` (`~4/3`
/// of mip 0).
#[must_use]
pub fn estimated_decoded_bytes(width: u32, height: u32) -> usize {
    let base = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    base.saturating_add(base / 3)
}

/// Produces a bounded cache key for `source`. `data:` URLs longer than [`DATA_URL_HASH_THRESHOLD`]
/// bytes are hashed with SHA-256 (`data-sha256:<64-hex>`) so multi-megabyte inline data URIs never
/// duplicate in cache maps.
#[must_use]
pub fn cache_key_for_source(source: &str) -> String {
    if source.len() > DATA_URL_HASH_THRESHOLD && source.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
        format!("data-sha256:{}", sha256_hex(source.as_bytes()))
    } else {
        source.to_owned()
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 hex digest (zero extra crate dependencies).
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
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
        for (dst, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(delta);
        }
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for word in h {
        for byte in word.to_be_bytes() {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

struct BudgetEntry {
    bytes: usize,
    last_used_ms: i64,
    seq: u64,
    handle: Option<Box<dyn Any + Send>>,
}

#[derive(Default)]
struct BudgetInner {
    entries: BTreeMap<(ImageBucket, String), BudgetEntry>,
    frame_protected: BTreeMap<ImageBucket, BTreeSet<String>>,
    composer_pinned: BTreeSet<String>,
    total_bytes: usize,
    total_evictions: u64,
    next_seq: u64,
}

/// Shared coordinator accounting decoded pixel memory across every desktop `ImageCache` surface.
pub struct ImageBudget {
    clock: Arc<dyn Clock>,
    inner: Mutex<BudgetInner>,
}

impl Default for ImageBudget {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock::new()))
    }
}

impl ImageBudget {
    /// Creates a coordinator driven by `clock` (`FakeClock` in tests, `SystemClock` in production).
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, inner: Mutex::new(BudgetInner::default()) }
    }

    /// Starts a new frame's protection window across all buckets.
    pub fn begin_frame(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.frame_protected.clear();
    }

    /// Starts a new frame's protection window for a single `bucket` without disturbing other
    /// buckets whose poll/render cadence is independent (e.g., `CreateImages` vs `Devices`).
    pub fn begin_bucket_frame(&self, bucket: ImageBucket) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(set) = inner.frame_protected.get_mut(&bucket) {
            set.clear();
        }
    }

    /// Protects `(bucket, source)` for the current frame so eviction never flickers visible tiles.
    pub fn protect_frame(&self, bucket: ImageBucket, source: &str) {
        let key = cache_key_for_source(source);
        let now = self.clock.now_ms();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.frame_protected.entry(bucket).or_default().insert(key.clone());
        inner.next_seq = inner.next_seq.saturating_add(1);
        let seq = inner.next_seq;
        if let Some(entry) = inner.entries.get_mut(&(bucket, key)) {
            entry.last_used_ms = now;
            entry.seq = seq;
        }
    }

    /// Records `(bucket, source)` and marks it frame-protected in a single lock acquisition.
    pub fn record_and_protect(
        &self,
        bucket: ImageBucket,
        source: &str,
        bytes: usize,
        handle: Option<Box<dyn Any + Send>>,
    ) {
        let key = cache_key_for_source(source);
        let now = self.clock.now_ms();
        let replaced = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.frame_protected.entry(bucket).or_default().insert(key.clone());
            inner.next_seq = inner.next_seq.saturating_add(1);
            let seq = inner.next_seq;
            let prev = inner.entries.insert((bucket, key), BudgetEntry { bytes, last_used_ms: now, seq, handle });
            if let Some(old) = prev {
                inner.total_bytes = inner.total_bytes.saturating_sub(old.bytes).saturating_add(bytes);
                old.handle
            } else {
                inner.total_bytes = inner.total_bytes.saturating_add(bytes);
                None
            }
        };
        if let Some(old_handle) = replaced {
            bg_drop::drop_boxed_off_ui(old_handle);
        }
    }

    /// Pins an unsubmitted composer attachment key so it is never evicted at any tier.
    pub fn pin_composer_attachment(&self, source: &str) {
        let key = cache_key_for_source(source);
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.composer_pinned.insert(key);
    }

    /// Unpins a composer attachment key once submitted or removed.
    pub fn unpin_composer_attachment(&self, source: &str) {
        let key = cache_key_for_source(source);
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.composer_pinned.remove(&key);
    }

    /// Replaces the active set of pinned unsubmitted composer attachment keys.
    pub fn set_composer_attachments<I, S>(&self, sources: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let pinned: BTreeSet<String> = sources.into_iter().map(|s| cache_key_for_source(s.as_ref())).collect();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.composer_pinned = pinned;
    }

    /// Records or updates `(bucket, source)` with `bytes` and an optional owned pixel handle (any
    /// replaced handle is dropped off the UI thread via [`bg_drop`]).
    pub fn record(&self, bucket: ImageBucket, source: &str, bytes: usize, handle: Option<Box<dyn Any + Send>>) {
        let key = cache_key_for_source(source);
        let now = self.clock.now_ms();
        let replaced = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.next_seq = inner.next_seq.saturating_add(1);
            let seq = inner.next_seq;
            let prev = inner.entries.insert((bucket, key), BudgetEntry { bytes, last_used_ms: now, seq, handle });
            if let Some(old) = prev {
                inner.total_bytes = inner.total_bytes.saturating_sub(old.bytes).saturating_add(bytes);
                old.handle
            } else {
                inner.total_bytes = inner.total_bytes.saturating_add(bytes);
                None
            }
        };
        if let Some(old_handle) = replaced {
            bg_drop::drop_boxed_off_ui(old_handle);
        }
    }

    /// Removes one entry and drops any owned handle off the UI thread.
    pub fn remove(&self, bucket: ImageBucket, source: &str) -> bool {
        let key = cache_key_for_source(source);
        let removed = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(set) = inner.frame_protected.get_mut(&bucket) {
                set.remove(&key);
            }
            inner.entries.remove(&(bucket, key)).map(|entry| {
                inner.total_bytes = inner.total_bytes.saturating_sub(entry.bytes);
                entry.handle
            })
        };
        let found = removed.is_some();
        if let Some(Some(handle)) = removed {
            bg_drop::drop_boxed_off_ui(handle);
        }
        found
    }

    /// Clears all non-composer-pinned entries for `bucket` and drops their handles off the UI thread.
    pub fn clear_bucket(&self, bucket: ImageBucket) -> usize {
        let mut handles: Vec<Box<dyn Any + Send>> = Vec::new();
        let cleared = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let keys: Vec<(ImageBucket, String)> = inner
                .entries
                .keys()
                .filter(|(b, k)| *b == bucket && !inner.composer_pinned.contains(k))
                .cloned()
                .collect();
            for key in &keys {
                if let Some(set) = inner.frame_protected.get_mut(&key.0) {
                    set.remove(&key.1);
                }
                if let Some(entry) = inner.entries.remove(key) {
                    inner.total_bytes = inner.total_bytes.saturating_sub(entry.bytes);
                    if let Some(handle) = entry.handle {
                        handles.push(handle);
                    }
                }
            }
            keys.len()
        };
        bg_drop::drop_if_nonempty_off_ui(handles);
        cleared
    }

    /// Enforces `tier`'s global decoded-pixel ceiling by evicting the least-recently-used
    /// unprotected entries across all buckets. Protected active-frame keys and pinned composer
    /// attachments are never evicted. All evicted handles are dropped off the UI thread.
    pub fn enforce(&self, tier: BudgetTier) -> EvictionReport {
        self.enforce_limit(tier.limit_bytes())
    }

    /// Enforces an explicit byte ceiling `limit_bytes` (used by [`Self::enforce`] and tests).
    pub fn enforce_limit(&self, limit_bytes: usize) -> EvictionReport {
        let mut report = EvictionReport::default();
        let mut handles: Vec<Box<dyn Any + Send>> = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            while inner.total_bytes > limit_bytes {
                let victim = inner
                    .entries
                    .iter()
                    .filter(|((bucket, key), _)| {
                        !inner.frame_protected.get(bucket).is_some_and(|set| set.contains(key))
                            && !inner.composer_pinned.contains(key)
                    })
                    .min_by_key(|((bucket, key), entry)| (entry.last_used_ms, entry.seq, *bucket, key.as_str()))
                    .map(|(k, _)| k.clone());
                let Some(victim_key) = victim else {
                    break;
                };
                if let Some(entry) = inner.entries.remove(&victim_key) {
                    inner.total_bytes = inner.total_bytes.saturating_sub(entry.bytes);
                    inner.total_evictions = inner.total_evictions.saturating_add(1);
                    report.evicted_bytes = report.evicted_bytes.saturating_add(entry.bytes);
                    report.evicted.push(victim_key);
                    if let Some(handle) = entry.handle {
                        handles.push(handle);
                    }
                }
            }
            report.remaining_bytes = inner.total_bytes;
        }
        bg_drop::drop_if_nonempty_off_ui(handles);
        report
    }

    /// Returns whether `(bucket, source)` is currently tracked by the coordinator.
    #[must_use]
    pub fn contains(&self, bucket: ImageBucket, source: &str) -> bool {
        let key = cache_key_for_source(source);
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.contains_key(&(bucket, key))
    }

    /// Returns aggregate byte and entry totals across all buckets (privacy-safe).
    #[must_use]
    pub fn stats(&self) -> ImageBudgetStats {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let frame_protected_count: usize = inner.frame_protected.values().map(BTreeSet::len).sum();
        let mut stats = ImageBudgetStats {
            total_bytes: inner.total_bytes,
            entry_count: inner.entries.len(),
            pinned_count: inner.composer_pinned.len(),
            frame_protected_count,
            total_evictions: inner.total_evictions,
            ..ImageBudgetStats::default()
        };
        for ((bucket, _), entry) in &inner.entries {
            match bucket {
                ImageBucket::Shell => stats.shell_bytes = stats.shell_bytes.saturating_add(entry.bytes),
                ImageBucket::Devices => stats.devices_bytes = stats.devices_bytes.saturating_add(entry.bytes),
                ImageBucket::CreateImages => {
                    stats.create_images_bytes = stats.create_images_bytes.saturating_add(entry.bytes);
                }
                ImageBucket::VisualSnapshots => {
                    stats.visual_snapshots_bytes = stats.visual_snapshots_bytes.saturating_add(entry.bytes);
                }
            }
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::FakeClock;
    use std::sync::mpsc;
    use std::thread::ThreadId;
    use std::time::Duration;

    struct DropThreadSpy {
        tx: mpsc::Sender<ThreadId>,
    }

    impl Drop for DropThreadSpy {
        fn drop(&mut self) {
            let _sent = self.tx.send(std::thread::current().id());
        }
    }

    #[test]
    fn sha256_matches_nist_vectors_and_hashes_large_data_urls_only() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        let short_data = "data:image/png;base64,iVBORw0KGgo=";
        assert_eq!(cache_key_for_source(short_data), short_data);

        let long_https = format!("https://example.com/{}", "a".repeat(400));
        assert_eq!(cache_key_for_source(&long_https), long_https);

        let long_data = format!("data:image/png;base64,{}", "A".repeat(400));
        let hashed = cache_key_for_source(&long_data);
        assert!(hashed.starts_with("data-sha256:"));
        assert_eq!(hashed.len(), "data-sha256:".len() + 64);
        assert_eq!(hashed, cache_key_for_source(&long_data));

        let upper_data = format!("DATA:image/png;base64,{}", "B".repeat(400));
        assert!(cache_key_for_source(&upper_data).starts_with("data-sha256:"));
    }

    #[test]
    fn gallery_caps_and_decompression_bomb_limits_bound_pixels() {
        assert_eq!(gallery_thumbnail_pt(false, 900.0), GALLERY_THUMB_MAX_PT);
        assert_eq!(gallery_thumbnail_pt(true, 900.0), GALLERY_SINGLE_MAX_PT);
        assert_eq!(gallery_thumbnail_pt(false, 200.0), 200.0);
        assert_eq!(gallery_thumbnail_pt(true, f32::NAN), GALLERY_SINGLE_MAX_PT);

        assert!(validate_raw_rgba(1920, 1080, 1920 * 1080 * 4));
        assert!(!validate_raw_rgba(0, 100, 0));
        assert!(!validate_raw_rgba(MAX_DECODE_SIDE_PX + 1, 16, (MAX_DECODE_SIDE_PX as usize + 1) * 16 * 4));
        assert!(!validate_raw_rgba(100, 100, 100));

        let limits = safe_decode_limits();
        assert_eq!(limits.max_side(), MAX_DECODE_SIDE_PX);
        assert_eq!(limits.max_pixels(), MAX_DECODE_PIXELS);
        assert_eq!(limits.max_alloc(), MAX_DECODE_ALLOC_BYTES);
        assert_eq!(limits.stream_animations_over(), Some(STREAM_ANIMATIONS_OVER_BYTES));
    }

    #[test]
    fn fake_clock_evicts_lru_across_buckets_while_protecting_frame_and_composer_pins() {
        let clock = Arc::new(FakeClock::new(1_000));
        let budget = ImageBudget::new(clock.clone());
        let mb = 1024 * 1024;

        // Seed 18 MiB across buckets (> 16 MiB active ceiling) in strict FakeClock order.
        let caller = std::thread::current().id();
        let (tx, rx) = mpsc::channel();
        budget.record(ImageBucket::Shell, "old-transcript", 6 * mb, Some(Box::new(DropThreadSpy { tx })));
        clock.advance(1_000);
        budget.record(ImageBucket::Shell, "composer-draft-img", 6 * mb, None);
        budget.pin_composer_attachment("composer-draft-img");
        clock.advance(1_000);
        budget.record(ImageBucket::CreateImages, "visible-tile", 6 * mb, None);
        budget.protect_frame(ImageBucket::CreateImages, "visible-tile");

        // Active enforce (16 MiB) evicts only the oldest unprotected entry (`old-transcript`),
        // dropping its handle off the UI thread.
        let report = budget.enforce(BudgetTier::Active);
        assert_eq!(report.evicted, vec![(ImageBucket::Shell, "old-transcript".to_owned())]);
        assert_eq!(report.evicted_bytes, 6 * mb);
        assert_eq!(report.remaining_bytes, 12 * mb);
        assert!(budget.contains(ImageBucket::Shell, "composer-draft-img"));
        assert!(budget.contains(ImageBucket::CreateImages, "visible-tile"));
        let dropper = rx.recv_timeout(Duration::from_secs(2)).expect("evicted handle dropped off-UI");
        assert_ne!(dropper, caller);

        // Tab switch (2 MiB) still protects active frame & composer pins while frame protection holds.
        let report2 = budget.enforce(BudgetTier::TabSwitch);
        assert!(report2.evicted.is_empty());

        // On next frame, visible tile leaves viewport (`begin_frame`) and gets evicted on TabSwitch,
        // while the unsubmitted composer attachment remains strictly pinned!
        budget.begin_frame();
        let report3 = budget.enforce(BudgetTier::TabSwitch);
        assert_eq!(report3.evicted, vec![(ImageBucket::CreateImages, "visible-tile".to_owned())]);
        assert!(budget.contains(ImageBucket::Shell, "composer-draft-img"));
        assert_eq!(budget.stats().total_bytes, 6 * mb);

        // Once submitted/unpinned, Rest (2 MiB) evicts the composer attachment too.
        budget.unpin_composer_attachment("composer-draft-img");
        let report4 = budget.enforce(BudgetTier::Rest);
        assert_eq!(report4.evicted, vec![(ImageBucket::Shell, "composer-draft-img".to_owned())]);
        assert_eq!(budget.stats().total_bytes, 0);
    }

    #[test]
    fn begin_bucket_frame_unpins_scrolled_off_tiles_under_active_16mib_without_touching_other_buckets() {
        let clock = Arc::new(FakeClock::new(1_000));
        let budget = ImageBudget::new(clock.clone());
        let mb = 1024 * 1024;

        // Devices holds an active 6 MiB live frame protected in its own bucket.
        budget.record_and_protect(ImageBucket::Devices, "device-live-frame", 6 * mb, None);

        // Frame 1 of CreateImages renders tile-1 (6 MiB) and tile-2 (6 MiB) -> 18 MiB total, all protected.
        budget.begin_bucket_frame(ImageBucket::CreateImages);
        clock.advance(100);
        budget.record_and_protect(ImageBucket::CreateImages, "tile-1", 6 * mb, None);
        clock.advance(100);
        budget.record_and_protect(ImageBucket::CreateImages, "tile-2", 6 * mb, None);
        assert!(budget.enforce(BudgetTier::Active).evicted.is_empty());

        // Frame 2 scrolls past tile-1: CreateImages resets only its own bucket and renders tile-2 + tile-3 (6 MiB).
        budget.begin_bucket_frame(ImageBucket::CreateImages);
        clock.advance(100);
        budget.protect_frame(ImageBucket::CreateImages, "tile-2");
        clock.advance(100);
        budget.record_and_protect(ImageBucket::CreateImages, "tile-3", 6 * mb, None);

        // Active (16 MiB) evicts ONLY scrolled-off tile-1 while keeping tile-2, tile-3, and Devices intact.
        let report = budget.enforce(BudgetTier::Active);
        assert_eq!(report.evicted, vec![(ImageBucket::CreateImages, "tile-1".to_owned())]);
        assert!(!budget.contains(ImageBucket::CreateImages, "tile-1"));
        assert!(budget.contains(ImageBucket::CreateImages, "tile-2"));
        assert!(budget.contains(ImageBucket::CreateImages, "tile-3"));
        assert!(budget.contains(ImageBucket::Devices, "device-live-frame"));
    }
}
