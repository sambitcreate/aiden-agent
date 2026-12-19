//! App save feedback toasts, save-watch-off notices, canonical [`NamedToastStack`], and
//! removed-frame cleanup (`renderer/design/use-app-save-feedback.tsx`, Phase 4b/5c,
//! S153/S154/S170/S176/S181/S312/S314/S325).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_saved::{DesignAppSaveWatchOff, DesignAppSaved};
use aiden_design_core::design_app::{DesignAppPhase, DesignAppStatus, DesignAppsSnapshot};
use aiden_design_core::schema::{DesignFrame, DesignFrameKind};
use aiden_ui::components::ToastActionHandler;
use aiden_ui::components::toast_view::toaster as sonner_toaster;
use aiden_ui::motion::Motion;
use aiden_ui::toast::{ToastAction, ToastId, ToastKind, ToastSpec, ToastStack};
use aiden_ui::{Pal, Type};
use rune::{El, Tx};

use super::app_frame_feedback::{FrameFeedbackStore, FrameSignalKind};
use super::frame_probe::{
    FrameCommand, FrameProbeKind, FrameProbeRegistry, FrameReply, FrameRequestId, RequestResolution,
};

/// Toast wait after the first frame counts so frames of one HMR gather (S154).
pub const APP_SAVE_TOAST_DELAY_MS: u64 = 600;
/// Signals count up to this long after the save broadcast (S153).
pub const APP_SAVE_WINDOW_MS: u64 = 5000;
const LOOK_BACK_EXTRA_MS: i64 = 200;
const LOOK_BACK_MAX_MS: i64 = 2500;
const EXPECT_TIMEOUT_MS: u64 = 5500;

/// Default toast height used when pushing to `aiden_ui::toast::ToastStack`.
pub const DEFAULT_TOAST_HEIGHT: f32 = 52.0;

/// Logical toast id for a workspace's app-save feedback notice (allows page actions to replace/clear).
#[must_use]
pub fn app_saved_toast_id(workspace_id: &str) -> String {
    format!("design-app-saved:{workspace_id}")
}

/// Logical toast id for a workspace/app save-watch-off notice.
#[must_use]
pub fn save_watch_off_toast_id(workspace_id: &str, app_root: &str) -> String {
    format!("design-app-save-watch-off:{workspace_id}:{app_root}")
}

/// Canonical wrapper around `aiden_ui::toast::ToastStack` adding Sonner-style logical toast ids
/// (in-place replacement via [`ToastStack::replace`] without disturbing other toasts' timers,
/// targeted dismissal, hover-pause, and typed action payloads).
#[derive(Clone, Debug)]
pub struct NamedToastStack<A = String> {
    stack: ToastStack,
    named: HashMap<String, ToastId>,
    actions: HashMap<ToastId, A>,
    now_ms: f64,
}

impl<A> Default for NamedToastStack<A> {
    fn default() -> Self {
        Self { stack: ToastStack::new(), named: HashMap::new(), actions: HashMap::new(), now_ms: 0.0 }
    }
}

impl<A> NamedToastStack<A> {
    /// Creates an empty named toast stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Underlying `aiden-ui` [`ToastStack`] for rendering via `aiden_ui::components::toast_view::toaster`.
    #[must_use]
    pub fn stack(&self) -> &ToastStack {
        &self.stack
    }

    /// Mutable access to the underlying [`ToastStack`].
    pub fn stack_mut(&mut self) -> &mut ToastStack {
        &mut self.stack
    }

    /// Latest clock timestamp observed by this stack.
    #[must_use]
    pub fn now_ms(&self) -> f64 {
        self.now_ms
    }

    /// Pushes a [`ToastSpec`], replacing an existing live toast with the same `name_id` in place
    /// via [`ToastStack::replace`] (resetting only that toast's timer without advancing the stack).
    pub fn push_spec(
        &mut self,
        name_id: Option<&str>,
        spec: ToastSpec,
        action_payload: Option<A>,
        now_ms: f64,
    ) -> ToastId {
        self.now_ms = self.now_ms.max(now_ms);
        let id = if let Some(key) = name_id
            && let Some(&prev) = self.named.get(key)
        {
            let next_id = self.stack.replace(prev, spec, DEFAULT_TOAST_HEIGHT, now_ms);
            if next_id != prev {
                self.actions.remove(&prev);
            }
            self.named.insert(key.to_owned(), next_id);
            next_id
        } else {
            let next_id = self.stack.push(spec, DEFAULT_TOAST_HEIGHT, now_ms);
            if let Some(key) = name_id {
                self.named.insert(key.to_owned(), next_id);
            }
            next_id
        };
        if let Some(payload) = action_payload {
            self.actions.insert(id, payload);
        } else {
            self.actions.remove(&id);
        }
        id
    }

    /// Pushes a toast with optional logical `name_id`, `kind`, `title`, and `(label, payload)` action.
    pub fn push_named(
        &mut self,
        name_id: Option<&str>,
        kind: ToastKind,
        title: impl Into<String>,
        action: Option<(String, A)>,
        now_ms: f64,
    ) -> ToastId {
        let ui_action = action
            .as_ref()
            .map(|(label, _)| ToastAction { label: label.clone(), id: label.to_ascii_lowercase().replace(' ', "-") });
        let payload = action.map(|(_, p)| p);
        self.push_spec(
            name_id,
            ToastSpec { kind, title: title.into(), description: None, action: ui_action, duration_ms: None },
            payload,
            now_ms,
        )
    }

    /// Convenience: pushes a normal toast.
    pub fn push(&mut self, title: impl Into<String>, now_ms: f64) -> ToastId {
        self.push_named(None, ToastKind::Normal, title, None, now_ms)
    }

    /// Convenience: pushes an info toast.
    pub fn info(&mut self, title: impl Into<String>, now_ms: f64) -> ToastId {
        self.push_named(None, ToastKind::Info, title, None, now_ms)
    }

    /// Convenience: pushes a success toast.
    pub fn success(&mut self, title: impl Into<String>, now_ms: f64) -> ToastId {
        self.push_named(None, ToastKind::Success, title, None, now_ms)
    }

    /// Dismisses a toast by [`ToastId`].
    pub fn dismiss(&mut self, id: ToastId, now_ms: f64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.stack.dismiss(id, now_ms);
        self.actions.remove(&id);
        self.named.retain(|_, v| *v != id);
    }

    /// Dismisses a toast by its logical name id.
    pub fn dismiss_named(&mut self, name_id: &str, now_ms: f64) {
        self.now_ms = self.now_ms.max(now_ms);
        if let Some(id) = self.named.remove(name_id) {
            self.stack.dismiss(id, now_ms);
            self.actions.remove(&id);
        }
    }

    /// Returns a reference to the action payload registered for `id`.
    #[must_use]
    pub fn action_of(&self, id: ToastId) -> Option<&A> {
        self.actions.get(&id)
    }

    /// Consumes the action payload for `id` and dismisses the toast, matching Sonner action clicks.
    pub fn take_action(&mut self, id: ToastId, now_ms: f64) -> Option<A> {
        self.now_ms = self.now_ms.max(now_ms);
        let payload = self.actions.remove(&id);
        self.stack.dismiss(id, now_ms);
        self.named.retain(|_, v| *v != id);
        payload
    }

    /// Expands or collapses the stack (hover/focus pauses every timer).
    pub fn set_expanded(&mut self, expanded: bool, now_ms: f64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.stack.set_expanded(expanded, now_ms);
    }

    /// Sets pointer/swipe interaction state (pauses every timer while active).
    pub fn set_interacting(&mut self, interacting: bool, now_ms: f64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.stack.set_interacting(interacting, now_ms);
    }

    /// Advances the Sonner clock to `now_ms`, timing out toasts past 4000 ms and unmounting
    /// dismissed toasts 200 ms after dismissal.
    pub fn tick(&mut self, now_ms: f64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.stack.tick(now_ms);
        let mounted: HashSet<ToastId> = self.stack.ids().into_iter().collect();
        self.actions.retain(|id, _| mounted.contains(id));
        self.named.retain(|_, id| mounted.contains(id));
    }

    /// Live (non-dismissed) toast ids, newest first.
    #[must_use]
    pub fn live_ids(&self) -> Vec<ToastId> {
        self.stack.placements().into_iter().filter(|pl| !pl.removed).map(|pl| pl.id).collect()
    }

    /// Titles of all live (non-dismissed) toasts, newest first.
    #[must_use]
    pub fn titles(&self) -> Vec<String> {
        self.live_ids().into_iter().filter_map(|id| self.stack.spec(id).map(|spec| spec.title.clone())).collect()
    }

    /// Clears all mounted toasts and metadata.
    pub fn clear(&mut self) {
        self.stack = ToastStack::new();
        self.named.clear();
        self.actions.clear();
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Structured toast body for a save update or save-watch-off notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveToastBody {
    /// `<mono_name> saved · N frame(s) updated`.
    OwnSingle {
        /// Monospaced filename (`code`).
        name: String,
        /// Suffix text (`" saved · N frame(s) updated"`).
        suffix: String,
    },
    /// Plain text toast (`"N files saved · M frames updated"`, `"Updated N frames"`, or watch-off sentence).
    Plain(String),
}

impl SaveToastBody {
    /// Full readable text content of the toast body.
    #[must_use]
    pub fn full_text(&self) -> String {
        match self {
            Self::OwnSingle { name, suffix } => format!("{name}{suffix}"),
            Self::Plain(s) => s.clone(),
        }
    }

    /// Monospace filename if this toast names a single saved file.
    #[must_use]
    pub fn mono_name(&self) -> Option<&str> {
        match self {
            Self::OwnSingle { name, .. } => Some(name.as_str()),
            Self::Plain(_) => None,
        }
    }
}

/// Formats the save toast body matching `SavedToast` in `use-app-save-feedback.tsx`.
#[must_use]
pub fn format_saved_toast(saved: &DesignAppSaved, frames: usize) -> SaveToastBody {
    let updated = plural(frames, "frame", "frames");
    if let Some(own) = &saved.own {
        if own.count == 1 {
            return SaveToastBody::OwnSingle { name: own.name.clone(), suffix: format!(" saved · {updated} updated") };
        }
        let files = plural(own.count.max(0) as usize, "file", "files");
        return SaveToastBody::Plain(format!("{files} saved · {updated} updated"));
    }
    SaveToastBody::Plain(format!("Updated {updated}"))
}

/// Active toast entry stored in [`SaveFeedbackToaster`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFeedbackToast {
    /// Logical toast id (deduplicates/replaces by id).
    pub logical_id: String,
    /// Visual kind (`Normal` for save updates, `Info` for watch-off).
    pub kind: ToastKind,
    /// Toast body copy (optionally with monospace filename).
    pub body: SaveToastBody,
    /// Counted frame ids fitted when the user clicks "Show".
    pub show_frame_ids: Option<Vec<String>>,
}

/// Save-feedback toaster backed by [`NamedToastStack`] and `aiden_ui::toast::ToastStack`.
#[derive(Debug, Clone, Default)]
pub struct SaveFeedbackToaster {
    inner: NamedToastStack<Vec<String>>,
    meta: HashMap<ToastId, SaveFeedbackToast>,
}

impl SaveFeedbackToaster {
    /// Creates an empty toaster.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Underlying [`NamedToastStack`] for shared host composition.
    #[must_use]
    pub fn named_stack(&self) -> &NamedToastStack<Vec<String>> {
        &self.inner
    }

    /// Underlying `aiden-ui` [`ToastStack`] for rendering with `aiden_ui::components::toast_view::toaster`.
    #[must_use]
    pub fn stack(&self) -> &ToastStack {
        self.inner.stack()
    }

    /// Latest clock timestamp observed by this toaster.
    #[must_use]
    pub fn now_ms(&self) -> f64 {
        self.inner.now_ms()
    }

    /// Inserts or replaces a toast by its `logical_id` at timestamp `now_ms`.
    pub fn upsert_at(&mut self, toast: SaveFeedbackToast, now_ms: f64) -> ToastId {
        let action =
            toast.show_frame_ids.as_ref().map(|_| ToastAction { label: "Show".to_owned(), id: "show".to_owned() });
        let spec =
            ToastSpec { kind: toast.kind, title: toast.body.full_text(), description: None, action, duration_ms: None };
        let prev_id = self.inner.named.get(&toast.logical_id).copied();
        let id = self.inner.push_spec(Some(&toast.logical_id), spec, toast.show_frame_ids.clone(), now_ms);
        if let Some(old) = prev_id
            && old != id
        {
            self.meta.remove(&old);
        }
        self.meta.insert(id, toast);
        id
    }

    /// Inserts or replaces a toast by its `logical_id` at the stack's current clock.
    pub fn upsert(&mut self, toast: SaveFeedbackToast) -> ToastId {
        let now = self.inner.now_ms();
        self.upsert_at(toast, now)
    }

    /// Dismisses a toast by its `logical_id` at `now_ms`.
    pub fn dismiss_at(&mut self, logical_id: &str, now_ms: f64) {
        if let Some(&id) = self.inner.named.get(logical_id) {
            self.meta.remove(&id);
        }
        self.inner.dismiss_named(logical_id, now_ms);
    }

    /// Dismisses a toast by its `logical_id` at the stack's current clock.
    pub fn dismiss(&mut self, logical_id: &str) {
        let now = self.inner.now_ms();
        self.dismiss_at(logical_id, now);
    }

    /// Consumes a toast's "Show" frame ids and dismisses that toast.
    pub fn take_show_action(&mut self, id: ToastId, now_ms: f64) -> Option<Vec<String>> {
        self.meta.remove(&id);
        self.inner.take_action(id, now_ms)
    }

    /// Expands or collapses the stack (hover/focus pauses timers).
    pub fn set_expanded(&mut self, expanded: bool, now_ms: f64) {
        self.inner.set_expanded(expanded, now_ms);
    }

    /// Sets pointer/swipe interaction state (pauses timers).
    pub fn set_interacting(&mut self, interacting: bool, now_ms: f64) {
        self.inner.set_interacting(interacting, now_ms);
    }

    /// Advances the Sonner clock to `now_ms`, timing out expired toasts and unmounting dismissed ones.
    pub fn tick(&mut self, now_ms: f64) {
        self.inner.tick(now_ms);
        let mounted: HashSet<ToastId> = self.inner.stack().ids().into_iter().collect();
        self.meta.retain(|id, _| mounted.contains(id));
    }

    /// Returns all currently live (non-dismissed) toasts in oldest-to-newest order.
    #[must_use]
    pub fn toasts(&self) -> Vec<&SaveFeedbackToast> {
        self.inner.live_ids().into_iter().rev().filter_map(|id| self.meta.get(&id)).collect()
    }

    /// Returns the plain text of every live (non-dismissed) toast.
    #[must_use]
    pub fn texts(&self) -> Vec<String> {
        self.toasts().into_iter().map(|t| t.body.full_text()).collect()
    }

    /// Clears every toast.
    pub fn clear(&mut self) {
        self.inner.clear();
        self.meta.clear();
    }
}

/// Verdict for a `DesignAppSaveWatchOff` notice against the current app status stream (S325).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchOffVerdict {
    /// The named run is currently running: show the notice now.
    Show,
    /// A newer run has superseded this one: drop the notice permanently.
    Drop,
    /// Status has not caught up yet: keep waiting.
    Wait,
}

/// Evaluates whether a save-watch-off notice should show, wait, or be dropped (S325).
#[must_use]
pub fn watch_off_verdict(off: &DesignAppSaveWatchOff, apps: Option<&[DesignAppStatus]>) -> WatchOffVerdict {
    let Some(apps) = apps else {
        return WatchOffVerdict::Wait;
    };
    let Some(app) = apps.iter().find(|entry| entry.app_root == off.app_root) else {
        return WatchOffVerdict::Wait;
    };
    let app_since = app.since as i64;
    if app_since > off.since {
        return WatchOffVerdict::Drop;
    }
    if app.phase == DesignAppPhase::Running && app_since == off.since {
        WatchOffVerdict::Show
    } else {
        WatchOffVerdict::Wait
    }
}

/// Process-scoped registry of save-watch-off notices already shown (one per `(workspaceId, appRoot, since)`, S314).
#[derive(Debug, Clone, Default)]
pub struct SaveWatchNoticeRegistry {
    shown: HashSet<String>,
}

impl SaveWatchNoticeRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records and shows the watch-off toast once per app run.
    pub fn show_once(&mut self, off: &DesignAppSaveWatchOff, toaster: &mut SaveFeedbackToaster) -> bool {
        let key = format!("{}\0{}\0{}", off.workspace_id, off.app_root, off.since);
        if !self.shown.insert(key) {
            return false;
        }
        let app = if off.app_root == "." { "this app" } else { off.app_root.as_str() };
        toaster.upsert(SaveFeedbackToast {
            logical_id: save_watch_off_toast_id(&off.workspace_id, &off.app_root),
            kind: ToastKind::Info,
            body: SaveToastBody::Plain(format!(
                "Save updates are off for {app}: Aiden couldn't watch its files. Restart the app to turn them back on."
            )),
            show_frame_ids: None,
        });
        true
    }

    /// Resets the registry (`resetSaveWatchNoticesForTests`).
    pub fn reset(&mut self) {
        self.shown.clear();
    }
}

/// Active configuration for [`AppSaveFeedbackController`].
#[derive(Debug, Clone)]
pub struct AppSaveFeedbackConfig {
    /// Active chat id.
    pub chat_id: String,
    /// Active workspace id.
    pub workspace_id: String,
    /// Frames on the currently shown page.
    pub page_frames: Vec<DesignFrame>,
    /// Live frame ids.
    pub live: HashSet<String>,
    /// Live design feature flag (`designLive`).
    pub design_live: bool,
}

struct ActiveSave {
    id: u64,
    frames: HashSet<String>,
    at: f64,
    from: f64,
    until: f64,
    counted: Vec<String>,
    counted_at: Option<f64>,
    saved: DesignAppSaved,
    toast_deadline_ms: Option<u64>,
    done_deadline_ms: Option<u64>,
    pending_expect: Vec<(String, FrameRequestId)>,
}

/// State machine porting `useAppSaveFeedback` (`renderer/design/use-app-save-feedback.tsx`).
pub struct AppSaveFeedbackController {
    config: AppSaveFeedbackConfig,
    mounted: bool,
    timer_ms: u64,
    next_save_id: u64,
    next_req_seq: u64,
    saves: Vec<ActiveSave>,
    waiting_watch_off: Vec<DesignAppSaveWatchOff>,
    apps_snapshot: Option<DesignAppsSnapshot>,
}

impl AppSaveFeedbackController {
    /// Creates a mounted controller for `config`.
    #[must_use]
    pub fn new(config: AppSaveFeedbackConfig) -> Self {
        Self {
            config,
            mounted: true,
            timer_ms: 0,
            next_save_id: 0,
            next_req_seq: 0,
            saves: Vec::new(),
            waiting_watch_off: Vec::new(),
            apps_snapshot: None,
        }
    }

    /// Updates reactive config (`page_frames`, `live`, `design_live`, etc.).
    pub fn update_config(&mut self, config: AppSaveFeedbackConfig) {
        let reset = config.design_live != self.config.design_live || config.workspace_id != self.config.workspace_id;
        self.config = config;
        if reset || !self.config.design_live {
            self.saves.clear();
            self.waiting_watch_off.clear();
        }
    }

    /// Updates the workspace's `DesignAppsSnapshot` and settles any waiting save-watch-off notices (S325).
    pub fn set_apps_snapshot(
        &mut self,
        snapshot: Option<DesignAppsSnapshot>,
        notices: &mut SaveWatchNoticeRegistry,
        toaster: &mut SaveFeedbackToaster,
    ) {
        self.apps_snapshot = snapshot;
        self.settle_watch_off(notices, toaster);
    }

    /// Handles a `designCanvas:appSaveWatchOff` live broadcast or initial `saveWatchOff:get` entry (S312/S314/S325).
    pub fn on_save_watch_off(
        &mut self,
        off: DesignAppSaveWatchOff,
        notices: &mut SaveWatchNoticeRegistry,
        toaster: &mut SaveFeedbackToaster,
    ) {
        if !self.mounted || !self.config.design_live {
            return;
        }
        if off.workspace_id != self.config.workspace_id {
            return;
        }
        if !self.waiting_watch_off.contains(&off) {
            self.waiting_watch_off.push(off);
        }
        self.settle_watch_off(notices, toaster);
    }

    fn current_apps(&self) -> Option<&[DesignAppStatus]> {
        let snap = self.apps_snapshot.as_ref()?;
        (snap.workspace_id == self.config.workspace_id).then_some(snap.apps.as_slice())
    }

    fn settle_watch_off(&mut self, notices: &mut SaveWatchNoticeRegistry, toaster: &mut SaveFeedbackToaster) {
        if !self.mounted || !self.config.design_live {
            return;
        }
        let apps = self.current_apps().map(<[DesignAppStatus]>::to_vec);
        let mut still_waiting = Vec::new();
        for off in self.waiting_watch_off.drain(..) {
            match watch_off_verdict(&off, apps.as_deref()) {
                WatchOffVerdict::Wait => still_waiting.push(off),
                WatchOffVerdict::Drop => {}
                WatchOffVerdict::Show => {
                    notices.show_once(&off, toaster);
                }
            }
        }
        self.waiting_watch_off = still_waiting;
    }

    fn try_count(
        save: &mut ActiveSave,
        frame_id: &str,
        at: f64,
        timer_ms: u64,
        epoch_ms: i64,
        feedback: &mut FrameFeedbackStore,
    ) {
        if !save.frames.contains(frame_id) || save.counted.iter().any(|id| id == frame_id) {
            return;
        }
        if at < save.from || at > save.until {
            return;
        }
        let fb = feedback.frame_feedback(frame_id);
        if fb.last_counted_at.is_some_and(|last| at <= last) {
            return;
        }
        if fb.error.is_some() {
            return;
        }
        if fb.last_error_at.is_some_and(|err_at| err_at >= save.from) {
            return;
        }
        save.counted.push(frame_id.to_owned());
        feedback.mark_frame_counted(frame_id, at);
        feedback.mark_frame_updated(frame_id, epoch_ms);
        if save.counted.len() == 1 {
            save.counted_at = Some(at);
            save.toast_deadline_ms = Some(timer_ms.saturating_add(APP_SAVE_TOAST_DELAY_MS));
        }
    }

    /// Handles a `designCanvas:appSaved` broadcast at clock timestamp `clock_ms`.
    pub fn on_app_saved(
        &mut self,
        saved: DesignAppSaved,
        clock_ms: f64,
        epoch_ms: i64,
        feedback: &mut FrameFeedbackStore,
        probes: &mut FrameProbeRegistry,
    ) {
        if !self.mounted || !self.config.design_live {
            return;
        }
        if saved.workspace_id != self.config.workspace_id {
            return;
        }
        let look_back = (saved.elapsed_ms.saturating_add(LOOK_BACK_EXTRA_MS)).min(LOOK_BACK_MAX_MS);
        let frames: HashSet<String> = self
            .config
            .page_frames
            .iter()
            .filter(|frame| {
                matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component)
                    && frame.app_root.as_deref().unwrap_or(".") == saved.app_root
                    && self.config.live.contains(&frame.id)
                    && probes.frame_probe(&frame.id).is_some_and(|probe| probe.kind == FrameProbeKind::App)
            })
            .map(|frame| frame.id.clone())
            .collect();
        if frames.is_empty() {
            return;
        }

        self.next_save_id = self.next_save_id.saturating_add(1);
        let mut save = ActiveSave {
            id: self.next_save_id,
            frames: frames.clone(),
            at: clock_ms,
            from: clock_ms - (look_back as f64),
            until: clock_ms + (APP_SAVE_WINDOW_MS as f64),
            counted: Vec::new(),
            counted_at: None,
            saved,
            toast_deadline_ms: None,
            done_deadline_ms: Some(self.timer_ms.saturating_add(EXPECT_TIMEOUT_MS)),
            pending_expect: Vec::new(),
        };

        // Check signals that landed inside the look-back before the broadcast.
        for frame_id in &frames {
            if let Some(signal) = feedback.frame_feedback(frame_id).last_signal_at {
                Self::try_count(&mut save, frame_id, signal, self.timer_ms, epoch_ms, feedback);
            }
        }

        // Ask remaining frames with `expect-update`.
        let mut frame_ids_sorted: Vec<String> = frames.into_iter().collect();
        frame_ids_sorted.sort();
        for frame_id in frame_ids_sorted {
            if save.counted.iter().any(|id| id == &frame_id) {
                continue;
            }
            self.next_req_seq = self.next_req_seq.saturating_add(1);
            let request_id = format!("save-{}-{}", save.id, self.next_req_seq);
            let token = probes.request_from_frame(
                &frame_id,
                FrameCommand::App(AppBridgeCommand::ExpectUpdate { request_id, since_ms: look_back }),
                EXPECT_TIMEOUT_MS,
            );
            save.pending_expect.push((frame_id, token));
        }

        self.saves.push(save);
    }

    /// Handles a counted frame signal emitted by [`FrameFeedbackStore`].
    pub fn on_frame_signal(&mut self, frame_id: &str, at: f64, epoch_ms: i64, feedback: &mut FrameFeedbackStore) {
        if !self.mounted || !self.config.design_live {
            return;
        }
        let timer_ms = self.timer_ms;
        for save in &mut self.saves {
            Self::try_count(save, frame_id, at, timer_ms, epoch_ms, feedback);
        }
    }

    /// Polls any resolved `expect-update` replies from `probes` and delivers settled signals.
    pub fn poll_probes(
        &mut self,
        clock_ms: f64,
        epoch_ms: i64,
        feedback: &mut FrameFeedbackStore,
        probes: &mut FrameProbeRegistry,
    ) {
        if !self.mounted || !self.config.design_live {
            return;
        }
        let mut settled_signals: Vec<(String, f64)> = Vec::new();
        for save in &mut self.saves {
            let mut still_pending = Vec::new();
            for (frame_id, token) in save.pending_expect.drain(..) {
                match probes.request_state(token) {
                    RequestResolution::Pending => still_pending.push((frame_id, token)),
                    RequestResolution::Resolved(reply) => {
                        let _ = probes.take_resolution(token);
                        if let Some(FrameReply::App(AppBridgeMessage::Settled { changed: true, .. })) = reply.as_deref()
                        {
                            // Bridge answers at 5s deadline, which may land just past save.until: clamp to save.until.
                            settled_signals.push((frame_id, clock_ms.min(save.until)));
                        }
                    }
                }
            }
            save.pending_expect = still_pending;
        }
        for (frame_id, at) in settled_signals {
            feedback.note_frame_signal(&frame_id, FrameSignalKind::Settled, at, true);
            self.on_frame_signal(&frame_id, at, epoch_ms, feedback);
        }
    }

    /// Advances the toast / save-window timers by `delta_ms` and shows due toasts.
    pub fn tick(
        &mut self,
        delta_ms: u64,
        clock_ms: f64,
        epoch_ms: i64,
        feedback: &mut FrameFeedbackStore,
        probes: &mut FrameProbeRegistry,
        toaster: &mut SaveFeedbackToaster,
    ) {
        if !self.mounted || !self.config.design_live {
            return;
        }
        self.timer_ms = self.timer_ms.saturating_add(delta_ms);
        self.poll_probes(clock_ms, epoch_ms, feedback, probes);

        let now_timer = self.timer_ms;
        let mut keep = Vec::with_capacity(self.saves.len());
        for mut save in self.saves.drain(..) {
            if let Some(done_at) = save.done_deadline_ms
                && done_at <= now_timer
            {
                save.done_deadline_ms = None;
            }
            if let Some(toast_at) = save.toast_deadline_ms
                && toast_at <= now_timer
            {
                save.toast_deadline_ms = None;
                let mut counted = Vec::new();
                for frame_id in &save.counted {
                    let fb = feedback.frame_feedback(frame_id);
                    let failed = fb.error.is_some() || fb.last_error_at.is_some_and(|err_at| err_at >= save.from);
                    if failed {
                        feedback.clear_frame_updated(frame_id);
                    } else {
                        counted.push(frame_id.clone());
                    }
                }
                if !counted.is_empty() {
                    let suppressed =
                        feedback.page_action_wrote(&save.saved.workspace_id, &save.saved.app_root, save.at)
                            || save.counted_at.is_some_and(|ct| {
                                feedback.page_action_wrote(&save.saved.workspace_id, &save.saved.app_root, ct)
                            })
                            || feedback.page_action_wrote(&save.saved.workspace_id, &save.saved.app_root, clock_ms);
                    if !suppressed {
                        let body = format_saved_toast(&save.saved, counted.len());
                        toaster.upsert_at(
                            SaveFeedbackToast {
                                logical_id: app_saved_toast_id(&save.saved.workspace_id),
                                kind: ToastKind::Normal,
                                body,
                                show_frame_ids: Some(counted),
                            },
                            clock_ms,
                        );
                    }
                }
            }
            if save.done_deadline_ms.is_some() || save.toast_deadline_ms.is_some() {
                keep.push(save);
            } else {
                // Drop any abandoned probe request tokens so `probes.resolutions` cannot leak.
                for (_, token) in save.pending_expect.drain(..) {
                    probes.abandon_request(token);
                }
            }
        }
        self.saves = keep;
    }

    /// Milliseconds until the next toast or save window is due.
    #[must_use]
    pub fn next_due_ms(&self) -> Option<u64> {
        let due = self.saves.iter().flat_map(|save| [save.toast_deadline_ms, save.done_deadline_ms]).flatten().min()?;
        Some(due.saturating_sub(self.timer_ms))
    }

    /// Unmounts the controller, cancelling all pending save timers and waiting watch-off notices.
    pub fn unmount(&mut self) {
        self.mounted = false;
        self.saves.clear();
        self.waiting_watch_off.clear();
    }

    /// Unmounts the controller and abandons any pending probe request tokens in `probes`.
    pub fn unmount_with_probes(&mut self, probes: &mut FrameProbeRegistry) {
        for mut save in self.saves.drain(..) {
            for (_, token) in save.pending_expect.drain(..) {
                probes.abandon_request(token);
            }
        }
        self.unmount();
    }
}

/// Tracks removed app/component frames within one chat so their feedback is forgotten (S181),
/// while chat switches keep entries intact.
#[derive(Debug, Clone, Default)]
pub struct ForgetRemovedFramesTracker {
    previous: Option<(String, HashSet<String>)>,
}

impl ForgetRemovedFramesTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reconciles `frames` for `chat_id`, forgetting feedback for any app/component frame removed
    /// within the same chat.
    pub fn sync(&mut self, chat_id: &str, frames: &[DesignFrame], feedback: &mut FrameFeedbackStore) {
        let ids: HashSet<String> = frames
            .iter()
            .filter(|f| matches!(f.kind, DesignFrameKind::App | DesignFrameKind::Component))
            .map(|f| f.id.clone())
            .collect();
        if let Some((prev_chat, prev_ids)) = &self.previous
            && prev_chat == chat_id
        {
            for id in prev_ids {
                if !ids.contains(id) {
                    feedback.forget_frame_feedback(id);
                }
            }
        }
        self.previous = Some((chat_id.to_owned(), ids));
    }
}

/// Host trait for [`app_save_feedback_toaster`].
pub trait SaveFeedbackToastHost {
    /// Mutable access to the toaster so clicking "Show" dismisses the toast.
    fn toaster_mut(&mut self) -> &mut SaveFeedbackToaster;
    /// Called when the user clicks "Show" on a save toast with the counted frame ids.
    fn fit_frames(&mut self, frame_ids: Vec<String>);
}

/// Renders active save-feedback toasts using the shared Sonner toaster view
/// (`aiden_ui::components::toast_view::toaster` and `SONNER` tokens).
#[must_use]
pub fn app_save_feedback_toaster<H: SaveFeedbackToastHost + 'static>(
    toaster: &SaveFeedbackToaster,
    viewport_w: f32,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let on_action: ToastActionHandler<H> = Rc::new(|host: &mut H, id: ToastId, action_id: &str, _tx: &mut Tx| {
        if action_id == "show" {
            let now = host.toaster_mut().now_ms();
            if let Some(frame_ids) = host.toaster_mut().take_show_action(id, now) {
                host.fit_frames(frame_ids);
            }
        }
    });
    sonner_toaster(toaster.stack(), viewport_w, on_action, m, p, t)
}
