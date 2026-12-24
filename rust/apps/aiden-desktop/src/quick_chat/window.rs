//! Secondary Rune window for Floating Quick Chat (`shell.md` §1.3 & §1.1).
//!
//! Runs as its own transparent, frameless `WindowOptions::launcher_panel()` window attached to the
//! main [`App`](crate::App) via `rune::App::window(...)`:
//! - Never keeps the process alive on its own (auxiliary window semantics, `shell.md` §1.1).
//! - Never activates the main app on show and is never brought back by macOS Dock reopen.
//! - Uses [`aiden_shell_core::quick_chat`] for display work-area placement (~72% bottom-anchored),
//!   mode transitions (`starter` 624×240, `starter-popover` 624×600, `modal` 572×700 with 56 px
//!   shadow gutter), and blur-hide decisions.
//! - Shares one source of truth with the main `App` (`Arc<ChatStore>`, `Arc<PortableConfigStores>`,
//!   and the single desktop turn runner `App::turns.live`) through [`QuickChatBridge`].

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chats::store::{AppendMeta, ChatStore, FirstMessageChat};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_json::{Object, Value, json};
use aiden_shell_core::quick_chat::{
    BlurHideInput, NextModeInput, QuickChatExpandRequest, QuickChatExpandResult, QuickChatHandoffCompletePayload,
    QuickChatOpenSource, QuickChatWindowMode, RectBounds, compute_quick_chat_initial_bounds_with_stage,
    compute_quick_chat_transition_bounds_with_stage, resolve_next_quick_chat_mode, resolve_quick_chat_mode_on_hide,
    should_hide_quick_chat_on_blur,
};
use aiden_shell_core::quick_chat_handlers::{
    DesktopHandoffTicketStore, QuickChatEventSender, QuickChatHandlerCore, QuickChatHandlerHooks,
    QuickChatWindowControlPort,
};
use aiden_shell_core::route::Route;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, KeyEvent, ResizeAnchor, Tx, WindowOptions, WindowSpec, el};

use crate::app::{App, AppPaths};
use crate::quick_chat::desktop_wiring::{chat_from_store_object, quick_chat_window_options};
use crate::quick_chat::state::{
    CreateFirstMessageReq, FloatingChatState, PendingModelSaveOutcome, PendingSliderSaveOutcome, QuickChatAgentSlider,
    QuickChatAttachment, QuickChatChat, QuickChatHost, QuickChatModels, QuickChatProvider, QuickChatSettingsData,
    QuickChatWorkspace, StartGenerationReq, StartGenerationResult, drain_queued_follow_up, expand_request_to_json,
    on_handoff_complete, on_quick_chat_hidden, on_quick_chat_opened, quick_chat_slider, slider_view, sync_from_host,
};

/// Window key for the Quick Chat secondary Rune window (`--window quick-chat`).
pub const QUICK_CHAT_WINDOW_KEY: &str = "quick-chat";

/// Fallback logical work area when no displays are reported (e.g. headless tests).
const DEFAULT_WORK_AREA: RectBounds = RectBounds { x: 0, y: 0, width: 1280, height: 800 };

/// `DEFAULT_BLUR_SUPPRESS_MS` (`main/windows/quick-chat-window.ts`): blur is ignored this long
/// after a show or a mode resize, so the focus hand-over that the OS does then cannot hide it.
pub const DEFAULT_BLUR_SUPPRESS_MS: i64 = 500;
/// `MAX_BLUR_SUPPRESS_MS` (`main/windows/quick-chat-window.ts`).
pub const MAX_BLUR_SUPPRESS_MS: i64 = 10_000;

/// Mirrored live turn state from the main `App`'s single turn runner (`turns.live`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTurnMirror {
    pub text: String,
    pub stream_id: Option<String>,
}

/// Mirrored pending approval for a chat from the main `App`.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApprovalMirror {
    pub pending: aiden_feature_approvals::PendingApproval,
    pub pending_count: usize,
    pub reply_error: Option<String>,
}

/// Snapshot of main-App state read by [`QuickChatWindow`].
#[derive(Clone, Default)]
pub struct QuickChatSnapshot {
    pub settings: QuickChatSettingsData,
    pub providers: Vec<QuickChatProvider>,
    /// The main window's model picker data, for Quick Chat's `AgentModelPopover`.
    pub models: Arc<QuickChatModels>,
    /// The effective `agentSlider.previous` / `agentSlider.next` accelerators.
    pub slider_shortcuts: [Option<String>; 2],
    pub workspaces: Vec<QuickChatWorkspace>,
    pub look: Option<(Pal, Type, Motion)>,
    pub now: i64,
    pub live_turns: BTreeMap<String, LiveTurnMirror>,
    pub turn_errors: BTreeMap<String, String>,
    pub pending_approvals: BTreeMap<String, PendingApprovalMirror>,
    pub generation: u64,
}

/// Shared runtime services from the main `App` (one source of truth — zero duplicated stores).
#[derive(Clone)]
pub struct QuickChatRuntime {
    pub chats: Arc<ChatStore>,
    pub stores: Arc<PortableConfigStores>,
    pub paths: AppPaths,
    pub ids: Arc<dyn IdSource>,
    pub clock: Arc<dyn Clock>,
    pub workspaces: Arc<aiden_remote_host::workspace_service::WorkspaceService>,
    /// `chatApplicationService`: attaching goes through the same move the main window makes.
    pub chat_application:
        aiden_chats::application::ChatApplicationService<crate::chat_application::DesktopChatApplicationDeps>,
    /// `shouldUseCompactQuickChatStage()`: on a Wayland tiling desktop the card is the whole window.
    pub compact_stage: bool,
}

/// `QUICK_CHAT_WINDOW_TITLE`. Hyprland's window rules match it.
pub const QUICK_CHAT_WINDOW_TITLE: &str = "Aiden Quick Chat";

/// Commands sent from the Quick Chat window to the main `App`.
#[derive(Debug, Clone)]
pub enum QuickChatMainCommand {
    StartTurn {
        chat_id: String,
        workspace_id: Option<String>,
        provider_id: String,
        model: String,
        thinking_level: Option<String>,
        text: String,
        message_id: String,
    },
    CancelTurn {
        chat_id: String,
    },
    DecideApproval {
        reply: aiden_feature_approvals::ApprovalReply,
    },
    ExpandToMain {
        request: QuickChatExpandRequest,
    },
    ReloadChats,
    ReloadWorkspaces,
    ReloadAgentSlider,
    /// Pinned or recent models changed in Quick Chat's picker.
    ReloadSettings,
    /// `quickChat:openSettings(section)`: show Settings on that section in the main window.
    OpenSettings {
        section: String,
    },
}

/// Commands sent from the main `App` (global shortcut / IPC / menu) to the Quick Chat window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickChatWindowCommand {
    Toggle(QuickChatOpenSource),
    Show,
    Hide,
    Blur,
    Refresh,
}

struct BridgeInner {
    runtime: Option<QuickChatRuntime>,
    snapshot: QuickChatSnapshot,
    to_main: VecDeque<QuickChatMainCommand>,
    to_window: VecDeque<QuickChatWindowCommand>,
    main_handle: Option<rune::AppHandle<App>>,
    qc_app_handle: Option<rune::AppHandle<QuickChatWindow>>,
    qc_window_handle: Option<rune::WindowHandle>,
    tickets: Arc<Mutex<DesktopHandoffTicketStore>>,
    visible: bool,
    window_mode: QuickChatWindowMode,
    bounds: Option<RectBounds>,
    work_area_override: Option<RectBounds>,
    /// Tracks whether an `ExpandToMain` command requested raising the main window.
    main_window_open_requests: u64,
}

impl Default for BridgeInner {
    fn default() -> Self {
        Self {
            runtime: None,
            snapshot: QuickChatSnapshot::default(),
            to_main: VecDeque::new(),
            to_window: VecDeque::new(),
            main_handle: None,
            qc_app_handle: None,
            qc_window_handle: None,
            tickets: Arc::new(Mutex::new(DesktopHandoffTicketStore::new())),
            visible: false,
            window_mode: QuickChatWindowMode::Starter,
            bounds: None,
            work_area_override: None,
            main_window_open_requests: 0,
        }
    }
}

/// Thread-safe bridge between the main [`App`] and the secondary [`QuickChatWindow`].
#[derive(Default)]
pub struct QuickChatBridge {
    inner: Mutex<BridgeInner>,
    attachment_admission: aiden_chat_orchestration::attachment_ingestion::AttachmentIngestionAdmission,
}

impl QuickChatBridge {
    /// Creates an empty bridge; attach runtime and Rune handles during app setup.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The room both windows share for reading attached files.
    pub fn attachment_admission(
        &self,
    ) -> &aiden_chat_orchestration::attachment_ingestion::AttachmentIngestionAdmission {
        &self.attachment_admission
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BridgeInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Populates the shared runtime services from the main `App`.
    pub fn attach_runtime(&self, runtime: QuickChatRuntime) {
        self.lock().runtime = Some(runtime);
    }

    /// Attaches the live Rune window handles once `rune_app` creates both windows.
    pub fn attach_handles(
        &self,
        main_handle: rune::AppHandle<App>,
        qc_app_handle: rune::AppHandle<QuickChatWindow>,
        qc_window_handle: rune::WindowHandle,
    ) {
        let mut g = self.lock();
        g.main_handle = Some(main_handle);
        g.qc_app_handle = Some(qc_app_handle);
        g.qc_window_handle = Some(qc_window_handle);
    }

    /// Overrides the logical display work area (used by deterministic headless tests).
    pub fn set_work_area_override(&self, area: Option<RectBounds>) {
        self.lock().work_area_override = area;
    }

    /// Current visibility reported by the Quick Chat window.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.lock().visible
    }

    /// Current window mode reported by the Quick Chat window.
    #[must_use]
    pub fn window_mode(&self) -> QuickChatWindowMode {
        self.lock().window_mode
    }

    /// Last applied logical bounds of the Quick Chat window.
    #[must_use]
    pub fn bounds(&self) -> Option<RectBounds> {
        self.lock().bounds
    }

    /// Number of times `ExpandToMain` asked to raise the main window.
    #[must_use]
    pub fn main_window_open_requests(&self) -> u64 {
        self.lock().main_window_open_requests
    }

    /// Whether there are pending commands for the main `App`.
    #[must_use]
    pub fn has_main_commands(&self) -> bool {
        !self.lock().to_main.is_empty()
    }

    /// Whether there are pending commands for the Quick Chat window.
    #[must_use]
    pub fn has_window_commands(&self) -> bool {
        !self.lock().to_window.is_empty()
    }

    /// Enqueues a command for the Quick Chat window and wakes its Rune host.
    pub fn send_to_window(&self, cmd: QuickChatWindowCommand) {
        let handle = {
            let mut g = self.lock();
            g.to_window.push_back(cmd);
            g.qc_app_handle.clone()
        };
        if let Some(h) = handle {
            h.wake();
        }
    }

    /// Enqueues a command for the main `App` and wakes its Rune host.
    pub fn send_to_main(&self, cmd: QuickChatMainCommand, open_main: bool) {
        let handle = {
            let mut g = self.lock();
            g.to_main.push_back(cmd);
            if open_main {
                g.main_window_open_requests += 1;
            }
            g.main_handle.clone()
        };
        if let Some(h) = handle {
            if open_main {
                h.open();
            }
            h.wake();
        }
    }

    /// Drains all pending commands for the main `App`.
    pub fn drain_main_commands(&self) -> Vec<QuickChatMainCommand> {
        self.lock().to_main.drain(..).collect()
    }

    /// Drains all pending commands for the Quick Chat window.
    pub fn drain_window_commands(&self) -> Vec<QuickChatWindowCommand> {
        self.lock().to_window.drain(..).collect()
    }

    /// Pushes an updated snapshot from the main `App` and wakes the Quick Chat window if changed.
    /// `next.generation` is ignored (the bridge bumps it on change); a `next.look` of `None`
    /// keeps the current look.
    pub fn push_snapshot(&self, next: QuickChatSnapshot) {
        let QuickChatSnapshot {
            settings,
            providers,
            models,
            slider_shortcuts,
            workspaces,
            look,
            now,
            live_turns,
            turn_errors,
            pending_approvals,
            ..
        } = next;
        let wake_handle = {
            let mut g = self.lock();
            let look = look.or(g.snapshot.look);
            let changed = g.snapshot.settings != settings
                || g.snapshot.providers != providers
                || (!Arc::ptr_eq(&g.snapshot.models, &models) && g.snapshot.models != models)
                || g.snapshot.slider_shortcuts != slider_shortcuts
                || g.snapshot.workspaces != workspaces
                || g.snapshot.live_turns != live_turns
                || g.snapshot.turn_errors != turn_errors
                || g.snapshot.pending_approvals != pending_approvals
                || match (&g.snapshot.look, &look) {
                    (Some((p, t, m)), Some((np, nt, nm))) => {
                        p.window_base != np.window_base
                            || p.text != np.text
                            || t.regular.size != nt.regular.size
                            || m.reduced != nm.reduced
                    }
                    (old, new) => old.is_none() != new.is_none(),
                };
            g.snapshot.now = now;
            if changed {
                g.snapshot.settings = settings;
                g.snapshot.providers = providers;
                g.snapshot.models = models;
                g.snapshot.slider_shortcuts = slider_shortcuts;
                g.snapshot.workspaces = workspaces;
                g.snapshot.look = look;
                g.snapshot.live_turns = live_turns;
                g.snapshot.turn_errors = turn_errors;
                g.snapshot.pending_approvals = pending_approvals;
                g.snapshot.generation = g.snapshot.generation.wrapping_add(1);
                g.qc_app_handle.clone()
            } else {
                None
            }
        };
        if let Some(h) = wake_handle {
            h.wake();
        }
    }

    /// Applies a write Quick Chat just made to the mirrored snapshot, so the window reads it back
    /// before the main `App` pushes its next snapshot.
    fn update_snapshot(&self, apply: impl FnOnce(&mut QuickChatSnapshot)) {
        apply(&mut self.lock().snapshot);
    }

    /// Reads the current snapshot.
    #[must_use]
    pub fn snapshot(&self) -> QuickChatSnapshot {
        self.lock().snapshot.clone()
    }

    /// Reads the current logical clock timestamp from the main `App` (or runtime clock).
    #[must_use]
    pub fn now(&self) -> i64 {
        let g = self.lock();
        if let Some(rt) = &g.runtime { rt.clock.now_ms() } else { g.snapshot.now }
    }

    fn runtime(&self) -> Option<QuickChatRuntime> {
        self.lock().runtime.clone()
    }

    fn compact_stage(&self) -> bool {
        self.lock().runtime.as_ref().is_some_and(|runtime| runtime.compact_stage)
    }

    fn window_handle(&self) -> Option<rune::WindowHandle> {
        self.lock().qc_window_handle.clone()
    }

    fn app_handle(&self) -> Option<rune::AppHandle<QuickChatWindow>> {
        self.lock().qc_app_handle.clone()
    }

    fn tickets(&self) -> Arc<Mutex<DesktopHandoffTicketStore>> {
        Arc::clone(&self.lock().tickets)
    }

    fn work_area(&self) -> RectBounds {
        if let Some(area) = self.lock().work_area_override {
            return area;
        }
        resolve_cursor_work_area()
    }

    /// `windowWorkArea(window)`: the work area of the display holding `bounds` (its centre), for
    /// mode transitions, so a Quick Chat opened on a secondary display resizes on that display.
    fn work_area_for(&self, bounds: RectBounds) -> RectBounds {
        if let Some(area) = self.lock().work_area_override {
            return area;
        }
        work_area_at(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
    }
}

/// The work area of the display holding the point, else [`resolve_cursor_work_area`].
pub(crate) fn work_area_at(x: i32, y: i32) -> RectBounds {
    rune::displays()
        .iter()
        .map(logical_work_area)
        .find(|a| x >= a.x && x < a.x + a.width && y >= a.y && y < a.y + a.height)
        .unwrap_or_else(resolve_cursor_work_area)
}

fn logical_work_area(display: &rune::Display) -> RectBounds {
    let scale = if display.scale.is_finite() && display.scale > 0.0 { display.scale } else { 1.0 };
    let ((x, y), (w, h)) = display.work_area();
    RectBounds {
        x: (f64::from(x) / scale).round() as i32,
        y: (f64::from(y) / scale).round() as i32,
        width: ((f64::from(w) / scale).round() as i32).max(1),
        height: ((f64::from(h) / scale).round() as i32).max(1),
    }
}

/// `cursorWorkArea()`: the logical work area to open Quick Chat on, via `rune::displays()`,
/// falling back to `DEFAULT_WORK_AREA` when headless.
///
/// Electron uses the display nearest the cursor. Rune (pinned rev) exposes no global pointer
/// location, so this takes the primary display; see `.orch/reports/R-G-quickchat2.md`.
#[must_use]
pub fn resolve_cursor_work_area() -> RectBounds {
    let displays = rune::displays();
    displays.iter().find(|d| d.primary).or_else(|| displays.first()).map_or(DEFAULT_WORK_AREA, logical_work_area)
}

/// State owned by the secondary Quick Chat Rune window.
pub struct QuickChatWindow {
    /// Floating Quick Chat UI state machine.
    pub state: FloatingChatState,
    /// Shared bridge to the main [`App`].
    pub bridge: Arc<QuickChatBridge>,
    /// Last applied logical bounds of this window (`compute_quick_chat_initial_bounds` / transition).
    pub bounds: Option<RectBounds>,
    /// The model popover's data, shared with the bridge snapshot.
    pub models: Arc<QuickChatModels>,
    /// The window's own Sonner stack (`<Toaster position="bottom-center" offset={16} />`).
    pub toasts: aiden_ui::toast::ToastStack,
    last_generation: u64,
    turn_seen_live: bool,
    pending_turn_start: bool,
}

impl QuickChatWindow {
    /// Constructs a new Quick Chat window bound to `bridge`.
    #[must_use]
    pub fn new(bridge: Arc<QuickChatBridge>) -> Self {
        Self {
            state: FloatingChatState::default(),
            models: bridge.snapshot().models,
            bridge,
            bounds: None,
            toasts: aiden_ui::toast::ToastStack::new(),
            last_generation: 0,
            turn_seen_live: false,
            pending_turn_start: false,
        }
    }

    /// Shows a toast in this window's toaster.
    pub fn push_toast(&mut self, kind: aiden_ui::toast::ToastKind, title: &str) {
        let spec =
            aiden_ui::toast::ToastSpec { kind, title: title.to_owned(), ..aiden_ui::toast::ToastSpec::default() };
        let now = self.bridge.now() as f64;
        self.toasts.push(spec, crate::app::toast_height(false), now);
    }

    /// The toasts that have not started leaving.
    #[must_use]
    pub fn live_toasts(&self) -> Vec<String> {
        self.toasts
            .placements()
            .into_iter()
            .filter(|p| !p.removed)
            .filter_map(|p| self.toasts.spec(p.id).map(|s| s.title.clone()))
            .collect()
    }

    fn mirror_window_meta(&self) {
        let mut g = self.bridge.lock();
        g.visible = self.state.visible;
        g.window_mode = self.state.window_mode;
        g.bounds = self.bounds;
    }

    fn apply_bounds(&mut self, bounds: RectBounds, tx: Option<&mut Tx>) {
        self.bounds = Some(bounds);
        let size = (bounds.width as f32, bounds.height as f32);
        if let Some(tx) = tx {
            tx.resize_window_instant(size);
        }
        if let Some(handle) = self.bridge.window_handle() {
            handle.resize_instant(size);
            handle.set_logical_position((f64::from(bounds.x), f64::from(bounds.y)));
        }
        self.mirror_window_meta();
    }

    /// `suppressQuickChatBlurHide(durationMs)`: extends (never shortens) the blur suppression.
    fn suppress_blur_hide(&mut self, duration_ms: i64) {
        let clamped = duration_ms.clamp(0, MAX_BLUR_SUPPRESS_MS);
        let until = self.bridge.now() + clamped;
        self.state.suppress_blur_until_ms = self.state.suppress_blur_until_ms.max(until);
    }

    /// `showQuickChat`: places the window for its current mode on the cursor display, then shows
    /// and focuses it, ignoring blur for `DEFAULT_BLUR_SUPPRESS_MS`.
    pub fn show_window(&mut self, tx: Option<&mut Tx>) {
        self.suppress_blur_hide(DEFAULT_BLUR_SUPPRESS_MS);
        self.state.window_mode = resolve_quick_chat_mode_on_hide(self.state.window_mode);
        let work_area = self.bridge.work_area();
        let bounds = compute_quick_chat_initial_bounds_with_stage(
            work_area,
            self.state.window_mode,
            self.bridge.compact_stage(),
        );
        self.apply_bounds(bounds, tx);
        on_quick_chat_opened(self);
        self.mirror_window_meta();
        if let Some(handle) = self.bridge.window_handle() {
            handle.open();
        } else if let Some(handle) = self.bridge.app_handle() {
            handle.open();
        }
    }

    /// `hideQuickChat`: hides the window (keeping its state, as Electron's `hide()` does),
    /// resetting `starter-popover` back to `starter` while preserving `modal`.
    pub fn hide_window(&mut self, _tx: Option<&mut Tx>) {
        self.state.suppress_blur_until_ms = 0;
        let next_mode = resolve_quick_chat_mode_on_hide(self.state.window_mode);
        self.state.window_mode = next_mode;
        on_quick_chat_hidden(self);
        self.mirror_window_meta();
        // Never `Tx::close_window`: a close destroys the window's host and with it the open
        // chat and `modal` mode that the next show must restore.
        if let Some(handle) = self.bridge.window_handle() {
            handle.hide();
        }
    }

    /// Toggles the Quick Chat window open or hidden.
    pub fn toggle_window(&mut self, _source: QuickChatOpenSource, tx: Option<&mut Tx>) -> bool {
        if self.state.visible {
            self.hide_window(tx);
            false
        } else {
            self.show_window(tx);
            true
        }
    }

    /// Handles a window blur event, honoring `quickChatKeepOpenOnBlur` and suppression.
    pub fn handle_blur(&mut self, tx: Option<&mut Tx>) {
        if !self.state.visible {
            return;
        }
        let settings = self.qc_settings();
        let hide_now = should_hide_quick_chat_on_blur(BlurHideInput {
            mode: self.state.window_mode,
            keep_open_on_blur: settings.quick_chat_keep_open_on_blur,
            now: self.bridge.now(),
            suppress_blur_until: self.state.suppress_blur_until_ms,
        });
        if hide_now {
            self.hide_window(tx);
        }
    }

    /// Applies a mode transition (`starter` / `starter-popover` / `modal`), anchoring the bottom edge.
    fn apply_mode(&mut self, mode: QuickChatWindowMode) {
        let decision = resolve_next_quick_chat_mode(NextModeInput {
            current_mode: self.state.window_mode,
            requested_mode: mode,
            is_visible: self.state.visible,
        });
        self.state.window_mode = decision.mode;
        if decision.apply_resize {
            self.suppress_blur_hide(DEFAULT_BLUR_SUPPRESS_MS);
            let next_bounds = match self.bounds {
                Some(current) => compute_quick_chat_transition_bounds_with_stage(
                    current,
                    self.bridge.work_area_for(current),
                    decision.mode,
                    self.bridge.compact_stage(),
                ),
                None => compute_quick_chat_initial_bounds_with_stage(
                    self.bridge.work_area(),
                    decision.mode,
                    self.bridge.compact_stage(),
                ),
            };
            self.apply_bounds(next_bounds, None);
        } else {
            self.mirror_window_meta();
        }
    }

    /// Syncs mirrored live-turn progress and completion from the main `App`'s single turn runner.
    fn sync_from_bridge(&mut self) -> bool {
        let snap = self.bridge.snapshot();
        let mut dirty = snap.generation != self.last_generation;
        if dirty {
            self.last_generation = snap.generation;
            sync_from_host(self);
        }

        let Some(chat_id) = self.state.chat.as_ref().map(|c| c.id.clone()) else {
            self.turn_seen_live = false;
            self.pending_turn_start = false;
            if self.state.approvals.pending.is_some() {
                *self.state.approvals = crate::quick_chat::state::quick_chat_approvals();
                dirty = true;
            }
            return dirty;
        };

        match snap.pending_approvals.get(&chat_id) {
            Some(mirror) => {
                let needs_present = self.state.approvals.pending.as_ref() != Some(&mirror.pending)
                    || self.state.approvals.pending_count != mirror.pending_count;
                if needs_present {
                    self.state.approvals.present(mirror.pending.clone(), mirror.pending_count);
                    dirty = true;
                }
                if let Some(err) = &mirror.reply_error
                    && self.state.approvals.reply.is_deciding()
                {
                    // React `FloatingChatApp.handleApprovalDecision` shows a toast on error and
                    // clears `approvalDeciding` (never an inline error on the approval card).
                    let message =
                        if err.trim().is_empty() { "Could not submit approval decision." } else { err.as_str() };
                    self.push_toast(aiden_ui::toast::ToastKind::Error, message);
                    // Reset `ReplyMachine` back to `Idle` (passing `""` clears deciding for any id
                    // without storing an inline error on Quick Chat's card).
                    self.state.approvals.reply.present("");
                    dirty = true;
                }
            }
            None => {
                if let Some(id) = self.state.approvals.pending.as_ref().map(|p| p.approval_id.clone()) {
                    if self.state.approvals.reply.is_deciding() {
                        self.state.approvals.settle(&id, Ok(()));
                    } else {
                        self.state.approvals.withdraw(&id);
                    }
                    // React's FloatingChatApp removes the answered approval rather than showing ApprovalStatusLine.
                    self.state.approvals.clear_answered();
                    dirty = true;
                }
            }
        }

        if let Some(live) = snap.live_turns.get(&chat_id) {
            self.turn_seen_live = true;
            self.pending_turn_start = false;
            if self.state.streaming_text.as_deref() != Some(live.text.as_str()) {
                self.state.streaming_text = Some(live.text.clone());
                dirty = true;
            }
            if let Some(stream_id) = &live.stream_id
                && self.state.active_stream_id.as_deref() != Some(stream_id.as_str())
            {
                self.state.active_stream_id = Some(stream_id.clone());
                dirty = true;
            }
        } else if let Some(error) = snap.turn_errors.get(&chat_id)
            && (self.turn_seen_live || self.pending_turn_start || self.state.streaming_text.is_some())
        {
            self.finish_turn_from_store(&chat_id, Some(error));
            dirty = true;
        } else if self.turn_seen_live && self.state.streaming_text.is_some() {
            self.finish_turn_from_store(&chat_id, snap.turn_errors.get(&chat_id));
            dirty = true;
        }

        dirty
    }

    /// `settings:set({ pinnedModels | recentModels })` on the shared settings store.
    fn save_model_preference(&self, key: &str, models: &[String]) -> Result<(), String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let mut patch = Object::new();
        patch.insert(key, Value::Array(models.iter().map(|m| Value::from(m.as_str())).collect()));
        rt.stores.patch_settings(patch).map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadSettings, false);
        Ok(())
    }

    fn finish_turn_from_store(&mut self, chat_id: &str, turn_error: Option<&String>) {
        self.turn_seen_live = false;
        self.pending_turn_start = false;
        self.state.streaming_text = None;
        self.state.active_stream_id = None;
        self.state.buffered_stream_text.clear();
        self.state.stream_frame_dirty = false;
        *self.state.approvals = crate::quick_chat::state::quick_chat_approvals();

        let stored = self.bridge.runtime().and_then(|rt| rt.chats.get(chat_id).ok().flatten());
        if let Some(obj) = &stored {
            self.state.chat = Some(chat_from_store_object(obj));
        }
        if let Some(error) = turn_error {
            let last = stored
                .as_ref()
                .and_then(|obj| obj.get("messages"))
                .and_then(Value::as_array)
                .and_then(|messages| messages.last())
                .and_then(Value::as_object);
            let persisted_failure = last.is_some_and(|m| {
                m.get("role").and_then(Value::as_str) == Some("assistant") && m.get("providerFailure").is_some()
            });
            if !persisted_failure {
                self.state.error = Some(error.clone());
            }
        }
        drain_queued_follow_up(self);
    }
}

fn placeholder_qc_init() -> QuickChatWindow {
    unreachable!("QuickChatWindow is always constructed via App::init")
}

/// Builds the Rune [`WindowSpec`] for the Quick Chat secondary window (`shell.md` §1.3).
pub fn window_spec(bridge: Arc<QuickChatBridge>) -> WindowSpec<QuickChatWindow> {
    let initial = QuickChatWindowMode::Starter.stage_size();
    let spec = rune::AppSpec {
        min_size: Some((0.0, 0.0)),
        poll: Some(poll),
        on_key: Some(on_key),
        ..rune::AppSpec::new(
            QUICK_CHAT_WINDOW_TITLE,
            (initial.width as f32, initial.height as f32),
            placeholder_qc_init,
            view,
        )
    };
    let app = rune::App::new(spec)
        .init(move || QuickChatWindow::new(bridge))
        .frame_latency(1)
        .prewarm_effects(rune::PrewarmEffects::NONE)
        .release_gpu_when_closed();
    let configured = quick_chat_window_options(QuickChatWindowMode::Starter).macos(|native| native.shadow(false));
    let mut win = WindowSpec::from_app(QUICK_CHAT_WINDOW_KEY, app)
        .options(configured)
        .resize_anchor(ResizeAnchor::Bottom)
        .on_focus(on_focus)
        .on_close_request(on_close_request)
        .on_close(on_close);
    win.on_created = Some(Box::new(|handle| {
        handle.set_always_on_top(true);
    }));
    win
}

/// `AppSpec::view` for [`QuickChatWindow`]: renders the transparent floating stage when visible.
pub fn view(qc: &QuickChatWindow, _cx: &mut rune::Cx<QuickChatWindow>) -> El {
    if !qc.state.visible {
        return el().key("quick-chat-hidden").w_full().h_full();
    }
    let stage = crate::quick_chat::view::floating_chat_view(qc);
    if qc.toasts.ids().is_empty() {
        return stage;
    }
    let (p, t, m) = QuickChatHost::qc_look(qc);
    let on_action: aiden_ui::components::ToastActionHandler<QuickChatWindow> =
        std::rc::Rc::new(|qc: &mut QuickChatWindow, id, _action: &str, _: &mut Tx| {
            let now = qc.bridge.now() as f64;
            qc.toasts.dismiss(id, now);
        });
    // `quick-chat/main.tsx`: `position="bottom-center" offset={16}`, and on a window at most
    // 600 wide `mobileOffset={{ bottom: 16, left: 68, right: 68 }}`.
    let placement = aiden_ui::components::toast_view::ToasterPlacement {
        bottom: true,
        offset: 16.0,
        mobile_offset: Some((16.0, 68.0, 68.0)),
    };
    let viewport = QuickChatHost::qc_viewport(qc);
    stage.child(
        el().key("quick-chat-toasts")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .paint_order(crate::view::PORTAL_PAINT_ORDER)
            .child(aiden_ui::components::toast_view::toaster_at(
                &qc.toasts, viewport, placement, on_action, &m, &p, &t,
            )),
    )
}

/// `AppSpec::poll` for [`QuickChatWindow`]: drains commands from main `App` and mirrors live turns.
pub fn poll(qc: &mut QuickChatWindow, _dt: f64, tx: &mut Tx) -> bool {
    let mut dirty = false;
    for cmd in qc.bridge.drain_window_commands() {
        dirty = true;
        match cmd {
            QuickChatWindowCommand::Toggle(source) => {
                qc.toggle_window(source, Some(tx));
            }
            QuickChatWindowCommand::Show => {
                qc.show_window(Some(tx));
            }
            QuickChatWindowCommand::Hide => {
                qc.hide_window(Some(tx));
            }
            QuickChatWindowCommand::Blur => {
                qc.handle_blur(Some(tx));
            }
            QuickChatWindowCommand::Refresh => {
                sync_from_host(qc);
            }
        }
    }
    if qc.sync_from_bridge() {
        dirty = true;
    }
    let before = qc.toasts.clone();
    qc.toasts.tick(qc.bridge.now() as f64);
    dirty |= qc.toasts != before;
    if !qc.toasts.ids().is_empty() {
        // As the main window: Sonner's timers are coarse, a quarter second keeps exits on time.
        tx.wake_after(std::time::Duration::from_millis(250));
    }
    dirty
}

/// `WindowSpec::on_focus` for [`QuickChatWindow`]: hides on blur unless a pinned modal keeps it open.
pub fn on_focus(qc: &mut QuickChatWindow, focused: bool, tx: &mut Tx) {
    if !focused {
        qc.handle_blur(Some(tx));
    }
}

/// `WindowSpec::on_close_request` for [`QuickChatWindow`]: a native close (⌘W, the window
/// menu) only hides Quick Chat, as Electron's `close` handler does with `preventDefault()`.
pub fn on_close_request(qc: &mut QuickChatWindow, tx: &mut Tx) -> rune::CloseResponse {
    qc.hide_window(Some(tx));
    rune::CloseResponse::Defer
}

/// `WindowSpec::on_close` for [`QuickChatWindow`]: keeps state hidden and resets transient popovers.
pub fn on_close(qc: &mut QuickChatWindow, _tx: &mut Tx) {
    if qc.state.visible {
        let next_mode = resolve_quick_chat_mode_on_hide(qc.state.window_mode);
        qc.state.window_mode = next_mode;
        on_quick_chat_hidden(qc);
        qc.mirror_window_meta();
    }
}

/// `AppSpec::on_key` for [`QuickChatWindow`]: Escape closes popovers/dialogs or hides Quick Chat.
pub fn on_key(qc: &mut QuickChatWindow, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(direction) = agent_slider_shortcut(qc, ev, tx) {
        // ⌥⌘[ / ⌥⌘] unless rebound: the neighbouring stop that can run, nothing while a reply
        // runs or a send is in flight (`agentSliderStepTarget`).
        aiden_feature_models::popover::step_agent_slider(qc, direction);
        return true;
    }
    if ev.key == Key::Escape {
        if qc.state.attach_dialog_open {
            qc.state.attach_dialog_open = false;
            return true;
        }
        if qc.state.approvals.ui.menu_open {
            qc.state.approvals.ui.menu_open = false;
            return true;
        }
        if qc.state.status_menu_open {
            qc.state.status_menu_open = false;
            return true;
        }
        if qc.state.models_ui.popover.open {
            aiden_feature_models::popover::set_popover_open(qc, false, tx);
            return true;
        }
        if qc.state.target_popover_open {
            qc.state.target_popover_open = false;
            if qc.state.window_mode == QuickChatWindowMode::StarterPopover {
                qc.apply_mode(QuickChatWindowMode::Starter);
            }
            return true;
        }
        if qc.state.visible {
            qc.hide_window(Some(tx));
            return true;
        }
    }
    false
}

/// The Agent Slider step shortcuts (`agentSlider.next` / `.previous`): Quick Chat has no command
/// system, so it matches the main window's effective bindings itself.
fn agent_slider_shortcut(qc: &QuickChatWindow, ev: &KeyEvent, tx: &Tx) -> Option<isize> {
    let platform = aiden_core::Platform::current();
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, platform);
    if dom.repeat {
        return None;
    }
    let keyboard = aiden_keymap::accelerator::KeyboardPlatform::from_host(platform);
    let [previous, next] = qc.bridge.snapshot().slider_shortcuts;
    let matches = |accelerator: &Option<String>| {
        accelerator.as_deref().is_some_and(|a| aiden_keymap::accelerator::matches_accelerator(&dom.event, a, keyboard))
    };
    if matches(&next) {
        Some(1)
    } else if matches(&previous) {
        Some(-1)
    } else {
        None
    }
}

/// Returns the default `WindowOptions::launcher_panel()` configuration for verification/tests.
#[must_use]
pub fn launcher_panel_options() -> WindowOptions {
    WindowOptions::launcher_panel().macos(|native| native.shadow(false))
}

impl QuickChatHost for QuickChatWindow {
    fn qc_state(&self) -> &FloatingChatState {
        &self.state
    }

    fn qc_state_mut(&mut self) -> &mut FloatingChatState {
        &mut self.state
    }

    fn qc_settings(&self) -> QuickChatSettingsData {
        self.bridge.snapshot().settings
    }

    fn qc_providers(&self) -> Vec<QuickChatProvider> {
        self.bridge.snapshot().providers
    }

    fn qc_workspaces(&self) -> Vec<QuickChatWorkspace> {
        self.bridge.snapshot().workspaces
    }

    fn qc_look(&self) -> (Pal, Type, Motion) {
        self.bridge.snapshot().look.unwrap_or_else(|| {
            let applied =
                aiden_theme::apply(&aiden_theme::AppearanceConfig::default(), aiden_theme::SystemAppearance::default());
            (Pal::new(&applied), Type::of(&applied), Motion::new(false))
        })
    }

    fn qc_set_mode(&mut self, mode: QuickChatWindowMode) {
        self.apply_mode(mode);
    }

    fn qc_hide(&mut self) {
        self.hide_window(None);
    }

    fn qc_suppress_blur(&mut self, ms: u64) {
        self.suppress_blur_hide(i64::try_from(ms).unwrap_or(MAX_BLUR_SUPPRESS_MS));
    }

    fn qc_expand_to_main(&mut self, req: QuickChatExpandRequest) -> QuickChatExpandResult {
        let tickets = self.bridge.tickets();
        let nav_target = Arc::new(Mutex::new(None::<String>));
        let nav_c = Arc::clone(&nav_target);

        struct WindowPort;
        impl QuickChatWindowControlPort for WindowPort {
            fn toggle_quick_chat(&self, _: QuickChatOpenSource) -> bool {
                true
            }
            fn hide_quick_chat(&self) {}
            fn set_quick_chat_mode(&self, _: QuickChatWindowMode) {}
            fn suppress_quick_chat_blur_hide(&self, _: Option<u64>) {}
            fn reset_quick_chat_blur_suppression(&self) {}
            fn notify_quick_chat_handoff_complete(&self, _: QuickChatHandoffCompletePayload) {}
        }
        struct WindowHooks {
            nav: Arc<Mutex<Option<String>>>,
        }
        impl QuickChatHandlerHooks for WindowHooks {
            fn navigate_main_window(&self, path: &str) -> Result<(), String> {
                *self.nav.lock().unwrap_or_else(PoisonError::into_inner) = Some(path.to_owned());
                Ok(())
            }
        }

        let core =
            QuickChatHandlerCore::new(Arc::new(WindowPort), Arc::clone(&tickets), Arc::new(WindowHooks { nav: nav_c }));
        let payload = expand_request_to_json(&req);
        let Ok(res) = core.expand_to_main(QuickChatEventSender::QuickChat, &payload) else {
            return QuickChatExpandResult { ok: false };
        };
        if !res.ok {
            return res;
        }

        let handoff_payload = match &req {
            QuickChatExpandRequest::Draft { .. } => QuickChatHandoffCompletePayload::Draft,
            QuickChatExpandRequest::Chat { chat_id, .. } => {
                let _claimed = tickets.lock().unwrap_or_else(PoisonError::into_inner).claim_chat(chat_id);
                QuickChatHandoffCompletePayload::Chat { chat_id: chat_id.clone() }
            }
        };
        on_handoff_complete(self, handoff_payload);
        self.hide_window(None);
        self.bridge.send_to_main(QuickChatMainCommand::ExpandToMain { request: req }, true);
        QuickChatExpandResult { ok: true }
    }

    fn qc_create_no_workspace(&mut self) -> Result<QuickChatWorkspace, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let saved = rt.workspaces.create_no_workspace()?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadWorkspaces, false);
        let saved_id = saved.get("id").and_then(Value::as_str).unwrap_or("default").to_owned();
        let name = saved.get("name").and_then(Value::as_str).unwrap_or(crate::workspaces::NO_WORKSPACE_NAME).to_owned();
        let fp = saved.get("folderPath").and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(QuickChatWorkspace { id: saved_id, name, folder_path: fp, no_workspace: true })
    }

    fn qc_create_with_first_message(&mut self, req: CreateFirstMessageReq) -> Result<QuickChatChat, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let chats_dir = rt.paths.user_data.join("chats");
        crate::write_guard::check(&chats_dir.join("index.json"), &rt.paths);
        aiden_fs::ensure_private_directory(&chats_dir, aiden_fs::Existing::Harden, &rt.paths.home, &rt.paths.user_data)
            .map_err(|e| e.to_string())?;
        let msg_id = rt.ids.uuid();
        let mut message = json!({
            "id": msg_id,
            "role": "user",
            "content": req.content,
            "createdAt": rt.clock.now_ms() as f64,
        });
        if !req.attachments.is_empty() {
            let atts: Vec<Value> = req.attachments.iter().map(QuickChatAttachment::to_value).collect();
            if let Some(obj) = message.as_object_mut() {
                obj.insert("attachments", Value::Array(atts));
            }
        }
        let created = rt
            .chats
            .create_with_first_message(FirstMessageChat {
                id: req.draft_id.clone(),
                title: None,
                workspace_id: req.workspace_id.clone(),
                ephemeral: req.ephemeral,
                provider_id: Some(req.provider_id.clone()),
                model: Some(req.model.clone()),
                thinking_level: req.thinking_level.clone(),
                turn_id: msg_id.clone(),
                fingerprint: msg_id,
                message,
                assert_current: &|| Ok(()),
            })
            .map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(chat_from_store_object(&created))
    }

    fn qc_append_message(
        &mut self,
        chat_id: &str,
        content: &str,
        attachments: &[QuickChatAttachment],
    ) -> Result<QuickChatChat, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let msg_id = rt.ids.uuid();
        let mut message = json!({
            "id": msg_id,
            "role": "user",
            "content": content,
            "createdAt": rt.clock.now_ms() as f64,
        });
        if !attachments.is_empty() {
            let atts: Vec<Value> = attachments.iter().map(QuickChatAttachment::to_value).collect();
            if let Some(obj) = message.as_object_mut() {
                obj.insert("attachments", Value::Array(atts));
            }
        }
        let updated = rt.chats.append_message(chat_id, &message, AppendMeta::default()).map_err(|e| e.to_string())?;
        Ok(chat_from_store_object(&updated))
    }

    fn qc_promote_ephemeral(&mut self, chat_id: &str) -> Result<Option<QuickChatChat>, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let promoted = rt.chats.promote_ephemeral(chat_id).map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(promoted.as_ref().map(chat_from_store_object))
    }

    fn qc_attach_workspace(&mut self, chat_id: &str, workspace_id: &str) -> Result<Option<QuickChatChat>, String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        let attached = super::state::attach_quick_chat(&rt.chat_application, chat_id, workspace_id)?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadWorkspaces, false);
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(Some(chat_from_store_object(&attached)))
    }

    fn qc_remove_chat(&mut self, chat_id: &str) -> Result<(), String> {
        let rt = self.bridge.runtime().ok_or_else(|| "Aiden is still starting.".to_owned())?;
        rt.chats.remove(chat_id).map_err(|e| e.to_string())?;
        self.bridge.send_to_main(QuickChatMainCommand::ReloadChats, false);
        Ok(())
    }

    fn qc_set_chat_model(
        &mut self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> PendingModelSaveOutcome {
        let Some(rt) = self.bridge.runtime() else {
            return PendingModelSaveOutcome::Immediate(Err("Aiden is still starting.".to_owned()));
        };
        let res = rt
            .chats
            .set_chat_model_selection(chat_id, provider_id, model, None, Some(thinking_level))
            .map(|obj| chat_from_store_object(&obj))
            .map_err(|e| e.to_string());
        PendingModelSaveOutcome::Immediate(res)
    }

    fn qc_set_agent_slider(&mut self, slider: QuickChatAgentSlider) -> PendingSliderSaveOutcome {
        let Some(rt) = self.bridge.runtime() else {
            return PendingSliderSaveOutcome::Immediate(Err("Aiden is still starting.".to_owned()));
        };
        // `settings:setAgentSlider`: the portable `config.json` the main window reads too.
        match crate::hosts::models::persist_agent_slider(&rt.stores, &slider_view(&slider), false) {
            Ok(saved) => {
                self.bridge.update_snapshot(|snap| {
                    snap.settings.agent_slider = saved.as_ref().map(quick_chat_slider);
                    Arc::make_mut(&mut snap.models).slider.clone_from(&saved);
                });
                self.bridge.send_to_main(QuickChatMainCommand::ReloadAgentSlider, false);
                PendingSliderSaveOutcome::Immediate(Ok(saved.as_ref().map_or(slider, quick_chat_slider)))
            }
            Err(e) => PendingSliderSaveOutcome::Immediate(Err(e)),
        }
    }

    fn qc_start_generation(&mut self, req: StartGenerationReq) -> StartGenerationResult {
        let last_msg = self
            .state
            .chat
            .as_ref()
            .and_then(|c| c.messages.last())
            .map(|m| (m.id.clone(), m.content.clone()))
            .unwrap_or_else(|| {
                let fallback_id =
                    self.bridge.runtime().map(|rt| rt.ids.uuid()).unwrap_or_else(|| req.stream_id.clone());
                (fallback_id, String::new())
            });
        self.turn_seen_live = false;
        self.pending_turn_start = true;
        self.state.active_stream_id = Some(req.stream_id.clone());
        self.bridge.send_to_main(
            QuickChatMainCommand::StartTurn {
                chat_id: req.chat_id,
                workspace_id: Some(req.workspace_id),
                provider_id: req.provider_id,
                model: req.model,
                thinking_level: req.thinking_level,
                text: last_msg.1,
                message_id: last_msg.0,
            },
            false,
        );
        StartGenerationResult { stream_id: req.stream_id, accepted: true, started: true, error: None }
    }

    fn qc_cancel_generation(&mut self, _stream_id: &str) {
        if let Some(chat_id) = self.state.chat.as_ref().map(|c| c.id.clone()) {
            self.bridge.send_to_main(QuickChatMainCommand::CancelTurn { chat_id }, false);
        }
    }

    fn qc_decide_approval(&mut self, reply: &aiden_feature_approvals::ApprovalReply) {
        self.bridge.send_to_main(QuickChatMainCommand::DecideApproval { reply: reply.clone() }, false);
    }

    fn qc_pick_attachments(&mut self) -> Vec<QuickChatAttachment> {
        Vec::new()
    }

    fn qc_models(&self) -> &QuickChatModels {
        &self.models
    }

    fn qc_refresh_models(&mut self) {
        self.models = self.bridge.snapshot().models;
    }

    fn qc_save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
        self.save_model_preference("pinnedModels", &pinned)?;
        self.bridge.update_snapshot(|snap| {
            Arc::make_mut(&mut snap.models).preferences.pinned_models.clone_from(&pinned);
        });
        Ok(pinned)
    }

    fn qc_save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String> {
        self.save_model_preference("recentModels", &recent)?;
        self.bridge.update_snapshot(|snap| {
            Arc::make_mut(&mut snap.models).preferences.recent_models = recent;
        });
        Ok(())
    }

    fn qc_open_settings(&mut self, section: &str) {
        // `quickChat:openSettings`: hide Quick Chat, then Settings opens in the main window.
        self.hide_window(None);
        self.bridge.send_to_main(QuickChatMainCommand::OpenSettings { section: section.to_owned() }, true);
    }

    fn qc_toast_error(&mut self, message: &str) {
        self.push_toast(aiden_ui::toast::ToastKind::Error, message);
    }

    fn qc_toast(&mut self, message: &str) {
        self.push_toast(aiden_ui::toast::ToastKind::Normal, message);
    }

    fn qc_platform(&self) -> aiden_core::Platform {
        aiden_core::Platform::current()
    }

    fn qc_compact_stage(&self) -> bool {
        self.bridge.compact_stage()
    }

    fn qc_now_ms(&self) -> i64 {
        self.bridge.now()
    }

    fn qc_viewport(&self) -> (f32, f32) {
        match self.bounds {
            Some(b) => (b.width as f32, b.height as f32),
            None => {
                let size = self.state.window_mode.stage_size();
                (size.width as f32, size.height as f32)
            }
        }
    }

    fn qc_open_attachment_picker(&mut self, tx: &mut Tx) -> bool {
        let pick = match crate::attachment_intake::admit_quick_chat_pick(&self.bridge, &self.state.attachments) {
            Ok(pick) => pick,
            Err(error) => {
                self.push_toast(aiden_ui::toast::ToastKind::Error, &error);
                return true;
            }
        };
        tx.open_files(
            rune::FileDialogOptions { title: "Attach files".to_owned(), ..rune::FileDialogOptions::default() },
            move |qc: &mut QuickChatWindow, result: rune::FileDialogFilesResult, _tx: &mut Tx| {
                let Ok(Some(paths)) = result else { return };
                match crate::attachment_intake::read_quick_chat_pick(&pick, &paths) {
                    Ok((attachments, notice)) => {
                        qc.state.attachments.extend(attachments);
                        if let Some(notice) = notice {
                            qc.push_toast(aiden_ui::toast::ToastKind::Normal, &notice);
                        }
                    }
                    Err(error) => qc.push_toast(aiden_ui::toast::ToastKind::Error, &error),
                }
            },
        );
        true
    }
}

crate::impl_quick_chat_models_host!(QuickChatWindow);

/// Drains pending Quick Chat commands on the main [`App`] and pushes a fresh snapshot to the bridge.
pub fn sync_main_bridge(s: &mut App) {
    let cmds = s.quick_chat_bridge.drain_main_commands();
    for cmd in cmds {
        match cmd {
            QuickChatMainCommand::StartTurn {
                chat_id,
                workspace_id,
                provider_id,
                model,
                thinking_level,
                text,
                message_id,
            } => {
                if let Err(err) = s.start_quick_chat_turn(
                    &chat_id,
                    workspace_id.as_deref(),
                    &provider_id,
                    &model,
                    thinking_level.as_deref(),
                    &text,
                    &message_id,
                ) {
                    s.turns.turn_errors.insert(chat_id, err);
                }
            }
            QuickChatMainCommand::CancelTurn { chat_id } => {
                s.cancel_chat_turn(&chat_id);
            }
            QuickChatMainCommand::DecideApproval { reply } => {
                // Transition the matching chat's ReplyMachine to Deciding so `Event::Approved`
                // settles and clears `pending` cleanly (and drops duplicate clicks).
                let holds = |state: &aiden_feature_approvals::ApprovalsState| {
                    state.pending.as_ref().is_some_and(|p| p.approval_id == reply.approval_id)
                };
                let target = if holds(&s.approvals) {
                    Some(&mut s.approvals)
                } else {
                    s.approvals_by_chat.values_mut().find(|state| holds(state))
                };
                let accepted = match target {
                    Some(state) => {
                        state.ui.menu_open = false;
                        state.reply.decide(&reply.approval_id, reply.decision, reply.scope).is_some()
                    }
                    None => true,
                };
                if accepted {
                    aiden_feature_approvals::ApprovalsHost::send_decision(s, &reply);
                }
            }
            QuickChatMainCommand::ExpandToMain { request } => match request {
                QuickChatExpandRequest::Draft { workspace_id, text, .. } => {
                    s.navigate(Route::Home);
                    if !workspace_id.is_empty() && workspace_id != "default" {
                        s.composer_snap.active_workspace_id = Some(workspace_id);
                    }
                    s.composer.edit = rune::TextEdit::new(&text);
                    s.sync();
                }
                QuickChatExpandRequest::Chat { chat_id, draft_text, .. } => {
                    s.navigate(Route::Chat { chat_id });
                    if let Some(draft) = draft_text {
                        s.composer.edit = rune::TextEdit::new(&draft);
                    }
                    s.sync();
                }
            },
            QuickChatMainCommand::ReloadChats => {
                s.reload_chats();
                s.sync();
            }
            QuickChatMainCommand::ReloadWorkspaces => {
                s.reload_workspaces();
                s.sync();
            }
            QuickChatMainCommand::ReloadAgentSlider => {
                s.reload_agent_slider();
                s.sync();
            }
            QuickChatMainCommand::ReloadSettings => {
                s.reload_settings();
                s.sync();
            }
            QuickChatMainCommand::OpenSettings { section } => {
                s.navigate(Route::Settings { section: Some(section) });
                s.sync();
            }
        }
    }

    let live_turns: BTreeMap<String, LiveTurnMirror> = s
        .turns
        .live
        .iter()
        .map(|(chat_id, live)| {
            (chat_id.clone(), LiveTurnMirror { text: live.text.clone(), stream_id: live.stream_id.clone() })
        })
        .collect();
    let turn_errors: BTreeMap<String, String> =
        s.turns.turn_errors.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut pending_approvals: BTreeMap<String, PendingApprovalMirror> = BTreeMap::new();
    let mirror_from = |state: &aiden_feature_approvals::ApprovalsState| {
        state.pending.as_ref().map(|pending| PendingApprovalMirror {
            reply_error: state.reply.error_for(&pending.approval_id).map(str::to_owned),
            pending: pending.clone(),
            pending_count: state.pending_count.max(1),
        })
    };
    if !s.approvals_owner.is_empty()
        && let Some(mirror) = mirror_from(&s.approvals)
    {
        pending_approvals.insert(s.approvals_owner.clone(), mirror);
    }
    for (chat_id, state) in &s.approvals_by_chat {
        if let Some(mirror) = mirror_from(state) {
            pending_approvals.insert(chat_id.clone(), mirror);
        }
    }
    let models = mirrored_models(s);
    s.quick_chat_bridge.push_snapshot(QuickChatSnapshot {
        settings: s.qc_settings(),
        providers: s.qc_providers(),
        models,
        slider_shortcuts: [
            s.bindings().get(aiden_keymap::CommandId::AgentSliderPrevious).map(str::to_owned),
            s.bindings().get(aiden_keymap::CommandId::AgentSliderNext).map(str::to_owned),
        ],
        workspaces: s.qc_workspaces(),
        look: Some(s.qc_look()),
        now: s.now(),
        live_turns,
        turn_errors,
        pending_approvals,
        generation: 0,
    });
}

/// The main window's model data for Quick Chat: the bridge's own copy while it still says the same.
/// This runs every poll, and the catalog is far cheaper to compare than to copy.
fn mirrored_models(s: &App) -> Arc<QuickChatModels> {
    use aiden_feature_models::ModelsHost;
    let mirrored = Arc::clone(&s.quick_chat_bridge.lock().snapshot.models);
    let preferences = s.model_preferences();
    // Taken apart so a new field can't be left out of the comparison.
    let QuickChatModels { providers, catalog, hidden, slider, preferences: mirrored_preferences, settings_loaded } =
        &*mirrored;
    if providers.as_slice() == s.model_providers()
        && catalog.as_ref() == s.model_catalog()
        && hidden.as_ref() == s.hidden_models()
        && slider.as_ref() == s.agent_slider()
        && *mirrored_preferences == preferences
        && *settings_loaded == s.settings_loaded()
    {
        return mirrored;
    }
    Arc::new(QuickChatModels {
        providers: s.model_providers().to_vec(),
        catalog: s.model_catalog().cloned(),
        hidden: s.hidden_models().cloned(),
        slider: s.agent_slider().cloned(),
        preferences,
        settings_loaded: s.settings_loaded(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_shell_core::quick_chat::{
        QUICK_CHAT_STAGE_SIZES_MODAL, QUICK_CHAT_STAGE_SIZES_STARTER, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER,
    };

    #[test]
    fn quick_chat_window_spec_is_transparent_frameless_hidden_launcher_panel() {
        let bridge = Arc::new(QuickChatBridge::new());
        let spec = window_spec(bridge);
        assert_eq!(spec.key, QUICK_CHAT_WINDOW_KEY);
        assert!(spec.options.transparent, "Quick Chat stage must be transparent");
        assert!(spec.options.borderless, "Quick Chat stage must be frameless/borderless");
        assert!(!spec.options.visible, "Quick Chat must start hidden");
        assert!(!spec.options.resizable, "Quick Chat must not be user-resizable");
        assert_eq!(spec.options.min_size, Some((0.0, 0.0)));
    }

    #[test]
    fn quick_chat_window_show_mode_transitions_and_blur_use_shell_core_bounds() {
        let bridge = Arc::new(QuickChatBridge::new());
        let work_area = RectBounds { x: 0, y: 25, width: 1440, height: 875 };
        bridge.set_work_area_override(Some(work_area));
        let mut qc = QuickChatWindow::new(Arc::clone(&bridge));

        qc.show_window(None);
        assert!(qc.state.visible);
        let starter = qc.bounds.expect("starter bounds");
        assert_eq!(
            (starter.width, starter.height),
            (QUICK_CHAT_STAGE_SIZES_STARTER.width, QUICK_CHAT_STAGE_SIZES_STARTER.height)
        );
        assert_eq!(
            starter,
            aiden_shell_core::quick_chat::compute_quick_chat_initial_bounds(work_area, QuickChatWindowMode::Starter)
        );

        qc.apply_mode(QuickChatWindowMode::StarterPopover);
        let popover = qc.bounds.expect("popover bounds");
        assert_eq!(
            (popover.width, popover.height),
            (QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.width, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height)
        );
        assert_eq!(popover.y + popover.height, starter.y + starter.height, "popover anchors bottom edge");

        qc.apply_mode(QuickChatWindowMode::Modal);
        let modal = qc.bounds.expect("modal bounds");
        assert_eq!(
            (modal.width, modal.height),
            (QUICK_CHAT_STAGE_SIZES_MODAL.width, QUICK_CHAT_STAGE_SIZES_MODAL.height)
        );

        // Hide in StarterPopover resets to Starter; hide in Modal preserves Modal.
        qc.hide_window(None);
        assert!(!qc.state.visible);
        assert_eq!(qc.state.window_mode, QuickChatWindowMode::Modal);
    }
}
