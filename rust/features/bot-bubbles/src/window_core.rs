//! Pure helpers for the Bot bubble overlay windows: window options, which
//! displays need an overlay, coordinate mapping for shrink/grow animations,
//! throttling, focus hand-off, rebuild rate limiting, pending transitions, and
//! cover waits. Mirrors `main/windows/bot-bubbles-window-core.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::shared::{BotBubble, BotBubbleHost, BotBubbleRect};

fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayDisplay {
    pub id: i64,
    pub work_area: BotBubbleRect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotBubbleOverlayOptionsInput {
    pub preload: String,
    pub work_area: BotBubbleRect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayWebPreferences {
    pub preload: String,
    pub context_isolation: bool,
    pub node_integration: bool,
    pub sandbox: bool,
    pub background_throttling: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotBubbleOverlayWindowOptions {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub window_type: &'static str,
    pub frame: bool,
    pub transparent: bool,
    pub background_color: &'static str,
    pub has_shadow: bool,
    pub always_on_top: bool,
    pub focusable: bool,
    pub skip_taskbar: bool,
    pub hidden_in_mission_control: bool,
    pub fullscreenable: bool,
    pub resizable: bool,
    pub movable: bool,
    pub minimizable: bool,
    pub maximizable: bool,
    pub show: bool,
    pub web_preferences: OverlayWebPreferences,
}

/// A see-through, click-through panel over one display's work area.
pub fn bot_bubble_overlay_window_options(input: &BotBubbleOverlayOptionsInput) -> BotBubbleOverlayWindowOptions {
    BotBubbleOverlayWindowOptions {
        x: js_round(input.work_area.x) as i64,
        y: js_round(input.work_area.y) as i64,
        width: (js_round(input.work_area.width) as i64).max(1),
        height: (js_round(input.work_area.height) as i64).max(1),
        window_type: "panel",
        frame: false,
        transparent: true,
        background_color: "#00000000",
        has_shadow: false,
        always_on_top: true,
        focusable: false,
        skip_taskbar: true,
        hidden_in_mission_control: true,
        fullscreenable: false,
        resizable: false,
        movable: false,
        minimizable: false,
        maximizable: false,
        show: false,
        web_preferences: OverlayWebPreferences {
            preload: input.preload.clone(),
            context_isolation: true,
            node_integration: false,
            sandbox: true,
            background_throttling: true,
        },
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayThrottlingInput {
    pub has_open_chat: bool,
    pub interactive: bool,
    pub dragging: bool,
    pub transition_active: bool,
}

/// Only disable background throttling on a display overlay while a mini chat is
/// open, the pointer is interacting with/dragging a bubble surface, or a
/// shrink/grow transition is playing.
pub fn should_disable_overlay_background_throttling(input: OverlayThrottlingInput) -> bool {
    input.has_open_chat || input.interactive || input.dragging || input.transition_active
}

/// Displays that hold at least one head; a missing or `None` display id means the primary.
pub fn displays_needing_overlay(
    bubbles: &[BotBubble],
    host: BotBubbleHost,
    displays: &[OverlayDisplay],
    primary_display_id: i64,
) -> HashSet<i64> {
    let mut needed = HashSet::new();
    if host != BotBubbleHost::Overlay {
        return needed;
    }
    let live: HashSet<i64> = displays.iter().map(|d| d.id).collect();
    for bubble in bubbles {
        let id = bubble.placement.display_id.filter(|id| live.contains(id)).unwrap_or(primary_display_id);
        needed.insert(id);
    }
    needed
}

/// The display a head sits on now (a missing display falls back to the primary).
pub fn bubble_display_id(display_id: Option<i64>, displays: &[OverlayDisplay], primary_display_id: i64) -> i64 {
    match display_id {
        Some(id) if displays.iter().any(|d| d.id == id) => id,
        _ => primary_display_id,
    }
}

/// A rect in a window's CSS pixels, in an overlay's own CSS pixels.
pub fn window_rect_to_overlay(
    rect: BotBubbleRect,
    content_bounds: BotBubbleRect,
    overlay_work_area: BotBubbleRect,
    zoom_factor: f64,
) -> BotBubbleRect {
    let zoom = if zoom_factor.is_finite() && zoom_factor > 0.0 { zoom_factor } else { 1.0 };
    BotBubbleRect {
        x: content_bounds.x + rect.x * zoom - overlay_work_area.x,
        y: content_bounds.y + rect.y * zoom - overlay_work_area.y,
        width: rect.width * zoom,
        height: rect.height * zoom,
    }
}

/// The main window's content area in an overlay's coordinates: where a grow animation ends.
pub fn grow_target_rect(content_bounds: BotBubbleRect, overlay_work_area: BotBubbleRect) -> BotBubbleRect {
    BotBubbleRect {
        x: content_bounds.x - overlay_work_area.x,
        y: content_bounds.y - overlay_work_area.y,
        width: content_bounds.width,
        height: content_bounds.height,
    }
}

/// A screen rect clamped to a window's content, for page capture; `None` when nothing is left.
pub fn capture_rect(rect: BotBubbleRect, content_width: f64, content_height: f64) -> Option<BotBubbleRect> {
    let x = js_round(rect.x).max(0.0);
    let y = js_round(rect.y).max(0.0);
    let right = js_round(rect.x + rect.width).min(content_width);
    let bottom = js_round(rect.y + rect.height).min(content_height);
    if right <= x || bottom <= y {
        return None;
    }
    Some(BotBubbleRect { x, y, width: right - x, height: bottom - y })
}

/// Whether pointer events should pass through: only when nothing under it is ours and no head is dragging.
pub fn overlay_ignores_mouse(interactive: bool, dragging: bool) -> bool {
    !interactive && !dragging
}

/// At most this many overlay rebuilds per display in `OVERLAY_REBUILD_WINDOW_MS`.
pub const OVERLAY_REBUILD_LIMIT: usize = 3;
pub const OVERLAY_REBUILD_WINDOW_MS: u64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayRebuildDecision {
    pub allowed: bool,
    pub times: Vec<u64>,
}

/// Record a rebuild at `now`; refused once the display rebuilt too often recently.
pub fn allow_overlay_rebuild(previous: &[u64], now: u64, limit: usize, window_ms: u64) -> OverlayRebuildDecision {
    let mut recent: Vec<u64> = previous.iter().copied().filter(|&time| now.saturating_sub(time) < window_ms).collect();
    if recent.len() >= limit {
        return OverlayRebuildDecision { allowed: false, times: recent };
    }
    recent.push(now);
    OverlayRebuildDecision { allowed: true, times: recent }
}

/// A transition older than this is dropped instead of played late.
pub const TRANSITION_STALE_MS: u64 = 2_000;

/// Transitions wait until the overlay's page says it is listening (its first
/// `overlayInfo`); then the fresh ones play and stale ones are dropped.
#[derive(Clone, Debug)]
pub struct PendingTransitions<T> {
    queue: Vec<(T, u64)>,
    ready: bool,
}

impl<T> Default for PendingTransitions<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PendingTransitions<T> {
    pub fn new() -> Self {
        Self { queue: Vec::new(), ready: false }
    }

    /// Whether the page listens now (a transition offered now is sent at once).
    pub fn listening(&self) -> bool {
        self.ready
    }

    /// Returns the value when it may be sent now, or `None` when it was queued.
    pub fn offer(&mut self, value: T, now: u64) -> Option<T> {
        if self.ready {
            return Some(value);
        }
        self.queue.push((value, now));
        None
    }

    /// The page is listening: everything still fresh, in order.
    pub fn mark_ready(&mut self, now: u64) -> Vec<T> {
        self.ready = true;
        std::mem::take(&mut self.queue)
            .into_iter()
            .filter(|(_, at)| now.saturating_sub(*at) <= TRANSITION_STALE_MS)
            .map(|(value, _)| value)
            .collect()
    }

    /// The page reloaded or crashed: wait for it to listen again.
    pub fn reset(&mut self) {
        self.ready = false;
        self.queue.clear();
    }
}

/// Overlay geometry in its page's CSS pixels.
pub fn overlay_css_size(work_area: BotBubbleRect, zoom_factor: f64) -> (f64, f64) {
    let zoom = if zoom_factor.is_finite() && zoom_factor > 0.0 { zoom_factor } else { 1.0 };
    (work_area.width / zoom, work_area.height / zoom)
}

pub fn scale_rect(rect: BotBubbleRect, zoom_factor: f64) -> BotBubbleRect {
    let zoom = if zoom_factor.is_finite() && zoom_factor > 0.0 { zoom_factor } else { 1.0 };
    BotBubbleRect { x: rect.x / zoom, y: rect.y / zoom, width: rect.width / zoom, height: rect.height / zoom }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyShortcutInput<'a> {
    pub event_type: &'a str,
    pub key: &'a str,
    pub meta: bool,
    pub control: bool,
}

/// Cmd/Ctrl with +, -, =, _, or 0: the zoom shortcuts the overlay ignores.
pub fn is_zoom_shortcut(input: KeyShortcutInput<'_>) -> bool {
    input.event_type == "keyDown" && (input.meta || input.control) && matches!(input.key, "+" | "=" | "-" | "_" | "0")
}

/// How an overlay gives up the keyboard.
pub trait OverlayFocusPort {
    fn is_focused(&self) -> bool;
    fn set_focusable(&mut self, focusable: bool);
    /// Move key-window status off the overlay while it stays on screen; may fail or do nothing.
    fn pass_key_on(&mut self) -> Result<(), String>;
    /// Fallback blur if the overlay is still key window.
    fn blur(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayFocusRelease {
    Idle,
    Passed,
    Blurred,
}

/// The open mini chat closed: the overlay stops taking the keyboard.
pub fn release_overlay_focus(port: &mut dyn OverlayFocusPort) -> OverlayFocusRelease {
    port.set_focusable(false);
    if !port.is_focused() {
        return OverlayFocusRelease::Idle;
    }
    drop(port.pass_key_on());
    if !port.is_focused() {
        return OverlayFocusRelease::Passed;
    }
    port.blur();
    OverlayFocusRelease::Blurred
}

/// Main waits this long for an overlay to show a shrink's still picture before bubbling anyway.
pub const COVER_WAIT_MS: u64 = 250;

struct CoverEntry {
    owner: u64,
    done: bool,
}

struct CoverWaitsInner {
    next: u64,
    entries: HashMap<u64, CoverEntry>,
}

/// Shrinks waiting for their overlay to say the still picture is on screen.
/// Each wait ends when that overlay answers or after `wait_ms`, whichever is
/// first; an answer from any other page is ignored.
#[derive(Clone)]
pub struct CoverWaits {
    state: Arc<(Mutex<CoverWaitsInner>, Condvar)>,
}

/// Time on one steady clock shared by the overlay's waits and gestures.
pub(crate) fn steady_now() -> Duration {
    static CLOCK: std::sync::LazyLock<aiden_core::SystemClock> =
        std::sync::LazyLock::new(aiden_core::SystemClock::default);
    aiden_core::Clock::monotonic(&*CLOCK)
}

impl Default for CoverWaits {
    fn default() -> Self {
        Self::new()
    }
}

pub struct CoverWaitHandle {
    pub cover: u64,
    /// The wait ends `wait_ms` after it started, however late [`Self::wait`] is called.
    deadline: Duration,
    state: Arc<(Mutex<CoverWaitsInner>, Condvar)>,
}

impl Drop for CoverWaitHandle {
    fn drop(&mut self) {
        let (lock, _) = &*self.state;
        lock.lock().unwrap_or_else(PoisonError::into_inner).entries.remove(&self.cover);
    }
}

impl CoverWaitHandle {
    /// Whether the wait is over: the owning overlay answered, or its time ran out.
    pub fn is_settled(&self) -> bool {
        if steady_now() >= self.deadline {
            return true;
        }
        let (lock, _) = &*self.state;
        let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.entries.get(&self.cover).is_none_or(|e| e.done)
    }

    /// Blocks until the owning overlay settles this cover wait or the timeout expires.
    pub fn wait(&self) {
        let (lock, cvar) = &*self.state;
        let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let cover = self.cover;
        let remaining = self.deadline.saturating_sub(steady_now());
        let _answered = cvar
            .wait_timeout_while(guard, remaining, |g| g.entries.get(&cover).is_some_and(|e| !e.done))
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl CoverWaits {
    pub fn new() -> Self {
        Self { state: Arc::new((Mutex::new(CoverWaitsInner { next: 0, entries: HashMap::new() }), Condvar::new())) }
    }

    /// A new wait for the overlay page `owner`.
    pub fn start(&self, owner: u64, wait_ms: u64) -> CoverWaitHandle {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.next += 1;
        let cover = guard.next;
        guard.entries.insert(cover, CoverEntry { owner, done: false });
        CoverWaitHandle {
            cover,
            deadline: steady_now() + Duration::from_millis(wait_ms),
            state: Arc::clone(&self.state),
        }
    }

    /// The page `owner` says `cover` is on screen.
    pub fn settle(&self, cover: u64, owner: u64) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = guard.entries.get_mut(&cover)
            && entry.owner == owner
        {
            entry.done = true;
            cvar.notify_all();
        }
    }
}
