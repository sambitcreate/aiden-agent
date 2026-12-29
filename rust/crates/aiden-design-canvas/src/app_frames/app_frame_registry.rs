//! Registry of admitted live app frames (`main/services/design-canvas/app-frames/app-frame-registry.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use aiden_design_core::app_frame::{app_frame_name, parse_app_frame_name};
use aiden_design_core::app_frame_events::{
    APP_FRAME_BLOCKED_HOSTS, AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent,
};
use indexmap::IndexMap;

use crate::app_frames::app_network_policy::{
    AppContextKind, AppFrameRef, is_loopback_http_origin, url_origin_non_opaque,
};
use crate::app_frames::support::{TimerScheduler, TokioTimerScheduler};

/// Maximum live admitted app frames tracked simultaneously.
pub const APP_FRAME_REGISTRY_CAP: usize = 512;
/// TTL for an unconsumed placement record (30 s).
pub const APP_FRAME_RECORD_TTL_MS: i64 = 30_000;
/// Maximum queued unconsumed placement records.
pub const APP_FRAME_WAITING_RECORDS: usize = 12;
const BLOCKED_COALESCE_MS: u64 = 250;
const MAX_WALK: usize = 64;

/// Who initiated a candidate subframe navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdmitInitiator {
    /// Initiated by the main frame.
    MainFrame,
    /// No initiator reported.
    None,
    /// Initiated by another frame.
    Other,
}

/// Frame fields read during admission (fallible for destroyed frames).
pub trait AdmitFrameLike {
    /// Frame tree node id.
    fn frame_tree_node_id(&self) -> Result<i64, String>;
    /// Frame `name` attribute.
    fn name(&self) -> Result<String, String>;
    /// Current URL.
    fn url(&self) -> Result<String, String>;
}

/// Simple owned implementation of [`AdmitFrameLike`].
#[derive(Debug, Clone)]
pub struct AdmitFrameInfo {
    /// Frame tree node id.
    pub frame_tree_node_id: i64,
    /// Frame `name` attribute.
    pub name: String,
    /// Current URL.
    pub url: String,
}

impl AdmitFrameLike for AdmitFrameInfo {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        Ok(self.frame_tree_node_id)
    }
    fn name(&self) -> Result<String, String> {
        Ok(self.name.clone())
    }
    fn url(&self) -> Result<String, String> {
        Ok(self.url.clone())
    }
}

/// Candidate navigation evaluated by [`AppFrameRegistry::admit`].
pub struct AdmitNavigation<'a> {
    /// Frame metadata.
    pub frame: &'a dyn AdmitFrameLike,
    /// Target URL.
    pub target_url: &'a str,
    /// Whether the frame is a direct child of the main frame.
    pub is_direct_child: bool,
    /// Navigation initiator.
    pub initiator: AdmitInitiator,
    /// Whether the frame is/was a v1 `aiden-design:` frame.
    pub design_frame: bool,
}

/// Result of [`AppFrameRegistry::expect_placement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectPlacementOutcome {
    /// Placement recorded.
    Ok,
    /// Registry is full of live frames.
    TooManyFrames,
    /// Frame id or mount token is invalid.
    InvalidFrameName,
}

/// Result of [`AppFrameRegistry::admit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitOutcome {
    /// Admitted as an app frame.
    App,
    /// Candidate app frame name, but an admission condition failed.
    Refused,
    /// Frame name is not an `aiden-app:` name.
    NotCandidate,
}

/// Canvas frame identity associated with an admitted `frame_tree_node_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredFrameInfo {
    /// Canvas frame id.
    pub frame_id: String,
    /// One-use mount token.
    pub mount_token: String,
}

/// Event payload passed to [`AppFrameRegistry::emit_for`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameEventPayload {
    /// Navigation away from the app origin was refused.
    NavigationRefused {
        /// Refused URL.
        url: String,
    },
    /// Frame landed on Chromium's blocked page and must be restored.
    NavigationRestore,
    /// A browser dialog was suppressed.
    DialogSuppressed {
        /// Dialog kind.
        dialog: AppFrameDialogKind,
    },
    /// Frame's document failed to load.
    LoadFailed(AppFrameLoadFailure),
}

struct Placement {
    expected_origin: String,
    expires_at: i64,
}

#[derive(Clone)]
struct Member {
    frame_id: String,
    mount_token: String,
    origin: String,
}

#[derive(Default, Clone)]
struct BlockedTotal {
    count: i64,
    hosts: Vec<String>,
}

type EventListener = Arc<dyn Fn(DesignAppFrameEvent) + Send + Sync>;
type AdmitListener = Arc<dyn Fn(String, i64) + Send + Sync>;

struct RegistryState {
    members: HashMap<i64, Member>,
    waiting: IndexMap<String, Placement>,
    export_contents: HashSet<i64>,
    export_activity: HashMap<i64, i64>,
    pending_blocked: HashSet<i64>,
    totals: HashMap<i64, BlockedTotal>,
    next_listener_id: u64,
    listeners: IndexMap<u64, EventListener>,
    admit_listeners: IndexMap<u64, AdmitListener>,
}

/// Configuration options for [`AppFrameRegistry`].
pub struct AppFrameRegistryOptions {
    /// Returns live `frameTreeNodeId`s in the current main window, or `None` when there is no window.
    pub live_ids: Arc<dyn Fn() -> Option<HashSet<i64>> + Send + Sync>,
    /// The renderer's own origin; a loopback frame on it is not treated as a backstop.
    pub renderer_origin: Option<String>,
    /// Optional member cap override (default 512).
    pub cap: Option<usize>,
    /// Clock seam (default [`SystemClock`]).
    pub clock: Option<Arc<dyn Clock>>,
    /// Timer scheduler seam for blocked-event coalescing (default [`TokioTimerScheduler`]).
    pub scheduler: Option<Arc<dyn TimerScheduler>>,
}

impl Default for AppFrameRegistryOptions {
    fn default() -> Self {
        Self { live_ids: Arc::new(|| None), renderer_origin: None, cap: None, clock: None, scheduler: None }
    }
}

/// Tracks admitted live app frames, export windows, and coalesced blocked-request events.
#[derive(Clone)]
pub struct AppFrameRegistry {
    state: Arc<Mutex<RegistryState>>,
    live_ids: Arc<dyn Fn() -> Option<HashSet<i64>> + Send + Sync>,
    renderer_origin: Option<String>,
    cap: usize,
    clock: Arc<dyn Clock>,
    scheduler: Arc<dyn TimerScheduler>,
}

impl AppFrameRegistry {
    /// Construct a new [`AppFrameRegistry`].
    pub fn new(options: AppFrameRegistryOptions) -> Self {
        Self {
            state: Arc::new(Mutex::new(RegistryState {
                members: HashMap::new(),
                waiting: IndexMap::new(),
                export_contents: HashSet::new(),
                export_activity: HashMap::new(),
                pending_blocked: HashSet::new(),
                totals: HashMap::new(),
                next_listener_id: 0,
                listeners: IndexMap::new(),
                admit_listeners: IndexMap::new(),
            })),
            live_ids: options.live_ids,
            renderer_origin: options.renderer_origin,
            cap: options.cap.unwrap_or(APP_FRAME_REGISTRY_CAP),
            clock: options.clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            scheduler: options.scheduler.unwrap_or_else(|| Arc::new(TokioTimerScheduler)),
        }
    }

    fn prune_locked(&self, state: &mut RegistryState) {
        if state.members.len() < self.cap {
            return;
        }
        let Some(live) = (self.live_ids)() else {
            return;
        };
        let dead: Vec<i64> = state.members.keys().copied().filter(|id| !live.contains(id)).collect();
        for id in dead {
            state.members.remove(&id);
            state.totals.remove(&id);
            state.pending_blocked.remove(&id);
        }
    }

    fn has_room_locked(&self, state: &mut RegistryState) -> bool {
        self.prune_locked(state);
        state.members.len() < self.cap
    }

    fn drop_expired_locked(&self, state: &mut RegistryState) {
        let at = self.clock.now_ms();
        state.waiting.retain(|_, record| record.expires_at > at);
    }

    /// Record a placement so the next matching navigation may be admitted once (D2).
    pub fn expect_placement(&self, frame_id: &str, mount_token: &str, expected_origin: &str) -> ExpectPlacementOutcome {
        let Ok(name) = app_frame_name(frame_id, mount_token) else {
            return ExpectPlacementOutcome::InvalidFrameName;
        };
        let mut state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if !self.has_room_locked(&mut state) {
            return ExpectPlacementOutcome::TooManyFrames;
        }
        self.drop_expired_locked(&mut state);
        state.waiting.shift_remove(&name);
        while state.waiting.len() >= APP_FRAME_WAITING_RECORDS {
            state.waiting.shift_remove_index(0);
        }
        let expires_at = self.clock.now_ms() + APP_FRAME_RECORD_TTL_MS;
        state.waiting.insert(name, Placement { expected_origin: expected_origin.to_owned(), expires_at });
        ExpectPlacementOutcome::Ok
    }

    /// Whether the iframe named `name` would still be admitted.
    pub fn awaits(&self, name: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.waiting.get(name).is_some_and(|record| record.expires_at > self.clock.now_ms())
    }

    /// Evaluate admission for a main-window subframe navigation.
    pub fn admit(&self, navigation: &AdmitNavigation<'_>) -> AdmitOutcome {
        let (Ok(name), Ok(id), Ok(current_url)) =
            (navigation.frame.name(), navigation.frame.frame_tree_node_id(), navigation.frame.url())
        else {
            return AdmitOutcome::Refused;
        };
        let Some((frame_id, mount_token)) = parse_app_frame_name(&name) else {
            return AdmitOutcome::NotCandidate;
        };
        let (admitted_origin, admit_listeners) = {
            let mut state = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            // Always consumed by the first navigation naming it.
            let record = state.waiting.shift_remove(&name);
            let Some(record) = record else {
                return AdmitOutcome::Refused;
            };
            if record.expires_at <= self.clock.now_ms() {
                return AdmitOutcome::Refused;
            }
            if state.members.contains_key(&id) {
                return AdmitOutcome::Refused;
            }
            if !navigation.is_direct_child || navigation.design_frame {
                return AdmitOutcome::Refused;
            }
            if navigation.initiator != AdmitInitiator::MainFrame {
                return AdmitOutcome::Refused;
            }
            if !current_url.is_empty() && current_url != "about:blank" {
                return AdmitOutcome::Refused;
            }
            if url_origin_non_opaque(navigation.target_url).as_deref() != Some(record.expected_origin.as_str()) {
                return AdmitOutcome::Refused;
            }
            if !self.has_room_locked(&mut state) {
                return AdmitOutcome::Refused;
            }
            state.members.insert(id, Member { frame_id, mount_token, origin: record.expected_origin.clone() });
            let listeners: Vec<AdmitListener> = state.admit_listeners.values().cloned().collect();
            (record.expected_origin, listeners)
        };

        for listener in admit_listeners {
            let origin = admitted_origin.clone();
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                listener(origin, id);
            })));
        }
        AdmitOutcome::App
    }

    /// Whether `frame_tree_node_id` is a registered live app frame.
    pub fn is_app_frame(&self, frame_tree_node_id: i64) -> bool {
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.members.contains_key(&frame_tree_node_id)
    }

    /// Canvas frame info for an admitted frame.
    pub fn frame_info(&self, frame_tree_node_id: i64) -> Option<RegisteredFrameInfo> {
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state
            .members
            .get(&frame_tree_node_id)
            .map(|m| RegisteredFrameInfo { frame_id: m.frame_id.clone(), mount_token: m.mount_token.clone() })
    }

    /// The origin a frame's registered frame (itself or an ancestor) was admitted on.
    pub fn admitted_origin(&self, frame: Option<&dyn AppFrameRef>) -> Option<String> {
        let id = self.registered_ancestor(frame)?;
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.members.get(&id).map(|m| m.origin.clone())
    }

    /// The registered frame `frame` belongs to: itself or its nearest registered ancestor.
    pub fn registered_ancestor(&self, frame: Option<&dyn AppFrameRef>) -> Option<i64> {
        let first = frame?;
        let mut owned: Option<Arc<dyn AppFrameRef>> = None;
        for depth in 0..MAX_WALK {
            let current: &dyn AppFrameRef = if depth == 0 { first } else { owned.as_deref()? };
            let Ok(id) = current.frame_tree_node_id() else {
                return None;
            };
            if self.is_app_frame(id) {
                return Some(id);
            }
            match current.parent() {
                Ok(next) => owned = next,
                Err(_) => return None,
            }
        }
        None
    }

    /// Whether a frame is in app context (D2).
    pub fn app_context(&self, frame: Option<&dyn AppFrameRef>, in_main_window: bool) -> Option<AppContextKind> {
        let first = frame?;
        let mut owned: Option<Arc<dyn AppFrameRef>> = None;
        let mut backstop = false;
        for depth in 0..MAX_WALK {
            let current: Option<&dyn AppFrameRef> = if depth == 0 { Some(first) } else { owned.as_deref() };
            let Some(current) = current else {
                return if in_main_window { Some(AppContextKind::Backstop) } else { None };
            };
            let Ok(id) = current.frame_tree_node_id() else {
                return if in_main_window { Some(AppContextKind::Backstop) } else { None };
            };
            if self.is_app_frame(id) {
                return Some(AppContextKind::Registered);
            }
            let Ok(is_main) = current.is_main_frame() else {
                return if in_main_window { Some(AppContextKind::Backstop) } else { None };
            };
            if is_main {
                return if backstop { Some(AppContextKind::Backstop) } else { None };
            }
            if in_main_window {
                let Ok(origin) = current.origin() else {
                    return Some(AppContextKind::Backstop);
                };
                if is_loopback_http_origin(&origin) && self.renderer_origin.as_deref() != Some(origin.as_str()) {
                    backstop = true;
                }
            }
            match current.parent() {
                Ok(next) => owned = next,
                Err(_) => return if in_main_window { Some(AppContextKind::Backstop) } else { None },
            }
        }
        if in_main_window { Some(AppContextKind::Backstop) } else { None }
    }

    /// Register an export/inspect WebContents id and return an idempotent removal callback.
    pub fn add_export_contents(&self, web_contents_id: i64) -> Box<dyn FnOnce() + Send + Sync> {
        {
            let mut state = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.export_contents.insert(web_contents_id);
        }
        let state_ref = Arc::clone(&self.state);
        Box::new(move || {
            let mut state = match state_ref.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.export_contents.remove(&web_contents_id);
            state.export_activity.remove(&web_contents_id);
        })
    }

    /// Whether `web_contents_id` is currently registered as an export/inspect window.
    pub fn is_export_contents(&self, web_contents_id: i64) -> bool {
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.export_contents.contains(&web_contents_id)
    }

    /// Record the timestamp of a request started in a registered export window.
    pub fn note_export_request(&self, web_contents_id: i64) {
        let now = self.clock.now_ms();
        let mut state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if state.export_contents.contains(&web_contents_id) {
            state.export_activity.insert(web_contents_id, now);
        }
    }

    /// Last request start timestamp for `web_contents_id`, or `None`.
    pub fn last_export_request(&self, web_contents_id: i64) -> Option<i64> {
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.export_activity.get(&web_contents_id).copied()
    }

    /// 3b (S85, M7): blocked total for one canvas frame across mounts still in the live frame tree.
    pub fn blocked_for_frame(&self, frame_id: &str) -> i64 {
        let Some(live) = (self.live_ids)() else {
            return 0;
        };
        let state = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut count = 0i64;
        for (id, member) in &state.members {
            if member.frame_id == frame_id && live.contains(id) {
                count += state.totals.get(id).map_or(0, |t| t.count);
            }
        }
        count
    }

    /// Count a blocked request/navigation for `frame`'s registered ancestor.
    pub fn report_blocked(&self, frame: Option<&dyn AppFrameRef>, host_or_scheme: &str) {
        let Some(id) = self.registered_ancestor(frame) else {
            return;
        };
        self.report_blocked_for(id, host_or_scheme);
    }

    /// Count a blocked request/navigation for a specific registered `frame_tree_node_id`.
    pub fn report_blocked_for(&self, frame_tree_node_id: i64, host_or_scheme: &str) {
        let should_schedule = {
            let mut state = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if !state.members.contains_key(&frame_tree_node_id) {
                return;
            }
            let total = state.totals.entry(frame_tree_node_id).or_default();
            total.count += 1;
            if !host_or_scheme.is_empty()
                && !total.hosts.iter().any(|h| h == host_or_scheme)
                && total.hosts.len() < APP_FRAME_BLOCKED_HOSTS
            {
                total.hosts.push(host_or_scheme.to_owned());
            }
            state.pending_blocked.insert(frame_tree_node_id)
        };
        if !should_schedule {
            return;
        }
        let this = self.clone();
        let _handle = self.scheduler.schedule(
            Box::new(move || {
                let maybe_event = {
                    let mut state = match this.state.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    state.pending_blocked.remove(&frame_tree_node_id);
                    let member = state.members.get(&frame_tree_node_id).cloned();
                    let latest = state.totals.get(&frame_tree_node_id).cloned();
                    match (member, latest) {
                        (Some(m), Some(t)) => Some(DesignAppFrameEvent::Blocked {
                            frame_id: m.frame_id,
                            mount_token: m.mount_token,
                            count: t.count,
                            hosts: t.hosts,
                        }),
                        _ => None,
                    }
                };
                if let Some(event) = maybe_event {
                    this.emit(event);
                }
            }),
            BLOCKED_COALESCE_MS,
        );
    }

    /// Emit a frame event for a registered frame.
    pub fn emit_for(&self, frame_tree_node_id: i64, payload: FrameEventPayload) {
        let Some(info) = self.frame_info(frame_tree_node_id) else {
            return;
        };
        let event = match payload {
            FrameEventPayload::NavigationRefused { url } => {
                DesignAppFrameEvent::NavigationRefused { frame_id: info.frame_id, mount_token: info.mount_token, url }
            }
            FrameEventPayload::NavigationRestore => {
                DesignAppFrameEvent::NavigationRestore { frame_id: info.frame_id, mount_token: info.mount_token }
            }
            FrameEventPayload::DialogSuppressed { dialog } => {
                DesignAppFrameEvent::DialogSuppressed { frame_id: info.frame_id, mount_token: info.mount_token, dialog }
            }
            FrameEventPayload::LoadFailed(failure) => {
                DesignAppFrameEvent::LoadFailed { frame_id: info.frame_id, mount_token: info.mount_token, failure }
            }
        };
        self.emit(event);
    }

    fn emit(&self, event: DesignAppFrameEvent) {
        let listeners: Vec<EventListener> = {
            let state = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.listeners.values().cloned().collect()
        };
        for listener in listeners {
            listener(event.clone());
        }
    }

    /// Subscribe to emitted [`DesignAppFrameEvent`]s.
    pub fn on_event(&self, listener: EventListener) -> Box<dyn FnOnce() + Send + Sync> {
        let id = {
            let mut state = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.next_listener_id += 1;
            let id = state.next_listener_id;
            state.listeners.insert(id, listener);
            id
        };
        let state_ref = Arc::clone(&self.state);
        Box::new(move || {
            let mut state = match state_ref.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.listeners.shift_remove(&id);
        })
    }

    /// Subscribe to frame admission callbacks `(expected_origin, frame_tree_node_id)`.
    pub fn on_admit(&self, listener: AdmitListener) -> Box<dyn FnOnce() + Send + Sync> {
        let id = {
            let mut state = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.next_listener_id += 1;
            let id = state.next_listener_id;
            state.admit_listeners.insert(id, listener);
            id
        };
        let state_ref = Arc::clone(&self.state);
        Box::new(move || {
            let mut state = match state_ref.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.admit_listeners.shift_remove(&id);
        })
    }
}
