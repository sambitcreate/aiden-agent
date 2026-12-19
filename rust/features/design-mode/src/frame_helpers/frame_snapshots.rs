//! LRU snapshot cache for off-live design frames (`renderer/design/frame-snapshots.ts`, Phase 6c).
//!
//! Tracks snapshots by `(frame_id, version)` with count and byte-budget LRU eviction,
//! non-touching `peek` / `peek_latest`, monotonic capture stamps, and capture-epoch invalidation
//! when the canvas hides.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use aiden_design_core::app_frame::AppViewport;

/// Default maximum number of snapshots retained simultaneously.
pub const DESIGN_SNAPSHOT_LIMIT: usize = 60;

/// Default maximum total byte/char length across cached snapshot data URLs (24 MiB).
pub const DESIGN_SNAPSHOT_MAX_TOTAL_BYTES: usize = 24 * 1024 * 1024;

/// Cache version key for a frame snapshot (numeric file revision or component key string).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameSnapshotKey {
    /// Numeric revision (file/artifact frames).
    Number(i64),
    /// Structured string key (component cards).
    String(String),
}

impl From<i64> for FrameSnapshotKey {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<String> for FrameSnapshotKey {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for FrameSnapshotKey {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

/// Origin of a cached frame snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameSnapshotSource {
    /// Captured from the visible window.
    Screen,
    /// Rendered offscreen at exact viewport resolution.
    Offscreen,
}

/// Color scheme string (`"light"` | `"dark"`) used in component snapshot keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnapshotScheme {
    /// Light appearance.
    Light,
    /// Dark appearance.
    Dark,
}

impl SnapshotScheme {
    /// Wire string (`"light"` or `"dark"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Inputs for [`component_snapshot_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSnapshotKeyInput<'a> {
    /// Board process run identifier (`"{origin}#{since}"`).
    pub board_run_key: &'a str,
    /// Monotonic save generation for the board's `(workspace_id, app_root)`.
    pub save_gen: u64,
    /// Component card viewport dimensions.
    pub viewport: AppViewport,
    /// Applied Aiden appearance scheme.
    pub app_scheme: SnapshotScheme,
    /// Per-card dark override.
    pub dark: bool,
}

/// Inputs for [`component_snapshot_stable_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSnapshotStableKeyInput<'a> {
    /// Board process run identifier (`"{origin}#{since}"`).
    pub board_run_key: &'a str,
    /// Component card viewport dimensions.
    pub viewport: AppViewport,
    /// Applied Aiden appearance scheme.
    pub app_scheme: SnapshotScheme,
    /// Per-card dark override.
    pub dark: bool,
}

/// Pure snapshot cache key for a component card (6c, S445).
#[must_use]
pub fn component_snapshot_key(input: &ComponentSnapshotKeyInput<'_>) -> String {
    let frame_scheme = if input.dark { "dark" } else { "light" };
    format!(
        "c:{}|g:{}|{}x{}|a:{}|f:{}",
        input.board_run_key,
        input.save_gen,
        input.viewport.width,
        input.viewport.height,
        input.app_scheme.as_str(),
        frame_scheme,
    )
}

/// Save-generation-independent stable visual key for a component card (6c, UI m2).
#[must_use]
pub fn component_snapshot_stable_key(input: &ComponentSnapshotStableKeyInput<'_>) -> String {
    let frame_scheme = if input.dark { "dark" } else { "light" };
    format!(
        "c:{}|{}x{}|a:{}|f:{}",
        input.board_run_key,
        input.viewport.width,
        input.viewport.height,
        input.app_scheme.as_str(),
        frame_scheme,
    )
}

/// Extracts the save-generation-independent stable visual key from a component snapshot key.
#[must_use]
pub fn stable_key_from_component_snapshot_key(key: &FrameSnapshotKey) -> Option<String> {
    let FrameSnapshotKey::String(s) = key else {
        return None;
    };
    let rest = s.strip_prefix("c:")?;
    let g_pos = rest.rfind("|g:")?;
    let board_run_key = &rest[..g_pos];
    if board_run_key.is_empty() {
        return None;
    }
    let after_g = &rest[g_pos + 3..];
    let pipe_pos = after_g.find('|')?;
    let gen_str = &after_g[..pipe_pos];
    if gen_str.is_empty() || !gen_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let tail = &after_g[pipe_pos + 1..];
    // Validate `<digits>x<digits>|a:(light|dark)|f:(light|dark)`.
    let mut parts = tail.split('|');
    let dims = parts.next()?;
    let app_part = parts.next()?;
    let frame_part = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let (w, h) = dims.split_once('x')?;
    if w.is_empty() || h.is_empty() || !w.bytes().all(|b| b.is_ascii_digit()) || !h.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if !matches!(app_part, "a:light" | "a:dark") || !matches!(frame_part, "f:light" | "f:dark") {
        return None;
    }
    Some(format!("c:{board_run_key}|{tail}"))
}

/// Rectangle requested for window capture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapshotRect {
    /// Left X.
    pub x: f64,
    /// Top Y.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// Non-touching read result from [`FrameSnapshotCache::peek`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSnapshotPeek {
    /// Stored PNG data URL.
    pub data_url: String,
    /// Screen vs offscreen capture source.
    pub source: FrameSnapshotSource,
}

/// Non-touching read result from [`FrameSnapshotCache::peek_latest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSnapshotLatest {
    /// Stored version key.
    pub version: FrameSnapshotKey,
    /// Stored PNG data URL.
    pub data_url: String,
    /// Screen vs offscreen capture source.
    pub source: FrameSnapshotSource,
}

/// Opaque listener id for [`FrameSnapshotCache::subscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapshotListenerId(u64);

#[derive(Debug, Clone)]
struct CacheEntry {
    version: FrameSnapshotKey,
    data_url: String,
    source: FrameSnapshotSource,
    bytes: usize,
    order_seq: u64,
}

type SnapshotListener = Rc<dyn Fn()>;

/// LRU frame snapshot cache with count limit, byte budget, monotonic stamps, and capture epochs.
pub struct FrameSnapshotCache {
    limit: usize,
    max_total_bytes: usize,
    entries: HashMap<String, CacheEntry>,
    order_seq: u64,
    total_bytes: usize,
    sequence: u64,
    capture_epoch: u64,
    newest: HashMap<String, u64>,
    next_listener_id: u64,
    listeners: BTreeMap<u64, SnapshotListener>,
}

impl Default for FrameSnapshotCache {
    fn default() -> Self {
        Self::new(DESIGN_SNAPSHOT_LIMIT, DESIGN_SNAPSHOT_MAX_TOTAL_BYTES)
    }
}

impl FrameSnapshotCache {
    /// Creates a cache with explicit entry-count and total-byte caps.
    #[must_use]
    pub fn new(limit: usize, max_total_bytes: usize) -> Self {
        Self {
            limit,
            max_total_bytes,
            entries: HashMap::new(),
            order_seq: 0,
            total_bytes: 0,
            sequence: 0,
            capture_epoch: 0,
            newest: HashMap::new(),
            next_listener_id: 0,
            listeners: BTreeMap::new(),
        }
    }

    fn next_order(&mut self) -> u64 {
        self.order_seq = self.order_seq.saturating_add(1);
        self.order_seq
    }

    fn notify(&self) {
        let snapshot: Vec<SnapshotListener> = self.listeners.values().cloned().collect();
        for listener in snapshot {
            listener();
        }
    }

    /// Non-touching read for target selection so panning/zooming does not mutate LRU order.
    #[must_use]
    pub fn peek(&self, frame_id: &str, version: &FrameSnapshotKey) -> Option<FrameSnapshotPeek> {
        let entry = self.entries.get(frame_id)?;
        if &entry.version != version {
            return None;
        }
        Some(FrameSnapshotPeek { data_url: entry.data_url.clone(), source: entry.source })
    }

    /// Non-touching read of the frame's latest cached entry regardless of version (6c, UI m2).
    #[must_use]
    pub fn peek_latest(&self, frame_id: &str) -> Option<FrameSnapshotLatest> {
        let entry = self.entries.get(frame_id)?;
        Some(FrameSnapshotLatest {
            version: entry.version.clone(),
            data_url: entry.data_url.clone(),
            source: entry.source,
        })
    }

    /// Reads the frame's picture for `version` and promotes it to MRU.
    pub fn get(&mut self, frame_id: &str, version: &FrameSnapshotKey) -> Option<String> {
        let matches = self.entries.get(frame_id).is_some_and(|e| &e.version == version);
        if !matches {
            return None;
        }
        let next_order = self.next_order();
        let entry = self.entries.get_mut(frame_id)?;
        entry.order_seq = next_order;
        Some(entry.data_url.clone())
    }

    /// Total byte length across all stored data URLs.
    #[must_use]
    pub fn byte_size(&self) -> usize {
        self.total_bytes
    }

    /// Allocates a monotonic capture/set/forget stamp.
    pub fn stamp(&mut self, _frame_id: &str) -> u64 {
        self.sequence = self.sequence.saturating_add(1);
        self.sequence
    }

    /// Stores a snapshot if `stamp` is strictly newer than the frame's last keep/forget stamp.
    pub fn set(
        &mut self,
        frame_id: &str,
        version: FrameSnapshotKey,
        data_url: impl Into<String>,
        stamp: Option<u64>,
        source: FrameSnapshotSource,
    ) -> bool {
        let at = stamp.unwrap_or_else(|| self.stamp(frame_id));
        if at <= self.newest.get(frame_id).copied().unwrap_or(0) {
            return false;
        }
        self.newest.insert(frame_id.to_owned(), at);
        if let Some(existing) = self.entries.remove(frame_id) {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes);
        }
        let data_url = data_url.into();
        let bytes = aiden_core::utf16_len(&data_url);
        let order_seq = self.next_order();
        self.entries.insert(frame_id.to_owned(), CacheEntry { version, data_url, source, bytes, order_seq });
        self.total_bytes = self.total_bytes.saturating_add(bytes);

        while self.entries.len() > self.limit || (self.entries.len() > 1 && self.total_bytes > self.max_total_bytes) {
            let oldest_key = self.entries.iter().min_by_key(|(_, entry)| entry.order_seq).map(|(k, _)| k.clone());
            let Some(oldest_key) = oldest_key else {
                break;
            };
            if let Some(oldest) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(oldest.bytes);
            }
        }
        self.notify();
        true
    }

    /// Drops a frame's cached picture and invalidates any in-flight capture started before now.
    pub fn forget(&mut self, frame_id: &str) {
        let stamp = self.stamp(frame_id);
        self.newest.insert(frame_id.to_owned(), stamp);
        let Some(existing) = self.entries.remove(frame_id) else {
            return;
        };
        self.total_bytes = self.total_bytes.saturating_sub(existing.bytes);
        self.notify();
    }

    /// Current capture epoch (bumped when the canvas hides).
    #[must_use]
    pub fn current_capture_epoch(&self) -> u64 {
        self.capture_epoch
    }

    /// Invalidates all in-flight screen captures so hiding the canvas cannot commit occluded pixels.
    pub fn invalidate_in_flight(&mut self) {
        self.capture_epoch = self.capture_epoch.saturating_add(1);
    }

    /// Subscribes to cache mutations.
    pub fn subscribe(&mut self, listener: impl Fn() + 'static) -> SnapshotListenerId {
        self.next_listener_id = self.next_listener_id.saturating_add(1);
        let id = self.next_listener_id;
        self.listeners.insert(id, Rc::new(listener));
        SnapshotListenerId(id)
    }

    /// Unsubscribes a cache listener.
    pub fn unsubscribe(&mut self, id: SnapshotListenerId) {
        self.listeners.remove(&id.0);
    }
}

/// Outcome returned by a window capture IPC call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameCaptureOutcome {
    /// Captured PNG data URL.
    DataUrl(String),
    /// Unavailable or error reply.
    Error(String),
}

/// In-flight screen capture ticket started via [`begin_frame_snapshot_capture`].
#[derive(Debug, Clone, PartialEq)]
pub struct PendingFrameCapture {
    /// Frame id being captured.
    pub frame_id: String,
    /// Target snapshot version.
    pub version: FrameSnapshotKey,
    /// Screen rectangle passed to `designCanvas:capture`.
    pub rect: SnapshotRect,
    /// Monotonic stamp allocated when capture began.
    pub stamp: u64,
    /// Canvas capture epoch when capture began.
    pub epoch: u64,
}

/// Starts a screen capture by stamping the cache and recording the current capture epoch.
pub fn begin_frame_snapshot_capture(
    cache: &mut FrameSnapshotCache,
    frame_id: impl Into<String>,
    version: FrameSnapshotKey,
    rect: SnapshotRect,
) -> PendingFrameCapture {
    let frame_id = frame_id.into();
    let stamp = cache.stamp(&frame_id);
    let epoch = cache.current_capture_epoch();
    PendingFrameCapture { frame_id, version, rect, stamp, epoch }
}

/// Completes a screen capture started by [`begin_frame_snapshot_capture`].
/// Stores the picture only if the capture succeeded, the capture epoch did not change, and
/// `cache.set` accepted the monotonic stamp.
pub fn finish_frame_snapshot_capture(
    cache: &mut FrameSnapshotCache,
    pending: PendingFrameCapture,
    outcome: FrameCaptureOutcome,
) -> Option<String> {
    let FrameCaptureOutcome::DataUrl(data_url) = outcome else {
        return None;
    };
    if cache.current_capture_epoch() != pending.epoch {
        return None;
    }
    if !cache.set(
        &pending.frame_id,
        pending.version,
        data_url.clone(),
        Some(pending.stamp),
        FrameSnapshotSource::Screen,
    ) {
        return None;
    }
    Some(data_url)
}

/// Resolves a component card's snapshot from `cache` with zero per-card retained state (6c, UI m2).
/// Falls back to the frame's latest entry when its stable visual key matches and the card is not skipped.
#[must_use]
pub fn resolve_component_frame_snapshot(
    cache: &FrameSnapshotCache,
    frame_id: &str,
    snapshot_key: Option<&str>,
    stable_visual_key: Option<&str>,
    skipped: bool,
) -> Option<String> {
    let snapshot_key = snapshot_key.filter(|k| !k.is_empty())?;
    let key = FrameSnapshotKey::String(snapshot_key.to_owned());
    if let Some(exact) = cache.peek(frame_id, &key) {
        return Some(exact.data_url);
    }
    let stable = stable_visual_key.filter(|k| !skipped && !k.is_empty())?;
    let latest = cache.peek_latest(frame_id)?;
    if stable_key_from_component_snapshot_key(&latest.version).as_deref() == Some(stable) {
        Some(latest.data_url)
    } else {
        None
    }
}
