//! Offscreen snapshot scheduler for off-live-set component cards
//! (`renderer/design/component-snapshots.ts`, Phase 6c, S445/S446).
//!
//! Includes the module-level save-generation store, pure off-live target selector,
//! 96-bit data URL fingerprint, and serialized batch scheduler with debounce, trailing
//! save settle, identical-bytes 1-shot recheck, rendered metadata validation, separate
//! cancel/timeout retry budgets, and immediate live-promotion / unmount cancellation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::component_frame::{COMPONENT_DEFAULT_VIEWPORT, ComponentSnapshotError, ComponentSnapshotResult};
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::schema::{DesignColorScheme, DesignFrame, DesignFrameKind};

use super::frame_snapshots::{
    ComponentSnapshotKeyInput, ComponentSnapshotStableKeyInput, FrameSnapshotCache, FrameSnapshotKey,
    FrameSnapshotSource, SnapshotScheme, component_snapshot_key, component_snapshot_stable_key,
};

pub use crate::canvas_core::live_set::DESIGN_LIVE_MIN_ZOOM;

/// Pan/zoom debounce wait in ms.
pub const COMPONENT_SNAPSHOT_DEBOUNCE_MS: u64 = 150;
/// Trailing wait after the last board save before recapturing in ms.
pub const COMPONENT_SNAPSHOT_SAVE_SETTLE_MS: u64 = 850;
/// Delay before a 1-shot recheck when a save recapture returned identical bytes.
pub const COMPONENT_SNAPSHOT_SAVE_RECHECK_MS: u64 = 1000;
/// Retry backoff after foreign `canceled` / `superseded` errors.
pub const COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS: u64 = 500;
/// Retry backoff after cold-compile `timeout` errors.
pub const COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS: u64 = 1500;
/// Maximum retries for foreign `canceled` / `superseded` errors.
pub const COMPONENT_SNAPSHOT_MAX_RETRIES: u32 = 2;
/// Maximum retries for `timeout` errors.
pub const COMPONENT_SNAPSHOT_MAX_TIMEOUT_RETRIES: u32 = 1;
/// Maximum cards selected per batch.
pub const COMPONENT_SNAPSHOT_MAX_BATCH: usize = 24;

/// Per-`(workspace_id, app_root)` monotonic save generation and timestamp.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BoardSaveState {
    /// Monotonic save generation counter.
    pub generation: u64,
    /// Clock timestamp of the latest save in ms.
    pub last_saved_at: u64,
}

/// Opaque listener id for [`BoardSaveGenerationStore::subscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BoardSaveListenerId(u64);

type BoardSaveListener = Rc<dyn Fn()>;

/// Persistent per-`(workspace_id, app_root)` save generation store (6c, M2/M3).
/// Outlives canvas mounts so saves arriving while unmounted still bump `gen`.
#[derive(Default)]
pub struct BoardSaveGenerationStore {
    generations: HashMap<String, BoardSaveState>,
    version: u64,
    subscribed_to_ipc: bool,
    next_listener: u64,
    listeners: BTreeMap<u64, BoardSaveListener>,
}

impl BoardSaveGenerationStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn key(workspace_id: &str, app_root: &str) -> String {
        format!("{workspace_id}\0{app_root}")
    }

    /// Marks the permanent IPC save subscription active on first enabled mount.
    pub fn ensure_subscribed(&mut self) {
        self.subscribed_to_ipc = true;
    }

    /// Whether the permanent IPC subscription is active.
    #[must_use]
    pub fn is_subscribed(&self) -> bool {
        self.subscribed_to_ipc
    }

    /// Monotonic store version counter.
    #[must_use]
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Records a save event for `(workspace_id, app_root)` at `now_ms`.
    pub fn record_save(&mut self, workspace_id: &str, app_root: &str, now_ms: u64) {
        let key = Self::key(workspace_id, app_root);
        let prev = self.generations.get(&key).copied().unwrap_or_default();
        self.generations
            .insert(key, BoardSaveState { generation: prev.generation.saturating_add(1), last_saved_at: now_ms });
        self.version = self.version.saturating_add(1);
        let snapshot: Vec<BoardSaveListener> = self.listeners.values().cloned().collect();
        for listener in snapshot {
            listener();
        }
    }

    /// Reads the current save state for `(workspace_id, app_root)`.
    #[must_use]
    pub fn save_state(&self, workspace_id: &str, app_root: &str) -> BoardSaveState {
        self.generations.get(&Self::key(workspace_id, app_root)).copied().unwrap_or_default()
    }

    /// Reads the current save generation for `(workspace_id, app_root)`.
    #[must_use]
    pub fn save_gen(&self, workspace_id: &str, app_root: &str) -> u64 {
        self.save_state(workspace_id, app_root).generation
    }

    /// Subscribes to store changes.
    pub fn subscribe(&mut self, listener: impl Fn() + 'static) -> BoardSaveListenerId {
        self.next_listener = self.next_listener.saturating_add(1);
        let id = self.next_listener;
        self.listeners.insert(id, Rc::new(listener));
        BoardSaveListenerId(id)
    }

    /// Unsubscribes a listener.
    pub fn unsubscribe(&mut self, id: BoardSaveListenerId) {
        self.listeners.remove(&id.0);
    }

    /// Resets all save generations and notifies listeners.
    pub fn reset(&mut self) {
        self.subscribed_to_ipc = false;
        self.generations.clear();
        self.version = 0;
        let snapshot: Vec<BoardSaveListener> = self.listeners.values().cloned().collect();
        for listener in snapshot {
            listener();
        }
    }
}

/// Run key identifying one running board process instance, or `None` when not running.
#[must_use]
pub fn board_run_key_for(board: Option<&DesignBoardStatus>) -> Option<String> {
    let board = board?;
    if board.phase != DesignAppPhase::Running {
        return None;
    }
    let origin = board.origin.as_deref().filter(|o| !o.is_empty())?;
    Some(format!("{origin}#{}", board.since))
}

/// Canvas viewport transform `(x, y, zoom)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasViewportTransform {
    /// Pan X in screen px.
    pub x: f64,
    /// Pan Y in screen px.
    pub y: f64,
    /// Zoom factor.
    pub zoom: f64,
}

/// Canvas container size `(w, h)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasViewSize {
    /// Width in screen px.
    pub w: f64,
    /// Height in screen px.
    pub h: f64,
}

/// Eligible off-live component card selected for offscreen snapshotting.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentSnapshotTarget {
    /// Frame id.
    pub frame_id: String,
    /// Owning app root.
    pub app_root: String,
    /// Running board instance key (`"{origin}#{since}"`).
    pub board_run_key: String,
    /// Loopback board origin.
    pub origin: String,
    /// Card viewport dimensions.
    pub viewport: AppViewport,
    /// Applied Aiden appearance scheme.
    pub app_scheme: SnapshotScheme,
    /// Per-card dark override.
    pub dark: bool,
    /// Current save generation.
    pub save_gen: u64,
    /// Timestamp of latest save in ms.
    pub last_saved_at: u64,
    /// Exact snapshot cache key (includes `save_gen`).
    pub key: String,
    /// Save-generation-independent stable visual key.
    pub stable_key: String,
    /// Visible screen area in px^2.
    pub area: f64,
    /// Document order index (tie-breaker).
    pub order: usize,
}

/// Inputs for [`select_off_live_component_targets`].
pub struct SelectOffLiveTargetsInput<'a> {
    /// Canvas frames.
    pub frames: &'a [DesignFrame],
    /// Current pan/zoom transform.
    pub viewport: CanvasViewportTransform,
    /// Visible canvas view size.
    pub view: CanvasViewSize,
    /// Currently live frame ids.
    pub live: &'a HashSet<String>,
    /// Board server snapshot.
    pub board_snapshot: Option<&'a DesignBoardSnapshot>,
    /// Save state lookup by `app_root`.
    pub save_state_of: &'a dyn Fn(&str) -> BoardSaveState,
    /// Applied Aiden appearance scheme.
    pub app_scheme: SnapshotScheme,
    /// Snapshot cache (read non-touchingly via `peek`).
    pub cache: &'a FrameSnapshotCache,
    /// Skipped `frame_id -> key` map.
    pub skipped: &'a HashMap<String, String>,
    /// Previously captured `frame_id -> key` map (prevents eviction recapture loops).
    pub captured_keys: Option<&'a HashMap<String, String>>,
    /// 1-shot forced recapture `frame_id -> key` map.
    pub forced: Option<&'a HashMap<String, String>>,
    /// Feature enabled flag.
    pub enabled: bool,
    /// Canvas hidden flag.
    pub hidden: bool,
}

fn visible_area(frame: &DesignFrame, viewport: CanvasViewportTransform, view: CanvasViewSize) -> f64 {
    let left = (frame.x * viewport.zoom + viewport.x).max(0.0);
    let top = (frame.y * viewport.zoom + viewport.y).max(0.0);
    let right = ((frame.x + frame.w) * viewport.zoom + viewport.x).min(view.w);
    let bottom = ((frame.y + frame.h) * viewport.zoom + viewport.y).min(view.h);
    (right - left).max(0.0) * (bottom - top).max(0.0)
}

/// Pure selector of visible off-live component cards needing an offscreen snapshot (6c, M1/m9/R1-M1/R2-m1).
#[must_use]
pub fn select_off_live_component_targets(input: &SelectOffLiveTargetsInput<'_>) -> Vec<ComponentSnapshotTarget> {
    if !input.enabled || input.hidden || input.viewport.zoom.is_nan() || input.viewport.zoom < DESIGN_LIVE_MIN_ZOOM {
        return Vec::new();
    }

    let mut targets = Vec::new();
    for (order, frame) in input.frames.iter().enumerate() {
        if frame.kind != DesignFrameKind::Component || frame.hidden == Some(true) || input.live.contains(&frame.id) {
            continue;
        }
        let app_root = frame.app_root.as_deref().unwrap_or(".");
        let board = crate::canvas_core::design_board_client::board_status_for(input.board_snapshot, Some(app_root));
        let Some(board_run_key) = board_run_key_for(board) else {
            continue;
        };
        let Some(origin) = board.and_then(|b| b.origin.as_deref()) else {
            continue;
        };
        let area = visible_area(frame, input.viewport, input.view);
        if area <= 0.0 {
            continue;
        }
        let viewport_box = frame.viewport.unwrap_or(COMPONENT_DEFAULT_VIEWPORT);
        let dark = frame.color_scheme == Some(DesignColorScheme::Dark);
        let BoardSaveState { generation: save_gen, last_saved_at } = (input.save_state_of)(app_root);
        let key = component_snapshot_key(&ComponentSnapshotKeyInput {
            board_run_key: &board_run_key,
            save_gen,
            viewport: viewport_box,
            app_scheme: input.app_scheme,
            dark,
        });

        let is_forced = input.forced.and_then(|m| m.get(&frame.id)).is_some_and(|k| k == &key);
        if !is_forced {
            let cached = input.cache.peek(&frame.id, &FrameSnapshotKey::String(key.clone()));
            if cached.as_ref().is_some_and(|c| c.source == FrameSnapshotSource::Offscreen) {
                continue;
            }
            if cached.is_none() && input.captured_keys.and_then(|m| m.get(&frame.id)).is_some_and(|k| k == &key) {
                continue;
            }
        }
        if input.skipped.get(&frame.id).is_some_and(|k| k == &key) {
            continue;
        }

        let stable_key = component_snapshot_stable_key(&ComponentSnapshotStableKeyInput {
            board_run_key: &board_run_key,
            viewport: viewport_box,
            app_scheme: input.app_scheme,
            dark,
        });
        targets.push(ComponentSnapshotTarget {
            frame_id: frame.id.clone(),
            app_root: app_root.to_owned(),
            board_run_key,
            origin: origin.to_owned(),
            viewport: viewport_box,
            app_scheme: input.app_scheme,
            dark,
            save_gen,
            last_saved_at,
            key,
            stable_key,
            area,
            order,
        });
    }

    targets.sort_by(|a, b| b.area.total_cmp(&a.area).then_with(|| a.order.cmp(&b.order)));
    targets.truncate(COMPONENT_SNAPSHOT_MAX_BATCH);
    targets
}

// --- 96-bit fingerprint -----------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct SnapshotFingerprint {
    stable_key: String,
    length: usize,
    hash_a: u32,
    hash_b: u32,
}

fn snapshot_data_url_fingerprint(stable_key: &str, data_url: &str) -> SnapshotFingerprint {
    let mut hash_a: u32 = 0x811c_9dc5;
    let mut hash_b: u32 = 5381;
    let mut utf16_units = 0usize;
    for unit in data_url.encode_utf16() {
        utf16_units += 1;
        let ch = u32::from(unit);
        hash_a = (hash_a ^ ch).wrapping_mul(0x0100_0193);
        hash_b = hash_b.wrapping_shl(5).wrapping_add(hash_b).wrapping_add(ch);
    }
    SnapshotFingerprint { stable_key: stable_key.to_owned(), length: utf16_units, hash_a, hash_b }
}

fn matches_rendered_metadata(
    origin: &str,
    viewport: AppViewport,
    app_scheme: &str,
    frame_dark: bool,
    target: &ComponentSnapshotTarget,
) -> bool {
    origin == target.origin
        && viewport == target.viewport
        && app_scheme == target.app_scheme.as_str()
        && frame_dark == target.dark
}

fn target_retry_key(frame_id: &str, key: &str) -> String {
    format!("{frame_id}\0{key}")
}

// --- Scheduler state machine ------------------------------------------------

/// Reactive props supplied to [`ComponentSnapshotScheduler`].
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentSnapshotProps {
    /// Active chat id.
    pub chat_id: String,
    /// Active workspace id.
    pub workspace_id: String,
    /// Canvas frames.
    pub frames: Vec<DesignFrame>,
    /// Canvas pan/zoom transform.
    pub viewport: CanvasViewportTransform,
    /// Canvas viewport dimensions.
    pub view: CanvasViewSize,
    /// Currently live frame ids.
    pub live: HashSet<String>,
    /// Board snapshot.
    pub board_snapshot: Option<DesignBoardSnapshot>,
    /// Applied Aiden appearance scheme.
    pub app_scheme: SnapshotScheme,
    /// Feature flag.
    pub enabled: bool,
    /// Canvas hidden flag.
    pub hidden: bool,
}

/// Outbound IPC cancel call recorded by [`ComponentSnapshotScheduler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSnapshotCancelCall {
    /// Chat id.
    pub chat_id: String,
    /// Specific frame ids to cancel, or `None` for sender-wide cancellation.
    pub frame_ids: Option<Vec<String>>,
}

/// Outbound capture request emitted by [`ComponentSnapshotScheduler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSnapshotCaptureCall {
    /// Ticket passed back to [`ComponentSnapshotScheduler::complete_capture`].
    pub ticket: u64,
    /// Chat id.
    pub chat_id: String,
    /// Frame id.
    pub frame_id: String,
}

/// Effects returned by scheduler methods (`mount`, `update`, `tick`, `complete_capture`, `unmount`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchedulerEffects {
    /// Cancellation IPC calls to issue immediately.
    pub cancels: Vec<ComponentSnapshotCancelCall>,
    /// Next serialized offscreen capture call to issue (at most one in flight at a time).
    pub capture: Option<ComponentSnapshotCaptureCall>,
    /// Number of times `flush_canvas` was invoked.
    pub flushes: usize,
}

struct ActiveCapture {
    ticket: u64,
    session_token: u64,
    target: ComponentSnapshotTarget,
    chat_id: String,
    stamp: u64,
    is_forced_recheck: bool,
    locally_canceled: bool,
}

struct RecheckTimer {
    session_token: u64,
    key: String,
    fire_at_ms: u64,
}

/// Deterministic serialized scheduler porting `useComponentSnapshots` (`renderer/design/component-snapshots.ts`).
pub struct ComponentSnapshotScheduler {
    props: ComponentSnapshotProps,
    mounted: bool,
    now_ms: u64,
    session_token: u64,
    next_ticket: u64,
    skipped: HashMap<String, String>,
    captured_keys: HashMap<String, String>,
    force_recapture: HashMap<String, String>,
    cancel_retries: HashMap<String, u32>,
    timeout_retries: HashMap<String, u32>,
    mismatch_retries: HashMap<String, u32>,
    retry_after: HashMap<String, u64>,
    rechecked: HashSet<String>,
    last_captured: HashMap<String, SnapshotFingerprint>,
    recheck_timers: HashMap<String, RecheckTimer>,
    batch_timer_deadline: Option<(u64, u64)>,
    pending_batch: Vec<ComponentSnapshotTarget>,
    in_flight: Option<ActiveCapture>,
    running_batch: bool,
    reschedule_needed: bool,
    stopped_on_transient_board: bool,
    seen_save_version: u64,
}

impl ComponentSnapshotScheduler {
    /// Mounts the scheduler at `now_ms` and schedules the initial debounced batch if targets exist.
    pub fn mount(
        props: ComponentSnapshotProps,
        now_ms: u64,
        saves: &BoardSaveGenerationStore,
        cache: &FrameSnapshotCache,
    ) -> Self {
        let mut sched = Self {
            props,
            mounted: true,
            now_ms,
            session_token: 0,
            next_ticket: 0,
            skipped: HashMap::new(),
            captured_keys: HashMap::new(),
            force_recapture: HashMap::new(),
            cancel_retries: HashMap::new(),
            timeout_retries: HashMap::new(),
            mismatch_retries: HashMap::new(),
            retry_after: HashMap::new(),
            rechecked: HashSet::new(),
            last_captured: HashMap::new(),
            recheck_timers: HashMap::new(),
            batch_timer_deadline: None,
            pending_batch: Vec::new(),
            in_flight: None,
            running_batch: false,
            reschedule_needed: false,
            stopped_on_transient_board: false,
            seen_save_version: saves.version(),
        };
        sched.arm_schedule(saves, cache);
        sched
    }

    /// Whether `(frame_id, key)` is currently marked skipped.
    #[must_use]
    pub fn is_skipped(&self, frame_id: &str, key: &str) -> bool {
        self.skipped.get(frame_id).is_some_and(|k| k == key)
    }

    /// Milliseconds until the next batch or recheck is due.
    #[must_use]
    pub fn next_due_ms(&self) -> Option<u64> {
        let batch = self.batch_timer_deadline.map(|(_, at)| at);
        let due = self.recheck_timers.values().map(|timer| timer.fire_at_ms).chain(batch).min()?;
        Some(due.saturating_sub(self.now_ms))
    }

    fn compute_targets(
        &self,
        saves: &BoardSaveGenerationStore,
        cache: &FrameSnapshotCache,
    ) -> Vec<ComponentSnapshotTarget> {
        let ws = &self.props.workspace_id;
        let save_lookup = |app_root: &str| saves.save_state(ws, app_root);
        select_off_live_component_targets(&SelectOffLiveTargetsInput {
            frames: &self.props.frames,
            viewport: self.props.viewport,
            view: self.props.view,
            live: &self.props.live,
            board_snapshot: self.props.board_snapshot.as_ref(),
            save_state_of: &save_lookup,
            app_scheme: self.props.app_scheme,
            cache,
            skipped: &self.skipped,
            captured_keys: Some(&self.captured_keys),
            forced: Some(&self.force_recapture),
            enabled: self.props.enabled,
            hidden: self.props.hidden,
        })
    }

    fn current_target_state(
        &self,
        frame_id: &str,
        expected_key: &str,
        saves: &BoardSaveGenerationStore,
    ) -> Option<ComponentSnapshotTarget> {
        if !self.props.enabled
            || self.props.hidden
            || self.props.viewport.zoom.is_nan()
            || self.props.viewport.zoom < DESIGN_LIVE_MIN_ZOOM
        {
            return None;
        }
        if self.props.live.contains(frame_id) {
            return None;
        }
        let frame = self
            .props
            .frames
            .iter()
            .find(|c| c.id == frame_id && c.kind == DesignFrameKind::Component && c.hidden != Some(true))?;
        let app_root = frame.app_root.as_deref().unwrap_or(".");
        let board = crate::canvas_core::design_board_client::board_status_for(
            self.props.board_snapshot.as_ref(),
            Some(app_root),
        );
        let board_run_key = board_run_key_for(board)?;
        let origin = board.and_then(|b| b.origin.as_deref())?;
        let area = visible_area(frame, self.props.viewport, self.props.view);
        if area <= 0.0 {
            return None;
        }
        let viewport_box = frame.viewport.unwrap_or(COMPONENT_DEFAULT_VIEWPORT);
        let dark = frame.color_scheme == Some(DesignColorScheme::Dark);
        let BoardSaveState { generation: save_gen, last_saved_at } =
            saves.save_state(&self.props.workspace_id, app_root);
        let key = component_snapshot_key(&ComponentSnapshotKeyInput {
            board_run_key: &board_run_key,
            save_gen,
            viewport: viewport_box,
            app_scheme: self.props.app_scheme,
            dark,
        });
        if key != expected_key {
            return None;
        }
        let stable_key = component_snapshot_stable_key(&ComponentSnapshotStableKeyInput {
            board_run_key: &board_run_key,
            viewport: viewport_box,
            app_scheme: self.props.app_scheme,
            dark,
        });
        Some(ComponentSnapshotTarget {
            frame_id: frame_id.to_owned(),
            app_root: app_root.to_owned(),
            board_run_key,
            origin: origin.to_owned(),
            viewport: viewport_box,
            app_scheme: self.props.app_scheme,
            dark,
            save_gen,
            last_saved_at,
            key,
            stable_key,
            area,
            order: 0,
        })
    }

    fn arm_schedule(&mut self, saves: &BoardSaveGenerationStore, cache: &FrameSnapshotCache) {
        self.batch_timer_deadline = None;
        let targets = self.compute_targets(saves, cache);
        if targets.is_empty() {
            return;
        }
        let mut min_wait = u64::MAX;
        for target in &targets {
            let r_key = target_retry_key(&target.frame_id, &target.key);
            let retry_wait = self.retry_after.get(&r_key).copied().unwrap_or(0).saturating_sub(self.now_ms);
            let save_wait = if target.save_gen > 0 {
                target.last_saved_at.saturating_add(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS).saturating_sub(self.now_ms)
            } else {
                0
            };
            let target_wait = COMPONENT_SNAPSHOT_DEBOUNCE_MS.max(retry_wait).max(save_wait);
            if target_wait < min_wait {
                min_wait = target_wait;
            }
        }
        self.batch_timer_deadline = Some((self.session_token, self.now_ms.saturating_add(min_wait)));
    }

    /// Updates reactive props or reacts to a save store bump, returning any immediate cancellations.
    pub fn update(
        &mut self,
        next_props: ComponentSnapshotProps,
        saves: &BoardSaveGenerationStore,
        cache: &FrameSnapshotCache,
    ) -> SchedulerEffects {
        let mut effects = SchedulerEffects::default();
        if !self.mounted {
            return effects;
        }
        let switched_scope =
            next_props.chat_id != self.props.chat_id || next_props.workspace_id != self.props.workspace_id;
        let prev_chat = self.props.chat_id.clone();
        self.props = next_props;
        self.seen_save_version = saves.version();

        if switched_scope {
            self.reset_session_state();
            effects.cancels.push(ComponentSnapshotCancelCall { chat_id: prev_chat, frame_ids: None });
        }

        // Cancel in-flight capture if its target went live, changed key, or left view.
        if let Some((active_chat, active_frame, active_key)) = self
            .in_flight
            .as_ref()
            .filter(|active| !active.locally_canceled)
            .map(|active| (active.chat_id.clone(), active.target.frame_id.clone(), active.target.key.clone()))
        {
            let still_valid = active_chat == self.props.chat_id
                && self.current_target_state(&active_frame, &active_key, saves).is_some();
            if !still_valid {
                if let Some(active) = self.in_flight.as_mut() {
                    active.locally_canceled = true;
                }
                effects
                    .cancels
                    .push(ComponentSnapshotCancelCall { chat_id: active_chat, frame_ids: Some(vec![active_frame]) });
            }
        }

        // Cancel pending recheck timers / forced entries whose targets are no longer eligible.
        let invalid_rechecks: Vec<String> = self
            .recheck_timers
            .iter()
            .filter(|(fid, entry)| self.current_target_state(fid, &entry.key, saves).is_none())
            .map(|(fid, _)| fid.clone())
            .collect();
        for fid in invalid_rechecks {
            self.recheck_timers.remove(&fid);
        }
        let invalid_forced: Vec<String> = self
            .force_recapture
            .iter()
            .filter(|(fid, key)| self.current_target_state(fid, key, saves).is_none())
            .map(|(fid, _)| fid.clone())
            .collect();
        for fid in invalid_forced {
            self.force_recapture.remove(&fid);
        }

        self.arm_schedule(saves, cache);
        effects
    }

    /// Brings the clock up to the wall clock the saves are stamped with. Ticks alone fall behind it,
    /// and a save from "the future" would hold its picture back for as long as the gap.
    pub fn catch_up(&mut self, wall_ms: u64) {
        self.now_ms = self.now_ms.max(wall_ms);
    }

    /// Synchronizes after a save store change without replacing props.
    pub fn sync_saves(&mut self, saves: &BoardSaveGenerationStore, cache: &FrameSnapshotCache) -> SchedulerEffects {
        if saves.version() == self.seen_save_version {
            return SchedulerEffects::default();
        }
        let props = self.props.clone();
        self.update(props, saves, cache)
    }

    /// Advances the clock by `delta_ms`, firing due debounce / save-settle / recheck timers.
    pub fn tick(
        &mut self,
        delta_ms: u64,
        saves: &BoardSaveGenerationStore,
        cache: &mut FrameSnapshotCache,
        flush_canvas: &mut dyn FnMut() -> bool,
    ) -> SchedulerEffects {
        let mut effects = SchedulerEffects::default();
        if !self.mounted {
            return effects;
        }
        self.now_ms = self.now_ms.saturating_add(delta_ms);

        // Fire due 1-shot recheck timers.
        let due_rechecks: Vec<String> = self
            .recheck_timers
            .iter()
            .filter(|(_, timer)| timer.fire_at_ms <= self.now_ms)
            .map(|(fid, _)| fid.clone())
            .collect();
        let mut trigger_recheck_batch = false;
        for fid in due_rechecks {
            if let Some(entry) = self.recheck_timers.remove(&fid)
                && entry.session_token == self.session_token
                && self.current_target_state(&fid, &entry.key, saves).is_some()
            {
                self.force_recapture.insert(fid, entry.key);
                if self.running_batch {
                    self.reschedule_needed = true;
                } else {
                    trigger_recheck_batch = true;
                }
            }
        }
        if trigger_recheck_batch {
            self.start_batch(self.session_token, saves, cache, flush_canvas, &mut effects);
            return effects;
        }

        if let Some((token, deadline)) = self.batch_timer_deadline
            && deadline <= self.now_ms
        {
            self.batch_timer_deadline = None;
            self.start_batch(token, saves, cache, flush_canvas, &mut effects);
        }
        effects
    }

    fn start_batch(
        &mut self,
        session_token: u64,
        saves: &BoardSaveGenerationStore,
        cache: &mut FrameSnapshotCache,
        flush_canvas: &mut dyn FnMut() -> bool,
        effects: &mut SchedulerEffects,
    ) {
        if self.running_batch {
            self.reschedule_needed = true;
            return;
        }
        self.running_batch = true;
        self.reschedule_needed = false;
        self.stopped_on_transient_board = false;

        let now_ts = self.now_ms;
        self.pending_batch = self
            .compute_targets(saves, cache)
            .into_iter()
            .filter(|target| {
                let is_forced = self.force_recapture.get(&target.frame_id).is_some_and(|k| k == &target.key);
                if is_forced {
                    return true;
                }
                let r_key = target_retry_key(&target.frame_id, &target.key);
                let after = self.retry_after.get(&r_key).copied().unwrap_or(0);
                if after > now_ts {
                    return false;
                }
                if target.save_gen > 0
                    && target.last_saved_at.saturating_add(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS) > now_ts
                {
                    return false;
                }
                true
            })
            .collect();

        self.advance_batch(session_token, saves, cache, flush_canvas, effects);
    }

    fn advance_batch(
        &mut self,
        session_token: u64,
        saves: &BoardSaveGenerationStore,
        cache: &mut FrameSnapshotCache,
        flush_canvas: &mut dyn FnMut() -> bool,
        effects: &mut SchedulerEffects,
    ) {
        while !self.pending_batch.is_empty() {
            if !self.mounted || self.session_token != session_token {
                self.finish_batch(session_token, saves, cache);
                return;
            }
            let candidate = self.pending_batch.remove(0);

            // m2: flush unsaved canvas edits before capturing; abort pass on failure.
            effects.flushes += 1;
            if !flush_canvas() || !self.mounted || self.session_token != session_token {
                self.pending_batch.clear();
                self.finish_batch(session_token, saves, cache);
                return;
            }

            let Some(target) = self.current_target_state(&candidate.frame_id, &candidate.key, saves) else {
                if self.force_recapture.get(&candidate.frame_id).is_some_and(|k| k == &candidate.key) {
                    self.force_recapture.remove(&candidate.frame_id);
                }
                continue;
            };
            let is_forced_recheck = self.force_recapture.get(&target.frame_id).is_some_and(|k| k == &target.key);
            if !is_forced_recheck {
                let cached = cache.peek(&target.frame_id, &FrameSnapshotKey::String(target.key.clone()));
                if cached.as_ref().is_some_and(|c| c.source == FrameSnapshotSource::Offscreen) {
                    continue;
                }
                if cached.is_none() && self.captured_keys.get(&target.frame_id).is_some_and(|k| k == &target.key) {
                    continue;
                }
            } else {
                self.force_recapture.remove(&target.frame_id);
            }
            if self.skipped.get(&target.frame_id).is_some_and(|k| k == &target.key) {
                continue;
            }

            let stamp = cache.stamp(&target.frame_id);
            self.next_ticket = self.next_ticket.saturating_add(1);
            let ticket = self.next_ticket;
            let chat_id = self.props.chat_id.clone();
            let frame_id = target.frame_id.clone();
            self.in_flight = Some(ActiveCapture {
                ticket,
                session_token,
                target,
                chat_id: chat_id.clone(),
                stamp,
                is_forced_recheck,
                locally_canceled: false,
            });
            effects.capture = Some(ComponentSnapshotCaptureCall { ticket, chat_id, frame_id });
            return;
        }

        self.finish_batch(session_token, saves, cache);
    }

    fn finish_batch(&mut self, session_token: u64, saves: &BoardSaveGenerationStore, cache: &FrameSnapshotCache) {
        self.running_batch = false;
        if !self.mounted {
            return;
        }
        if self.reschedule_needed {
            self.reschedule_needed = false;
            self.arm_schedule(saves, cache);
        } else if self.session_token == session_token
            && !self.stopped_on_transient_board
            && !self.compute_targets(saves, cache).is_empty()
        {
            self.arm_schedule(saves, cache);
        }
    }

    /// Completes the in-flight capture for `ticket`, stores or retries as appropriate, and advances the batch.
    pub fn complete_capture(
        &mut self,
        ticket: u64,
        result: ComponentSnapshotResult,
        saves: &BoardSaveGenerationStore,
        cache: &mut FrameSnapshotCache,
        flush_canvas: &mut dyn FnMut() -> bool,
    ) -> SchedulerEffects {
        let mut effects = SchedulerEffects::default();
        let Some(active) = self.in_flight.take() else {
            return effects;
        };
        if active.ticket != ticket {
            self.in_flight = Some(active);
            return effects;
        }

        let session_token = active.session_token;
        if !self.mounted || self.session_token != session_token {
            self.pending_batch.clear();
            self.finish_batch(session_token, saves, cache);
            return effects;
        }

        if !active.locally_canceled
            && let Some(post_target) = self.current_target_state(&active.target.frame_id, &active.target.key, saves)
        {
            let r_key = target_retry_key(&active.target.frame_id, &active.target.key);
            match result {
                ComponentSnapshotResult::Ok { data_url, origin, viewport, app_scheme, frame_dark, .. } => {
                    if !matches_rendered_metadata(&origin, viewport, &app_scheme, frame_dark, &post_target) {
                        if !active.is_forced_recheck {
                            let count = self.mismatch_retries.get(&r_key).copied().unwrap_or(0) + 1;
                            self.mismatch_retries.insert(r_key.clone(), count);
                            if count <= 1 {
                                self.retry_after
                                    .insert(r_key, self.now_ms.saturating_add(COMPONENT_SNAPSHOT_DEBOUNCE_MS));
                            } else {
                                self.skipped.insert(active.target.frame_id.clone(), active.target.key.clone());
                            }
                        }
                    } else {
                        let next_fp = snapshot_data_url_fingerprint(&active.target.stable_key, &data_url);
                        let identical_save_recapture = !active.is_forced_recheck
                            && active.target.save_gen > 0
                            && self.last_captured.get(&active.target.frame_id).is_some_and(|prev| prev == &next_fp);

                        let stored = cache.set(
                            &active.target.frame_id,
                            FrameSnapshotKey::String(active.target.key.clone()),
                            data_url,
                            Some(active.stamp),
                            FrameSnapshotSource::Offscreen,
                        );
                        if stored {
                            self.captured_keys.insert(active.target.frame_id.clone(), active.target.key.clone());
                        }
                        self.last_captured.insert(active.target.frame_id.clone(), next_fp);
                        self.skipped.remove(&active.target.frame_id);
                        self.cancel_retries.remove(&r_key);
                        self.timeout_retries.remove(&r_key);
                        self.mismatch_retries.remove(&r_key);
                        self.retry_after.remove(&r_key);

                        if identical_save_recapture && !self.rechecked.contains(&r_key) {
                            self.rechecked.insert(r_key);
                            self.recheck_timers.insert(
                                active.target.frame_id.clone(),
                                RecheckTimer {
                                    session_token,
                                    key: active.target.key.clone(),
                                    fire_at_ms: self.now_ms.saturating_add(COMPONENT_SNAPSHOT_SAVE_RECHECK_MS),
                                },
                            );
                        }
                    }
                }
                ComponentSnapshotResult::Err { error } => {
                    if active.is_forced_recheck {
                        if matches!(
                            error,
                            ComponentSnapshotError::AppNotRunning
                                | ComponentSnapshotError::LiveOff
                                | ComponentSnapshotError::Unavailable
                        ) {
                            self.stopped_on_transient_board = true;
                            self.pending_batch.clear();
                        }
                    } else {
                        match error {
                            ComponentSnapshotError::TooLarge | ComponentSnapshotError::Failed => {
                                self.skipped.insert(active.target.frame_id.clone(), active.target.key.clone());
                            }
                            ComponentSnapshotError::Canceled | ComponentSnapshotError::Superseded => {
                                let count = self.cancel_retries.get(&r_key).copied().unwrap_or(0) + 1;
                                self.cancel_retries.insert(r_key.clone(), count);
                                if count <= COMPONENT_SNAPSHOT_MAX_RETRIES {
                                    self.retry_after
                                        .insert(r_key, self.now_ms.saturating_add(COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS));
                                } else {
                                    self.skipped.insert(active.target.frame_id.clone(), active.target.key.clone());
                                }
                            }
                            ComponentSnapshotError::Timeout => {
                                let count = self.timeout_retries.get(&r_key).copied().unwrap_or(0) + 1;
                                self.timeout_retries.insert(r_key.clone(), count);
                                if count <= COMPONENT_SNAPSHOT_MAX_TIMEOUT_RETRIES {
                                    self.retry_after
                                        .insert(r_key, self.now_ms.saturating_add(COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS));
                                } else {
                                    self.skipped.insert(active.target.frame_id.clone(), active.target.key.clone());
                                }
                            }
                            ComponentSnapshotError::AppNotRunning
                            | ComponentSnapshotError::LiveOff
                            | ComponentSnapshotError::Unavailable => {
                                self.stopped_on_transient_board = true;
                                self.pending_batch.clear();
                            }
                        }
                    }
                }
            }
        }

        self.advance_batch(session_token, saves, cache, flush_canvas, &mut effects);
        effects
    }

    fn reset_session_state(&mut self) {
        self.session_token = self.session_token.saturating_add(1);
        if let Some(active) = self.in_flight.as_mut() {
            active.locally_canceled = true;
        }
        self.in_flight = None;
        self.running_batch = false;
        self.reschedule_needed = false;
        self.pending_batch.clear();
        self.batch_timer_deadline = None;
        self.recheck_timers.clear();
        self.skipped.clear();
        self.captured_keys.clear();
        self.force_recapture.clear();
        self.cancel_retries.clear();
        self.timeout_retries.clear();
        self.mismatch_retries.clear();
        self.retry_after.clear();
        self.rechecked.clear();
        self.last_captured.clear();
    }

    /// Unmounts the scheduler and emits a sender-scoped `cancelComponentSnapshots(chatId)` call.
    pub fn unmount(&mut self) -> SchedulerEffects {
        let mut effects = SchedulerEffects::default();
        if !self.mounted {
            return effects;
        }
        self.mounted = false;
        let chat_id = self.props.chat_id.clone();
        self.reset_session_state();
        effects.cancels.push(ComponentSnapshotCancelCall { chat_id, frame_ids: None });
        effects
    }
}
