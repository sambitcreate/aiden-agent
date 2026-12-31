//! Shared store handles, focus guard, snapshot image rendering, and Rune UI chrome for Design Mode
//! canvas frame nodes (`FileNode`, `ComponentNode`, `StylesNode`, `AppNode`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use aiden_core::utf16_len;
use aiden_design_core::app_frame::DESIGN_FRAME_HEADER_PX;
use aiden_design_core::app_frame_errors::DesignAppFrameError;
use aiden_design_core::ready_for_dev::{
    ReadyForDevContext, ReadyForDevStatus, ready_for_dev_stale_summary, ready_for_dev_status,
};
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignGuide};
use aiden_icons::lucide;
use aiden_theme::Scheme;
use aiden_theme::generated::RADII;
use aiden_theme::statics::Cascade;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::{Tone, to_color, to_shadow};
use aiden_ui::space;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{Align, El, Image, ImageCache, LiveRegion, Pixels, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, text};

// ── Canonical re-exports from `canvas_core` and `frame_helpers` ──

pub use crate::canvas_core::comment_geometry::{DESIGN_DEFAULT_WIDTH, FrameScroll};
pub use crate::canvas_core::design_board_client::board_status_for;
pub use crate::canvas_core::element_chip_store::{
    AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ChipRoom, DesignElementChipTicket, ElementChipStore,
};
pub use crate::canvas_core::font_availability::{FontAvailabilityProbe, FontMeasurer, UnavailableFontMeasurer};
pub use crate::canvas_core::measure_geometry::{MeasureBox, PageGeometry};
pub use crate::frame_helpers::app_frame_error_card::{
    AppFrameErrorCardHost, AppFrameErrorCardProps, AppFrameErrorCardState, DesignAppLogs, DesignAppLogsQuery,
    ERROR_CARD_CLAMP_CHARS, ERROR_CARD_LOGS_KEY, ERROR_CARD_MESSAGE_KEY, ERROR_CARD_TOGGLE_KEY, ErrorCardLogs,
    ErrorCardSource, app_frame_error_card, error_card_heading, error_card_message, read_last_log_lines,
};
pub use crate::frame_helpers::app_frame_feedback::{
    FrameFeedback, FrameFeedbackStore, FrameSignalKind, PAGE_ERROR_CLEAR_MS, PAGE_ERROR_REPEAT_MS,
};
pub use crate::frame_helpers::component_snapshots::board_run_key_for;
pub use crate::frame_helpers::frame_probe::{
    FrameCommand, FrameEditEnd, FrameEditStart, FrameEvent, FrameProbe, FrameProbeKind, FrameProbeRegistry, FrameReply,
    FrameRequestId, ProbeRegistrationId, RequestResolution, ScreenRect,
};
pub use crate::frame_helpers::frame_snapshots::{
    ComponentSnapshotKeyInput, ComponentSnapshotStableKeyInput, DESIGN_SNAPSHOT_LIMIT, DESIGN_SNAPSHOT_MAX_TOTAL_BYTES,
    FrameCaptureOutcome, FrameSnapshotCache, FrameSnapshotKey, FrameSnapshotSource, PendingFrameCapture, SnapshotRect,
    SnapshotScheme, begin_frame_snapshot_capture, component_snapshot_key, component_snapshot_stable_key,
    finish_frame_snapshot_capture, resolve_component_frame_snapshot, stable_key_from_component_snapshot_key,
};

/// How long a retiring iframe waits for its snapshot before unmounting anyway.
pub const CAPTURE_FALLBACK_MS: i64 = 1000;

/// Window during which a `window` blur counts as the same focus move as `focusout`.
pub const FOCUS_GUARD_SAME_MOVE_MS: i64 = 250;

/// Shared per-canvas handle to [`FrameSnapshotCache`].
pub type SharedSnapshots = Rc<RefCell<FrameSnapshotCache>>;
/// Shared per-canvas handle to [`FrameFeedbackStore`].
pub type SharedFeedback = Rc<RefCell<FrameFeedbackStore>>;
/// Shared per-canvas handle to [`FrameProbeRegistry`].
pub type SharedProbes = Rc<RefCell<FrameProbeRegistry>>;
/// Shared document-level handle to [`AppFrameFocusGuard`].
pub type SharedFocusGuard = Rc<RefCell<AppFrameFocusGuard>>;

/// One per-canvas bundle of shared stores passed by handle into frame nodes so chips,
/// snapshots, probes, feedback, and focus-guard counts are shared across the whole canvas.
#[derive(Clone)]
pub struct SharedNodeStores {
    pub snapshots: SharedSnapshots,
    pub feedback: SharedFeedback,
    pub probes: SharedProbes,
    pub chips: ElementChipStore,
    pub focus_guard: SharedFocusGuard,
    /// The pages the host runs for this canvas's live frames.
    pub live_pages: super::live_pages::LivePages,
}

impl Default for SharedNodeStores {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedNodeStores {
    /// Creates a fresh canvas-scoped bundle of shared stores.
    #[must_use]
    pub fn new() -> Self {
        Self {
            snapshots: Rc::new(RefCell::new(FrameSnapshotCache::default())),
            feedback: Rc::new(RefCell::new(FrameFeedbackStore::new())),
            probes: Rc::new(RefCell::new(FrameProbeRegistry::new())),
            chips: ElementChipStore::new(),
            focus_guard: Rc::new(RefCell::new(AppFrameFocusGuard::default())),
            live_pages: super::live_pages::LivePages::default(),
        }
    }
}

/// Visually hidden element still exposed to assistive technology (`sr-only`).
pub fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

/// Applies all elevation shadow layers to an element.
pub fn with_shadows(mut e: El, layers: &[aiden_theme::ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(to_shadow(s));
    }
    e
}

/// `aiden-design` URL with `?v=<version>` when `version > 0`.
pub fn with_version(url: &str, version: u64) -> String {
    if version > 0 { format!("{url}?v={version}") } else { url.to_owned() }
}

/// True when `key` is an empty string key (never captures).
pub fn is_empty_snapshot_key(key: &FrameSnapshotKey) -> bool {
    matches!(key, FrameSnapshotKey::String(s) if s.is_empty())
}

// ── Geometry and retiring frame ──

/// Canvas viewport bounds for capture / visibility checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasBounds {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// Converts a [`ScreenRect`] into a [`SnapshotRect`].
#[must_use]
pub fn screen_rect_to_snapshot_rect(rect: ScreenRect) -> SnapshotRect {
    SnapshotRect { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
}

/// Converts a [`ScreenRect`] into a [`MeasureBox`].
#[must_use]
pub fn screen_rect_to_measure_box(rect: ScreenRect) -> MeasureBox {
    MeasureBox::from_xywh(rect.x, rect.y, rect.width, rect.height)
}

/// Converts a [`MeasureBox`] into a [`ScreenRect`].
#[must_use]
pub fn measure_box_to_screen_rect(m: MeasureBox) -> ScreenRect {
    ScreenRect { x: m.left, y: m.top, width: m.width(), height: m.height() }
}

/// True when `rect` has positive size and sits wholly inside `bounds`.
pub fn visible_within(rect: ScreenRect, bounds: CanvasBounds) -> bool {
    rect.width > 0.0
        && rect.height > 0.0
        && rect.x >= bounds.left
        && rect.y >= bounds.top
        && (rect.x + rect.width) <= bounds.right
        && (rect.y + rect.height) <= bounds.bottom
}

/// True when at least half of `rect` sits inside `bounds`.
pub fn half_in_view(rect: ScreenRect, bounds: CanvasBounds) -> bool {
    let area = rect.width * rect.height;
    if area <= 0.0 || !area.is_finite() {
        return false;
    }
    let left = rect.x.max(bounds.left);
    let top = rect.y.max(bounds.top);
    let right = (rect.x + rect.width).min(bounds.right);
    let bottom = (rect.y + rect.height).min(bounds.bottom);
    (right - left).max(0.0) * (bottom - top).max(0.0) >= area / 2.0
}

/// Retiring frame capture state machine (`useRetiringFrame` in `frame-parts.tsx`).
#[derive(Clone, Debug)]
pub struct RetiringFrameState {
    previous_live: bool,
    retiring: bool,
    fallback_due_ms: Option<i64>,
    pending_capture: Option<(String, FrameSnapshotKey, ScreenRect)>,
}

impl RetiringFrameState {
    /// Initial state for a frame starting with `live`.
    pub fn new(live: bool) -> Self {
        Self { previous_live: live, retiring: false, fallback_due_ms: None, pending_capture: None }
    }

    /// Deadline (in ms) for the 1000 ms retiring capture fallback timer, if armed.
    #[must_use]
    pub fn fallback_due_ms(&self) -> Option<i64> {
        self.fallback_due_ms
    }

    /// Updates retiring status when `live` transitions from `true` to `false`.
    /// Returns `Some((frame_id, version, rect))` when a screen capture should be kicked off.
    #[allow(clippy::too_many_arguments, reason = "mirrors TS useRetiringFrame inputs directly")]
    pub fn sync(
        &mut self,
        frame_id: &str,
        version: &FrameSnapshotKey,
        live: bool,
        canvas_visible: bool,
        showing: bool,
        content_rect: Option<ScreenRect>,
        canvas_bounds: CanvasBounds,
        hidden_or_inert: bool,
        now_ms: i64,
    ) -> Option<(String, FrameSnapshotKey, ScreenRect)> {
        if self.previous_live != live {
            self.previous_live = live;
            let should_retire = !live && showing && !is_empty_snapshot_key(version) && canvas_visible;
            self.retiring = should_retire;
            self.fallback_due_ms = None;
            self.pending_capture = None;
            if should_retire {
                if let Some(rect) = content_rect
                    && !hidden_or_inert
                    && visible_within(rect, canvas_bounds)
                {
                    let req = (frame_id.to_owned(), version.clone(), rect);
                    self.pending_capture = Some(req.clone());
                    self.fallback_due_ms = Some(now_ms + CAPTURE_FALLBACK_MS);
                    return Some(req);
                }
                self.retiring = false;
            }
        }
        None
    }

    /// True while the retiring iframe should remain mounted.
    pub fn is_retiring(&self, live: bool, canvas_visible: bool) -> bool {
        self.retiring && !live && canvas_visible
    }

    /// Completes the retiring capture (success or failure).
    pub fn finish(&mut self) {
        self.retiring = false;
        self.fallback_due_ms = None;
        self.pending_capture = None;
    }

    /// Advances the fallback timer; finishes retiring if the 1000 ms cap elapsed.
    pub fn tick(&mut self, now_ms: i64) {
        if let Some(due) = self.fallback_due_ms
            && now_ms >= due
        {
            self.finish();
        }
    }
}

// ── App frame focus guard (S75) ──

/// Opaque per-holder token returned by [`AppFrameFocusGuard::hold`], making [`AppFrameFocusGuard::release`]
/// idempotent per holder so releasing the same holder twice never decrements another holder's lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FocusGuardHoldId(u64);

/// Focus target tracked by the document-level app frame focus guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusTarget {
    Body,
    Control { id: String, disabled: bool, inert: bool },
    AppIframe { frame_id: String, entered: bool },
}

/// Refcounted document-level focus guard (`app-frame-focus-guard.ts`).
#[derive(Clone, Debug, Default)]
pub struct AppFrameFocusGuard {
    next_hold_id: u64,
    holders: HashSet<u64>,
    active: Option<FocusTarget>,
    recent_lost: Option<(FocusTarget, i64)>,
}

impl AppFrameFocusGuard {
    /// Holds the guard for one mounted app/component iframe, returning a unique holder token.
    pub fn hold(&mut self) -> FocusGuardHoldId {
        self.next_hold_id = self.next_hold_id.saturating_add(1);
        let id = self.next_hold_id;
        self.holders.insert(id);
        FocusGuardHoldId(id)
    }

    /// Releases `holder` idempotently; removes the guard when the last active holder leaves.
    pub fn release(&mut self, holder: FocusGuardHoldId) {
        self.holders.remove(&holder.0);
        if self.holders.is_empty() {
            self.recent_lost = None;
        }
    }

    /// Number of currently active holders.
    #[must_use]
    pub fn holder_count(&self) -> usize {
        self.holders.len()
    }

    /// True while at least one app/component frame holds the guard.
    pub fn is_active(&self) -> bool {
        !self.holders.is_empty()
    }

    /// Current active focus target.
    pub fn active(&self) -> FocusTarget {
        self.active.clone().unwrap_or(FocusTarget::Body)
    }

    fn is_guarded(target: &FocusTarget) -> bool {
        matches!(target, FocusTarget::AppIframe { entered: false, .. })
    }

    fn can_take_focus_back(target: &FocusTarget) -> bool {
        matches!(target, FocusTarget::Control { disabled: false, inert: false, .. })
    }

    /// Focuses an Aiden control (such as the composer).
    pub fn focus_control(&mut self, id: impl Into<String>, disabled: bool, inert: bool) {
        self.active = Some(FocusTarget::Control { id: id.into(), disabled, inert });
        self.recent_lost = None;
    }

    /// Focuses an Aiden control and updates the real Rune focus tree via `tx`.
    pub fn focus_control_with_tx(&mut self, id: impl Into<String>, disabled: bool, inert: bool, tx: &mut Tx) {
        let key = id.into();
        self.focus_control(key.clone(), disabled, inert);
        if !disabled && !inert {
            tx.focus(key, false);
        }
    }

    /// Blurs the active control to the body (`focusout` -> `Body`) at `now_ms`.
    pub fn blur_to_body(&mut self, now_ms: i64) {
        let lost = self.active();
        if self.is_active() && !Self::is_guarded(&lost) {
            self.recent_lost = Some((lost, now_ms));
        }
        self.active = Some(FocusTarget::Body);
    }

    /// Blurs the active control to the body and calls `tx.blur()`.
    pub fn blur_to_body_with_tx(&mut self, now_ms: i64, tx: &mut Tx) {
        self.blur_to_body(now_ms);
        tx.blur();
    }

    /// Focuses an app iframe directly (either the page pulling focus or a user focusing an entered frame).
    pub fn focus_iframe(&mut self, frame_id: &str, entered: bool, now_ms: i64) {
        let prev = self.active();
        let next = FocusTarget::AppIframe { frame_id: frame_id.to_owned(), entered };
        self.active = Some(next.clone());
        if !self.is_active() {
            return;
        }
        if !Self::is_guarded(&prev) && prev != FocusTarget::Body {
            self.recent_lost = Some((prev.clone(), now_ms));
        }
        if Self::is_guarded(&next) {
            if prev == FocusTarget::Body {
                let lost = match self.recent_lost.take() {
                    Some((target, at)) if now_ms - at <= FOCUS_GUARD_SAME_MOVE_MS => target,
                    _ => FocusTarget::Body,
                };
                self.settle(&lost);
            } else {
                self.settle(&prev);
            }
        } else {
            self.recent_lost = None;
        }
    }

    /// Focuses an app iframe and applies any focus-guard restoration directly to the Rune focus tree via `tx`.
    pub fn focus_iframe_with_tx(&mut self, frame_id: &str, entered: bool, now_ms: i64, tx: &mut Tx) {
        self.focus_iframe(frame_id, entered, now_ms);
        self.sync_rune_focus(tx);
    }

    /// Handles a Chromium `window` `blur` event at `now_ms` while `active` is an unentered app iframe.
    pub fn on_window_blur(&mut self, now_ms: i64) {
        if !self.is_active() {
            return;
        }
        let lost = match self.recent_lost.take() {
            Some((target, at)) if now_ms - at <= FOCUS_GUARD_SAME_MOVE_MS => target,
            _ => FocusTarget::Body,
        };
        if Self::is_guarded(&self.active()) {
            self.settle(&lost);
        }
    }

    /// Handles a Chromium `window` `blur` event and applies focus restoration to Rune via `tx`.
    pub fn on_window_blur_with_tx(&mut self, now_ms: i64, tx: &mut Tx) {
        self.on_window_blur(now_ms);
        self.sync_rune_focus(tx);
    }

    fn settle(&mut self, lost: &FocusTarget) {
        if Self::can_take_focus_back(lost) {
            self.active = Some(lost.clone());
        } else {
            self.active = Some(FocusTarget::Body);
        }
    }

    fn sync_rune_focus(&self, tx: &mut Tx) {
        match self.active() {
            FocusTarget::Control { id, disabled: false, inert: false } => tx.focus(id, false),
            FocusTarget::AppIframe { frame_id, entered: true } => {
                tx.focus(format!("app-frame-iframe-{frame_id}"), false);
            }
            FocusTarget::Body | FocusTarget::Control { .. } | FocusTarget::AppIframe { entered: false, .. } => {
                tx.blur();
            }
        }
    }
}

// ── Snapshot image decoding & layout guide tiles ──

struct NodeImageCache {
    cache: ImageCache,
    decoded: HashMap<String, Image>,
    grid_tiles: HashMap<u32, Image>,
    fallback: Pixels,
}

impl NodeImageCache {
    fn new() -> Self {
        Self {
            cache: ImageCache::new(Arc::new(|| {})),
            decoded: HashMap::new(),
            grid_tiles: HashMap::new(),
            fallback: Pixels::new(),
        }
    }

    fn pixels_for_data_url(&mut self, data_url: &str) -> Pixels {
        if let Some(img) = self.decoded.get(data_url) {
            return img.pixels().clone();
        }
        if let Some(bytes) = decode_data_url_bytes(data_url) {
            // Bound cache memory so evicted snapshot URLs do not accumulate forever.
            if self.decoded.len() >= DESIGN_SNAPSHOT_LIMIT * 2 {
                self.decoded.clear();
            }
            let img = self.cache.load(bytes);
            let pixels = img.pixels().clone();
            self.decoded.insert(data_url.to_owned(), img);
            return pixels;
        }
        self.fallback.clone()
    }

    fn grid_tile_pixels(&mut self, step_px: u32) -> Pixels {
        let side = step_px.clamp(2, 64);
        if let Some(img) = self.grid_tiles.get(&side) {
            return img.pixels().clone();
        }
        // White 1 px left + 1 px top edge mask tinted via `pixels_tint(line_color)`.
        let mut rgba = vec![0u8; (side as usize) * (side as usize) * 4];
        for x in 0..side as usize {
            let idx = x * 4;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = 255;
        }
        for y in 0..side as usize {
            let idx = (y * side as usize) * 4;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = 255;
        }
        let img = self.cache.rgba(side, side, rgba);
        let pixels = img.pixels().clone();
        self.grid_tiles.insert(side, img);
        pixels
    }
}

thread_local! {
    static NODE_IMAGES: RefCell<NodeImageCache> = RefCell::new(NodeImageCache::new());
}

fn base64_nibble(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_data_url_bytes(data_url: &str) -> Option<Vec<u8>> {
    let rest = data_url.strip_prefix("data:")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    if !matches!(mime, "image/png" | "image/jpeg" | "image/webp" | "image/gif") || payload.is_empty() {
        return None;
    }
    let clean: Vec<u8> = payload.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = base64_nibble(chunk[0])?;
        let b = base64_nibble(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = base64_nibble(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = base64_nibble(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

/// A picture fitted whole inside its frame (`object-contain`), named `title`.
pub fn contained_image_el(key: impl Into<String>, title: &str, data_url: &str) -> El {
    let pixels = NODE_IMAGES.with(|cell| cell.borrow_mut().pixels_for_data_url(data_url));
    el().key(key.into()).role("img").label(title.to_owned()).w_full().h_full().pixels_fit(&pixels, SurfaceFit::Fit)
}

/// Renders a decoded data-URL snapshot as a real Rune image element with cover+top fit
/// (`object-cover object-top`), never placing the URL in `.help()`.
pub fn snapshot_image_el(key: impl Into<String>, title: &str, data_url: &str, dim: bool, p: &Pal) -> El {
    let pixels = NODE_IMAGES.with(|cell| cell.borrow_mut().pixels_for_data_url(data_url));
    let mut img = el()
        .key(key.into())
        .role("img")
        .label(title.to_owned())
        .w_full()
        .h_full()
        .fill(p.well)
        .pixels_fit(&pixels, SurfaceFit::Fill)
        .surface_anchor(Align::Center, Align::Start);
    if dim {
        img = img.opacity(0.6);
    }
    img
}

/// Renders a decoded data-URL snapshot at explicit pixel dimensions (used for off-live component cards).
pub fn sized_snapshot_image_el(key: impl Into<String>, data_url: &str, width_px: f32, height_px: f32, p: &Pal) -> El {
    let pixels = NODE_IMAGES.with(|cell| cell.borrow_mut().pixels_for_data_url(data_url));
    el().key(key.into())
        .w(width_px)
        .h(height_px)
        .fill(p.well)
        .pixels_fit(&pixels, SurfaceFit::Fill)
        .surface_anchor(Align::Center, Align::Start)
        .a11y_hidden()
}

// ── Shared Rune UI chrome components ──

/// Shared canvas node outer card chrome (`CanvasNodeChrome`).
#[allow(clippy::too_many_arguments, reason = "matches TS CanvasNodeChrome props")]
pub fn canvas_node_chrome(
    key: impl Into<String>,
    title: &str,
    title_slot: Option<El>,
    status: Option<El>,
    toolbar: Option<El>,
    body: El,
    selected: bool,
    busy: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let header_bg = if selected { p.list_selection } else { p.popover };
    let title_el = title_slot.unwrap_or_else(|| text(title.to_owned()).font(t.strong_plain).color(p.text).truncate());

    let mut trailing = row().items_center().gap(space::S1_5);
    let mut has_trailing = false;
    if let Some(st) = status {
        trailing = trailing.child(st);
        has_trailing = true;
    }
    if let Some(tb) = toolbar {
        trailing = trailing.child(tb);
        has_trailing = true;
    }

    let mut header = row()
        .key(format!("{title}-header"))
        .w_full()
        .h(DESIGN_FRAME_HEADER_PX as f32)
        .px(space::S3)
        .gap(space::S2)
        .items_center()
        .justify_between()
        .corners([RADII.button, RADII.button, 0.0, 0.0])
        .fill(header_bg)
        .child(row().shrink().min_w(0.0).items_center().gap(space::S1_5).child(title_el));

    if has_trailing {
        header = header.child(trailing);
    }

    let mut card = col()
        .key(key.into())
        .role("group")
        .label(title.to_owned())
        .w_full()
        .h_full()
        .radius(RADII.button)
        .fill(p.popover)
        .child(header)
        .child(col().w_full().grow(1.0).min_h(0.0).child(body));

    if busy {
        card = card.opacity(0.6);
    }
    with_shadows(card, p.elevation.control)
}

/// What the canvas puts in a frame's one title row: a field while the frame is renamed, and the
/// frame's own actions (`FrameActions`) after the node's.
#[derive(Default)]
pub struct NodeTitleRow {
    pub title: Option<El>,
    pub actions: Option<El>,
    /// What pressing the title does on the canvas, added to the node's own title.
    pub pressable: Option<Box<dyn FnOnce(El) -> El>>,
}

impl NodeTitleRow {
    /// The title to show: the canvas's field, else the node's `own` title as pressed on the canvas.
    #[must_use]
    pub fn title(title: Option<El>, pressable: Option<Box<dyn FnOnce(El) -> El>>, own: El) -> El {
        match (title, pressable) {
            (Some(title), _) => title,
            (None, Some(press)) => press(own),
            (None, None) => own,
        }
    }

    /// The node's own toolbar with the canvas's actions after it.
    #[must_use]
    pub fn toolbar(actions: Option<El>, own: Option<El>) -> Option<El> {
        match (own, actions) {
            (Some(own), Some(actions)) => Some(row().items_center().gap(space::S0_5).child(own).child(actions)),
            (own, actions) => own.or(actions),
        }
    }
}

/// Skeleton shown when a frame has no live iframe or cached snapshot yet (`FrameSkeleton`).
/// Matches TS `w-2/3`, `w-1/2`, and `mt-2 min-h-0 flex-1` using fractional widths and `space::` tokens.
pub fn frame_skeleton(key: impl Into<String>, title: &str, p: &Pal) -> El {
    col()
        .key(key.into())
        .role("img")
        .label(title.to_owned())
        .w_full()
        .h_full()
        .gap(space::S2)
        .padding(space::S4)
        .child(el().w_frac(2.0 / 3.0).h(space::S3).radius(RADII.pill).fill(p.control).a11y_hidden())
        .child(el().w_frac(0.5).h(space::S3).radius(RADII.pill).fill(p.control).a11y_hidden())
        .child(el().w_full().grow(1.0).min_h(0.0).mt(space::S2).radius(RADII.button).fill(p.control).a11y_hidden())
}

/// Renders the live app frame error card with every button handler typed to an outer host state `S`,
/// routing actions to the `H: AppFrameErrorCardHost` node looked up by `(state_mut)(host, frame_id)`.
#[must_use]
pub fn app_frame_error_card_for<S: 'static, H: AppFrameErrorCardHost + 'static>(
    frame_id: &str,
    state_mut: for<'a> fn(&'a mut S, &str) -> Option<&'a mut H>,
    props: &AppFrameErrorCardProps<'_>,
    state: &AppFrameErrorCardState,
    p: &Pal,
    t: &Type,
) -> El {
    let heading = error_card_heading(props.error);
    let message = error_card_message(props.error);
    let is_long = utf16_len(message) > ERROR_CARD_CLAMP_CHARS;
    let expanded = state.is_expanded(message);
    let clamped = is_long && !expanded;
    let more = match props.error {
        DesignAppFrameError::Page { more, .. } => *more,
        DesignAppFrameError::Load { .. } | DesignAppFrameError::Server { .. } => 0,
    };

    let mut message_el = text(message.to_owned()).key(ERROR_CARD_MESSAGE_KEY).font(t.small).color(p.text).wrap();
    if clamped {
        message_el = message_el.max_lines(6);
    }

    let mut card = col()
        .key("app-frame-error-card")
        .role("group")
        .label(heading)
        .w_full()
        .max_w(448.0)
        // A frame drawn small scrolls its card, so the buttons stay reachable.
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(8.0)
        .padding(12.0)
        .radius(RADII.button)
        .fill(p.status(Tone::Red).surface)
        .child(text(heading).key("app-frame-error-heading").font(t.strong_plain).color(p.text).wrap())
        .child(message_el);

    if is_long {
        let fid = frame_id.to_owned();
        let msg_for_toggle = message.to_owned();
        let toggle_label = if expanded { "Show less" } else { "Show all" };
        card = card.child(
            Button::<S>::new(ERROR_CARD_TOGGLE_KEY, toggle_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .expanded(expanded)
                .on_press(move |host: &mut S, _| {
                    if let Some(h) = state_mut(host, &fid) {
                        h.error_card_state_mut().toggle_expanded(&msg_for_toggle);
                    }
                })
                .build(p, t),
        );
    }

    if more > 0 {
        card = card.child(text(format!("+{more} more")).font(t.small).color(p.text2));
    }

    if matches!(props.error, DesignAppFrameError::Page { .. }) {
        match props.source {
            Some(ErrorCardSource::Found(source_text)) => {
                card = card.child(text(source_text.clone()).font(t.code).color(p.text2).wrap());
            }
            Some(ErrorCardSource::Missing) => {
                card = card.child(text("Source not found in the app's files.").font(t.small).color(p.text2).wrap());
            }
            Some(ErrorCardSource::Pending) | None => {}
        }
    }

    if matches!(props.error, DesignAppFrameError::Server { .. }) {
        match props.logs {
            Some(ErrorCardLogs::Lines(lines)) if !lines.is_empty() => {
                let log_fill = p.popover.alpha(p.popover.a * 0.6);
                let mut region = col()
                    .key(ERROR_CARD_LOGS_KEY)
                    .role("region")
                    .label("Last output")
                    .focusable(true)
                    .focus_default(p)
                    .max_h(160.0)
                    .padding(8.0)
                    .radius(RADII.button)
                    .fill(log_fill)
                    .scroll(ScrollSpec::default());
                for (index, line) in lines.iter().enumerate() {
                    region = region.child(
                        text(line.clone()).key(format!("app-frame-error-log-{index}")).font(t.code).color(p.text2),
                    );
                }
                card = card.child(region);
            }
            Some(ErrorCardLogs::Unseen) => {
                card = card.child(text("Aiden can't see this server's output.").font(t.small).color(p.text2).wrap());
            }
            Some(ErrorCardLogs::Lines(_) | ErrorCardLogs::Loading) | None => {}
        }
    }

    if matches!(props.error, DesignAppFrameError::Page { .. }) {
        card = card.child(text("Reported by the page.").font(t.small).color(p.text2));
    }

    let fid_fix = frame_id.to_owned();
    let fid_copy = frame_id.to_owned();
    let mut actions = row()
        .key("app-frame-error-actions")
        .flex_wrap()
        .gap(8.0)
        .pt(4.0)
        .child(
            Button::<S>::new("app-frame-error-fix", "Fix with Aiden")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |host: &mut S, _| {
                    if let Some(h) = state_mut(host, &fid_fix) {
                        h.on_fix();
                    }
                })
                .build(p, t),
        )
        .child(
            Button::<S>::new("app-frame-error-copy", "Copy")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |host: &mut S, _| {
                    if let Some(h) = state_mut(host, &fid_copy) {
                        h.on_copy();
                    }
                })
                .build(p, t),
        );

    if props.has_reload && matches!(props.error, DesignAppFrameError::Load { .. }) {
        let fid_reload = frame_id.to_owned();
        actions = actions.child(
            Button::<S>::new("app-frame-error-reload", "Reload")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |host: &mut S, _| {
                    if let Some(h) = state_mut(host, &fid_reload) {
                        h.on_reload();
                    }
                })
                .build(p, t),
        );
    }

    if props.has_show_page && !matches!(props.error, DesignAppFrameError::Server { .. }) {
        let fid_show = frame_id.to_owned();
        actions = actions.child(
            Button::<S>::new("app-frame-error-show-page", "Show page")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |host: &mut S, _| {
                    if let Some(h) = state_mut(host, &fid_show) {
                        h.on_show_page();
                    }
                })
                .build(p, t),
        );
    }

    if props.has_retry && matches!(props.error, DesignAppFrameError::Server { .. }) {
        let fid_retry = frame_id.to_owned();
        actions = actions.child(
            Button::<S>::new("app-frame-error-retry", "Retry")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |host: &mut S, _| {
                    if let Some(h) = state_mut(host, &fid_retry) {
                        h.on_retry();
                    }
                })
                .build(p, t),
        );
    }

    card.child(actions)
}

/// Missing workspace file state (`MissingFrame`).
pub fn missing_frame<S: 'static>(
    key_prefix: &str,
    path: Option<&str>,
    label: &str,
    on_remove: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut box_el = col()
        .key(format!("{key_prefix}-missing"))
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .gap(space::S2)
        .padding(space::S4)
        .child(text(label.to_owned()).font(t.strong_plain).color(p.text));
    if let Some(path_str) = path
        && !path_str.is_empty()
    {
        box_el = box_el.child(text(path_str.to_owned()).font(t.small).color(p.text2).truncate());
    }
    box_el.child(
        Button::<S>::new(format!("{key_prefix}-remove"), "Remove frame")
            .variant(Variant::Muted)
            .size(Size::Small)
            .on_press(on_remove)
            .build(p, t),
    )
}

/// Soft semantic Ready for Dev badge (`ReadyForDevBadge`).
pub fn ready_for_dev_badge(
    frame: &DesignFrame,
    last_saved_at_ms: Option<f64>,
    open_comments: usize,
    verbose: bool,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let status = ready_for_dev_status(frame, ReadyForDevContext { last_saved_at_ms, open_comments });
    match status {
        ReadyForDevStatus::None => None,
        ReadyForDevStatus::Ready { marked_by, .. } => {
            let who = if marked_by == DesignAuthor::Aiden { "Aiden" } else { "you" };
            let tooltip = format!("Ready for dev · marked by {who}");
            let label = if verbose { "Ready for dev" } else { "Ready" };
            let ink = p.status(Tone::Green);
            Some(
                row()
                    .key(format!("ready-badge-{}", frame.id))
                    .items_center()
                    .gap(space::S1)
                    .px(space::S2)
                    .py(space::S0_5)
                    .radius(RADII.pill)
                    .fill(ink.surface)
                    .help(tooltip)
                    .child(icon(&lucide::CIRCLE_CHECK, 12.0).color(ink.ink).a11y_hidden())
                    .child(text(label).font(t.small_strong).color(ink.ink)),
            )
        }
        ReadyForDevStatus::Stale { marked_by, reasons, .. } => {
            let who = if marked_by == DesignAuthor::Aiden { "Aiden" } else { "you" };
            let detail = ready_for_dev_stale_summary(&reasons, open_comments);
            let tooltip = if detail.is_empty() {
                format!("Needs re-review · marked ready by {who}")
            } else {
                format!("Needs re-review ({detail}) · marked ready by {who}")
            };
            let label = if verbose { "Needs re-review" } else { "Needs review" };
            let ink = p.status(Tone::Warning);
            Some(
                row()
                    .key(format!("ready-badge-{}", frame.id))
                    .items_center()
                    .gap(space::S1)
                    .px(space::S2)
                    .py(space::S0_5)
                    .radius(RADII.pill)
                    .fill(ink.surface)
                    .help(tooltip)
                    .child(icon(&lucide::CIRCLE_ALERT, 12.0).color(ink.ink).a11y_hidden())
                    .child(text(label).font(t.small_strong).color(ink.ink)),
            )
        }
    }
}

/// Number of columns for a column guide, or `None` for `grid-8`.
pub fn guide_columns(guide: DesignGuide) -> Option<usize> {
    match guide {
        DesignGuide::Columns4 => Some(4),
        DesignGuide::Columns8 => Some(8),
        DesignGuide::Columns12 => Some(12),
        DesignGuide::Grid8 => None,
    }
}

/// Wire name of a layout guide (`"columns-12"`, `"grid-8"`, ...).
pub fn guide_name(guide: DesignGuide) -> &'static str {
    match guide {
        DesignGuide::Columns4 => "columns-4",
        DesignGuide::Columns8 => "columns-8",
        DesignGuide::Columns12 => "columns-12",
        DesignGuide::Grid8 => "grid-8",
    }
}

/// Resolves `--chart-N` (1-based) from `aiden-theme` for the current palette scheme.
#[must_use]
pub fn chart_token_color(chart_index: usize, p: &Pal) -> rune::Color {
    let scheme = if p.dark { Scheme::Dark } else { Scheme::Light };
    Cascade::fallback(scheme).color(&format!("--chart-{chart_index}")).map_or(p.accent, to_color)
}

/// Layout guide overlay drawn over a frame (`LayoutGuide` in `layout-guide.tsx`).
///
/// Column guides tint columns with `--chart-4` at 12% alpha; `grid-8` tiles an 8 px grid in
/// `--chart-1` at 22% alpha.
pub fn layout_guide_view(frame_id: &str, guide: DesignGuide, scale: f64, p: &Pal) -> El {
    let key = format!("design-guide-{frame_id}-{}", guide_name(guide));
    if let Some(cols) = guide_columns(guide) {
        let tint = chart_token_color(4, p).alpha(0.12);
        let gutter = (16.0 * scale) as f32;
        let mut container =
            row().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).px(gutter).gap(gutter).a11y_hidden();
        for idx in 0..cols {
            container = container.child(
                el().key(format!("design-guide-col-{frame_id}-{idx}")).grow(1.0).h_full().fill(tint).a11y_hidden(),
            );
        }
        container
    } else {
        let step = ((8.0 * scale) as f32).max(2.0);
        let line = chart_token_color(1, p).alpha(0.22);
        let tile = NODE_IMAGES.with(|cell| cell.borrow_mut().grid_tile_pixels(step.round() as u32));
        el().key(key)
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .pixels_tile(&tile, [step, step])
            .pixels_tint(line)
            .a11y_hidden()
    }
}

/// Snapshot image or skeleton under an app/component card (`AppFramePicture`).
pub fn app_frame_picture(key_prefix: &str, title: &str, snapshot: Option<&str>, dim: bool, p: &Pal) -> El {
    if let Some(src) = snapshot {
        snapshot_image_el(format!("{key_prefix}-snapshot"), title, src, dim, p)
    } else {
        frame_skeleton(format!("{key_prefix}-skeleton"), title, p)
    }
}

/// Overlay card over a frame's last picture (`AppFrameCard`), with bottom `RADII.button` rounding
/// and overflow clipping matching TS `rounded-b-button overflow-hidden`.
pub fn app_frame_card(key_prefix: &str, title: &str, snapshot: Option<&str>, content: El, p: &Pal) -> El {
    let scrim = p.popover.alpha(0.8);
    let bottom_radii = [0.0, 0.0, RADII.button, RADII.button];
    el().key(format!("{key_prefix}-card"))
        .w_full()
        .h_full()
        .corners(bottom_radii)
        .clip_corners(bottom_radii)
        .fill(p.popover)
        .child(app_frame_picture(key_prefix, title, snapshot, true, p))
        .child(
            col()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .items_center()
                .justify_center()
                .gap(space::S2)
                .padding(space::S4)
                .fill(scrim)
                .child(content),
        )
}

/// Live-region status element for polite announcements (`role="status"`).
pub fn live_announcement(key: impl Into<String>, text_val: &str) -> El {
    sr_only(text(text_val.to_owned()).key(key.into()).role("status").live_region(LiveRegion::Polite))
}

/// Ensures announcing the same string twice still mutates the live region text.
pub fn next_announcement(previous: &str, text_val: &str) -> String {
    if previous == text_val { format!("{text_val}\u{00a0}") } else { text_val.to_owned() }
}

/// Returns a set of whitespace- or separator-delimited tokens (helper for sandbox/allow checks).
pub fn split_tokens(value: &str, sep: char) -> HashSet<String> {
    value.split(sep).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}
