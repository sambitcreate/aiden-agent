//! Isolated React component card live on the design canvas (`renderer/design/nodes/component-node.tsx`).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage, parse_app_bridge_message};
use aiden_design_core::app_frame::{
    APP_DEFAULT_SCALE, APP_FRAME_SANDBOX, AppViewport, app_frame_allow, app_frame_name,
};
use aiden_design_core::app_frame_errors::{
    AppFrameErrorReport, AppFrameErrorReportDetail, AppFrameErrorReportOrigin, DesignAppFrameError,
    DesignAppFrameErrorAt, LoadFailureReason, PageErrorKind, error_reference, load_failure_sentence,
};
use aiden_design_core::app_frame_events::{
    AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent, DesignAppFrameMountError, DesignAppFrameMountResult,
};
use aiden_design_core::component_frame::{COMPONENT_DEFAULT_VIEWPORT, ComponentFrameLimits, component_card_path};
pub use aiden_design_core::component_frame::{COMPONENT_SIZE_PRESETS, ComponentSizePreset};
use aiden_design_core::design_app::{DesignAppPhase, design_app_problem_message};
use aiden_design_core::element_chips::{ChipErrorOrigin, DesignChip, DesignErrorChip};
use aiden_design_core::frame_export::{DesignExportFormat, design_export_formats};
use aiden_design_core::ready_for_dev::{
    ReadyForDevContext, ReadyForDevStatus, latest_save_epoch_ms, ready_for_dev_status,
};
use aiden_design_core::schema::{DesignColorScheme, DesignFrame};
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::space;
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};

use super::app_node::{APP_FRAME_REFUSED_TOAST_GAP_MS, RefusedNavigationToast, blocked_label, blocked_popover};
use crate::nodes::shared::NodeTitleRow;
use crate::nodes::shared::{
    AddChipOutcome, AppFrameErrorCardHost, AppFrameErrorCardProps, AppFrameErrorCardState, CHIP_STORE_FULL_MESSAGE,
    CanvasBounds, ComponentSnapshotKeyInput, ComponentSnapshotStableKeyInput, FocusGuardHoldId, FrameCaptureOutcome,
    FrameCommand, FrameEditEnd, FrameEditStart, FrameEvent, FrameFeedback, FrameProbe, FrameProbeKind, FrameReply,
    FrameSignalKind, FrameSnapshotKey, PAGE_ERROR_CLEAR_MS, PendingFrameCapture, ProbeRegistrationId,
    RetiringFrameState, ScreenRect, SharedNodeStores, SnapshotScheme, app_frame_card, app_frame_error_card_for,
    begin_frame_snapshot_capture, canvas_node_chrome, component_snapshot_key, component_snapshot_stable_key,
    finish_frame_snapshot_capture, frame_skeleton, layout_guide_view, live_announcement, next_announcement,
    ready_for_dev_badge, resolve_component_frame_snapshot, screen_rect_to_snapshot_rect, sized_snapshot_image_el,
    sr_only, with_shadows,
};
pub use crate::nodes::shared::{board_run_key_for, board_status_for};

/// Delay after a live component iframe becomes both loaded and ready before taking a warm
/// snapshot (`WARM_SNAPSHOT_MS` in `component-node.tsx`).
pub const COMPONENT_WARM_SNAPSHOT_MS: i64 = 450;

/// Host side-effect port injected into [`ComponentNodeState`] (replaces unbounded recording sinks).
pub trait ComponentNodePort {
    fn on_enter(&self, _frame_id: &str) {}
    fn on_leave(&self, _frame_id: &str) {}
    fn on_color_scheme_patch(&self, _patch: ComponentColorSchemePatch) {}
    fn on_download(&self, _frame_id: &str, _format: DesignExportFormat) {}
    fn on_viewport_change(&self, _frame_id: &str, _viewport: AppViewport) {}
    fn on_start_board(&self, _chat_id: &str, _app_root: &str) {}
    fn on_retry_board(&self, _chat_id: &str, _app_root: &str) {}
    fn on_duplicate(&self, _frame_id: &str) {}
    fn on_remove(&self, _frame_id: &str) {}
    fn on_check_consistency(&self, _frame_id: &str) {}
    fn on_mount_request(&self, _chat_id: &str, _frame_id: &str, _mount_token: &str) {}
    fn post_command(&self, _payload: Value, _origin: &str) {}
    fn begin_capture(&self, _pending: PendingFrameCapture) {}
    fn write_clipboard(&self, _text: &str) {}
    fn on_refused_toast(&self, _toast: RefusedNavigationToast) {}
    fn on_error_report(&self, _report: AppFrameErrorReport) {}
}

/// Default no-op [`ComponentNodePort`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopComponentNodePort;

impl ComponentNodePort for NoopComponentNodePort {}

/// Action offered by a component card overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentOverlayAction {
    Start,
    Retry,
}

/// Overlay card state for a component card (`ComponentNodeOverlayState`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentNodeOverlayState {
    pub title: String,
    pub detail: Option<String>,
    pub action: Option<ComponentOverlayAction>,
    pub fix_with_aiden: bool,
}

/// Pure helper deciding what overlay card (if any) a component card displays (`componentNodeOverlay`).
pub fn component_node_overlay(
    design_live: bool,
    live: bool,
    board: Option<&DesignBoardStatus>,
    mount_result: Option<&DesignAppFrameMountResult>,
    has_snapshot: bool,
) -> Option<ComponentNodeOverlayState> {
    if !design_live {
        return Some(ComponentNodeOverlayState {
            title: "Live apps are off".to_owned(),
            detail: Some("Turn on live apps to render component cards.".to_owned()),
            action: None,
            fix_with_aiden: false,
        });
    }
    if let Some(b) = board {
        match b.phase {
            DesignAppPhase::Consent => {
                return Some(ComponentNodeOverlayState {
                    title: "Waiting for approval".to_owned(),
                    detail: Some("Approve the component board card in chat to start.".to_owned()),
                    action: None,
                    fix_with_aiden: false,
                });
            }
            DesignAppPhase::Installing => {
                return Some(ComponentNodeOverlayState {
                    title: "Installing…".to_owned(),
                    detail: Some("Installing the component board runtime.".to_owned()),
                    action: None,
                    fix_with_aiden: false,
                });
            }
            DesignAppPhase::Starting => {
                return Some(ComponentNodeOverlayState {
                    title: "Starting…".to_owned(),
                    detail: Some("Starting the component board server.".to_owned()),
                    action: None,
                    fix_with_aiden: false,
                });
            }
            DesignAppPhase::Crashed => {
                let detail = if let Some(problem) = &b.problem {
                    design_app_problem_message(problem, false)
                } else if let Some(Some(code)) = b.exit_code {
                    format!("Component board stopped (exit code {code}).")
                } else {
                    "Component board stopped.".to_owned()
                };
                return Some(ComponentNodeOverlayState {
                    title: "Crashed".to_owned(),
                    detail: Some(detail),
                    action: Some(ComponentOverlayAction::Retry),
                    fix_with_aiden: true,
                });
            }
            _ => {}
        }
        if let Some(problem) = &b.problem
            && b.phase != DesignAppPhase::Running
        {
            return Some(ComponentNodeOverlayState {
                title: "Not running".to_owned(),
                detail: Some(design_app_problem_message(problem, false)),
                action: Some(ComponentOverlayAction::Start),
                fix_with_aiden: false,
            });
        }
    }
    let running = board.is_some_and(|b| b.phase == DesignAppPhase::Running && b.origin.is_some());
    if !running {
        return Some(ComponentNodeOverlayState {
            title: "Not running".to_owned(),
            detail: Some("Start the component board to preview this card live.".to_owned()),
            action: Some(ComponentOverlayAction::Start),
            fix_with_aiden: false,
        });
    }
    if !live {
        if has_snapshot {
            return None;
        }
        return Some(ComponentNodeOverlayState {
            title: "Not live".to_owned(),
            detail: Some("Click to load this card (up to 6 live frames at once).".to_owned()),
            action: None,
            fix_with_aiden: false,
        });
    }
    if let Some(DesignAppFrameMountResult::Err { error }) = mount_result {
        return Some(match error {
            DesignAppFrameMountError::LiveOff => ComponentNodeOverlayState {
                title: "Live apps are off".to_owned(),
                detail: None,
                action: None,
                fix_with_aiden: false,
            },
            DesignAppFrameMountError::TooManyFrames => ComponentNodeOverlayState {
                title: "Not live".to_owned(),
                detail: Some("Too many live frames mounted.".to_owned()),
                action: None,
                fix_with_aiden: false,
            },
            DesignAppFrameMountError::AppNotRunning => ComponentNodeOverlayState {
                title: "Not running".to_owned(),
                detail: None,
                action: Some(ComponentOverlayAction::Start),
                fix_with_aiden: false,
            },
            DesignAppFrameMountError::Unavailable => ComponentNodeOverlayState {
                title: "Unavailable".to_owned(),
                detail: Some("Could not mount this component card.".to_owned()),
                action: None,
                fix_with_aiden: false,
            },
        });
    }
    None
}

/// Attributes of the mounted component card iframe.
#[derive(Clone, Debug, PartialEq)]
pub struct ComponentIframeSpec {
    pub frame_id: String,
    pub title: String,
    pub src: String,
    pub name: String,
    pub sandbox: String,
    pub allow: String,
    pub referrer_policy: String,
    pub inert: bool,
    pub entered_attr: bool,
    /// How many times main had the page loaded again.
    pub navigation: u64,
    pub invisible: bool,
    pub width: i64,
    pub height: i64,
    pub scale: f64,
}

/// Rendered off-live snapshot image geometry (`data-component-snapshot="true"`).
#[derive(Clone, Debug, PartialEq)]
pub struct ComponentSnapshotImgSpec {
    pub src: String,
    pub width_px: f64,
    pub height_px: f64,
}

/// Recorded update patch from header/menu actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentColorSchemePatch {
    pub frame_id: String,
    pub color_scheme: Option<DesignColorScheme>,
}

/// State backing `ComponentNodeView` (`renderer/design/nodes/component-node.tsx`).
pub struct ComponentNodeState {
    pub frame: DesignFrame,
    pub chat_id: String,
    pub workspace_id: String,
    pub selected: bool,
    pub design_live: bool,
    pub live: bool,
    pub canvas_visible: bool,
    pub entered: bool,
    pub board_snapshot: Option<DesignBoardSnapshot>,
    pub save_gen: u64,
    pub app_scheme: SnapshotScheme,
    pub skipped_snapshot_keys: HashSet<String>,
    pub app_last_saved_at_ms: Option<f64>,
    pub open_comments: usize,
    pub has_check_consistency: bool,
    pub has_toggle_ready: bool,
    pub has_reconfirm_ready: bool,
    pub has_handoff_pr: bool,
    pub content_rect: Option<ScreenRect>,
    pub canvas_bounds: CanvasBounds,
    pub now_ms: i64,
    /// When `true`, the host shell owns ticking the shared `probes` and `feedback` clocks (`CS-7`).
    pub shared_clock_owned_by_host: bool,

    // Mount & iframe lifecycle
    mount_nonce: u64,
    mount_key: Option<String>,
    mount_token: Option<String>,
    mount_revision: u64,
    mount_result: Option<DesignAppFrameMountResult>,
    loaded_src: Option<String>,
    ready_src: Option<String>,
    warm_snapshot_done_src: Option<String>,
    warm_snapshot_due_ms: Option<i64>,
    error_clear_due_ms: Option<i64>,
    active_window_id: Option<u64>,
    next_window_id: u64,
    token_counter: u64,
    page_loads: u64,
    guard_hold: Option<FocusGuardHoldId>,
    probe_reg: Option<ProbeRegistrationId>,
    probe_origin: Option<String>,
    probe_rect: Rc<RefCell<Option<ScreenRect>>>,
    probe_page_width: Rc<RefCell<f64>>,
    retiring: RetiringFrameState,
    retiring_pending: Option<PendingFrameCapture>,
    iframe_navigations: u64,

    // What main says this mount's page was stopped from doing (`useAppFrameEvents`)
    blocked_count: i64,
    blocked_hosts: Vec<String>,
    suppressed_dialogs: Vec<AppFrameDialogKind>,
    pending_refused_url: Option<String>,
    refused_toast_due_ms: Option<i64>,
    last_refused_toast_ms: Option<i64>,
    pub blocked_popover_open: bool,

    // Shared feedback subscription (throttles repeat errors via canonical store without re-entrant RefCell borrow)
    displayed_feedback: RefCell<FrameFeedback>,
    feedback_dirty: Rc<Cell<bool>>,
    feedback_listener: Option<crate::frame_helpers::app_frame_feedback::FeedbackListenerId>,

    // UI menu & error card state
    pub error_card: AppFrameErrorCardState,
    pub size_menu_open: bool,
    pub download_menu_open: bool,
    pub more_menu_open: bool,
    pub download_sub_open: bool,
    pub custom_open: bool,
    pub custom_w: String,
    pub custom_h: String,
    pub said: String,

    // Shared per-canvas stores & injected host port
    pub stores: SharedNodeStores,
    port: Rc<dyn ComponentNodePort>,
}

impl Drop for ComponentNodeState {
    fn drop(&mut self) {
        self.cleanup_handles();
    }
}

impl ComponentNodeState {
    /// Creates a new `ComponentNodeState` with fresh stores and a no-op host port.
    pub fn new(frame: DesignFrame, design_live: bool, live: bool, board_snapshot: Option<DesignBoardSnapshot>) -> Self {
        Self::with_stores_and_port(
            frame,
            design_live,
            live,
            board_snapshot,
            SharedNodeStores::new(),
            Rc::new(NoopComponentNodePort),
        )
    }

    /// Creates a new `ComponentNodeState` sharing canvas stores and an injected host port.
    pub fn with_stores_and_port(
        frame: DesignFrame,
        design_live: bool,
        live: bool,
        board_snapshot: Option<DesignBoardSnapshot>,
        stores: SharedNodeStores,
        port: Rc<dyn ComponentNodePort>,
    ) -> Self {
        let viewport = frame.viewport.unwrap_or(COMPONENT_DEFAULT_VIEWPORT);
        let initial_fb = stores.feedback.borrow().frame_feedback(&frame.id);
        let displayed_feedback = RefCell::new(initial_fb);
        let feedback_dirty = Rc::new(Cell::new(false));
        let dirty_flag = Rc::clone(&feedback_dirty);
        let listener_id = stores.feedback.borrow_mut().subscribe(move || {
            dirty_flag.set(true);
        });

        let mut s = Self {
            frame,
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            selected: false,
            design_live,
            live,
            canvas_visible: true,
            entered: false,
            board_snapshot,
            save_gen: 0,
            app_scheme: SnapshotScheme::Light,
            skipped_snapshot_keys: HashSet::new(),
            app_last_saved_at_ms: None,
            open_comments: 0,
            has_check_consistency: false,
            has_toggle_ready: false,
            has_reconfirm_ready: false,
            has_handoff_pr: false,
            content_rect: Some(ScreenRect { x: 0.0, y: 0.0, width: 400.0, height: 280.0 }),
            canvas_bounds: CanvasBounds { left: 0.0, top: 0.0, right: 1920.0, bottom: 1080.0 },
            now_ms: 0,
            shared_clock_owned_by_host: false,
            mount_nonce: 0,
            mount_key: None,
            mount_token: None,
            mount_revision: 0,
            mount_result: None,
            loaded_src: None,
            ready_src: None,
            warm_snapshot_done_src: None,
            warm_snapshot_due_ms: None,
            error_clear_due_ms: None,
            active_window_id: None,
            next_window_id: 1,
            token_counter: 1,
            page_loads: 0,
            guard_hold: None,
            probe_reg: None,
            probe_origin: None,
            probe_rect: Rc::new(RefCell::new(Some(ScreenRect { x: 0.0, y: 0.0, width: 400.0, height: 280.0 }))),
            probe_page_width: Rc::new(RefCell::new(viewport.width as f64)),
            retiring: RetiringFrameState::new(live),
            retiring_pending: None,
            iframe_navigations: 0,
            blocked_count: 0,
            blocked_hosts: Vec::new(),
            suppressed_dialogs: Vec::new(),
            pending_refused_url: None,
            refused_toast_due_ms: None,
            last_refused_toast_ms: None,
            blocked_popover_open: false,
            displayed_feedback,
            feedback_dirty,
            feedback_listener: Some(listener_id),
            error_card: AppFrameErrorCardState::default(),
            size_menu_open: false,
            download_menu_open: false,
            more_menu_open: false,
            download_sub_open: false,
            custom_open: false,
            custom_w: viewport.width.to_string(),
            custom_h: viewport.height.to_string(),
            said: String::new(),
            stores,
            port,
        };
        s.reconcile();
        s
    }

    fn cleanup_handles(&mut self) {
        if let Some(hold) = self.guard_hold.take() {
            self.stores.focus_guard.borrow_mut().release(hold);
        }
        if let Some(reg) = self.probe_reg.take() {
            self.stores.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg);
            self.probe_origin = None;
        }
        if let Some(listener) = self.feedback_listener.take() {
            self.stores.feedback.borrow_mut().unsubscribe(listener);
        }
    }

    /// Explicitly releases focus guard, probe registration, and feedback subscription.
    pub fn unmount(&mut self) {
        self.cleanup_handles();
        self.warm_snapshot_due_ms = None;
        self.error_clear_due_ms = None;
    }

    pub fn app_root(&self) -> &str {
        self.frame.app_root.as_deref().unwrap_or(".")
    }

    pub fn viewport(&self) -> AppViewport {
        self.frame.viewport.unwrap_or(COMPONENT_DEFAULT_VIEWPORT)
    }

    pub fn scale(&self) -> f64 {
        self.frame.scale.unwrap_or(APP_DEFAULT_SCALE)
    }

    pub fn dark(&self) -> bool {
        self.frame.color_scheme == Some(DesignColorScheme::Dark)
    }

    pub fn compact(&self) -> bool {
        self.frame.w < 460.0
    }

    pub fn card_path(&self) -> String {
        match (self.frame.component_file.as_deref(), self.frame.export_name.as_deref()) {
            (Some(file), Some(export)) => component_card_path(file, export),
            _ => String::new(),
        }
    }

    pub fn board(&self) -> Option<&DesignBoardStatus> {
        board_status_for(self.board_snapshot.as_ref(), Some(self.app_root()))
    }

    pub fn snapshot_key(&self) -> Option<String> {
        let run_key = board_run_key_for(self.board())?;
        let vp = self.viewport();
        Some(component_snapshot_key(&ComponentSnapshotKeyInput {
            board_run_key: &run_key,
            save_gen: self.save_gen,
            viewport: vp,
            app_scheme: self.app_scheme,
            dark: self.dark(),
        }))
    }

    pub fn stable_visual_key(&self) -> Option<String> {
        let run_key = board_run_key_for(self.board())?;
        let vp = self.viewport();
        Some(component_snapshot_stable_key(&ComponentSnapshotStableKeyInput {
            board_run_key: &run_key,
            viewport: vp,
            app_scheme: self.app_scheme,
            dark: self.dark(),
        }))
    }

    pub fn displayed_snapshot(&self) -> Option<String> {
        let key = self.snapshot_key();
        let stable = self.stable_visual_key();
        let skipped = key.as_ref().is_some_and(|k| self.skipped_snapshot_keys.contains(k));
        resolve_component_frame_snapshot(
            &self.stores.snapshots.borrow(),
            &self.frame.id,
            key.as_deref(),
            stable.as_deref(),
            skipped,
        )
    }

    /// Mounted origin and card path if the current mount succeeded.
    pub fn mounted_origin_and_src(&self) -> Option<(String, String, String)> {
        let token = self.mount_token.as_ref()?;
        let Some(DesignAppFrameMountResult::Ok { origin, card_path }) = &self.mount_result else {
            return None;
        };
        let path = card_path.clone().unwrap_or_else(|| self.card_path());
        if path.is_empty() {
            return None;
        }
        Some((origin.clone(), format!("{origin}{path}"), token.clone()))
    }

    /// Current overlay state, if any.
    pub fn overlay(&self) -> Option<ComponentNodeOverlayState> {
        component_node_overlay(
            self.design_live,
            self.live,
            self.board(),
            self.mount_result.as_ref(),
            self.displayed_snapshot().is_some(),
        )
    }

    /// Displayed feedback snapshot (throttled via `FrameFeedbackStore::subscribe`).
    pub fn displayed_feedback(&self) -> FrameFeedback {
        if self.feedback_dirty.replace(false) {
            let next = self.stores.feedback.borrow().frame_feedback(&self.frame.id);
            *self.displayed_feedback.borrow_mut() = next;
        }
        self.displayed_feedback.borrow().clone()
    }

    /// True when a page/load error card covers the iframe.
    pub fn page_card(&self) -> bool {
        let fb = self.displayed_feedback();
        let has_src = self.mounted_origin_and_src().is_some();
        has_src
            && !fb.error_hidden
            && fb.error.as_ref().is_some_and(|e| !matches!(e, DesignAppFrameError::Server { .. }))
    }

    /// True when the card is entered and interactive (not covered by overlay/error).
    pub fn inside(&self) -> bool {
        let covered = self.overlay().is_some() || self.page_card();
        self.entered && self.mounted_origin_and_src().is_some() && !covered
    }

    /// Active iframe specification when mounted.
    pub fn iframe(&self) -> Option<ComponentIframeSpec> {
        let (_, src, token) = self.mounted_origin_and_src()?;
        let covered = self.overlay().is_some() || self.page_card();
        let inside = self.entered && !covered;
        let vp = self.viewport();
        Some(ComponentIframeSpec {
            frame_id: self.frame.id.clone(),
            title: self.frame.title.clone(),
            src,
            name: app_frame_name(&self.frame.id, &token).unwrap_or_default(),
            sandbox: APP_FRAME_SANDBOX.to_owned(),
            allow: app_frame_allow(),
            referrer_policy: "no-referrer".to_owned(),
            inert: !inside,
            entered_attr: inside,
            navigation: self.iframe_navigations,
            invisible: covered,
            width: vp.width,
            height: vp.height,
            scale: self.scale(),
        })
    }

    /// Off-live snapshot image specification when rendered (`img[data-component-snapshot="true"]`).
    pub fn off_live_snapshot_img(&self) -> Option<ComponentSnapshotImgSpec> {
        if self.overlay().is_some() || self.page_card() || self.mounted_origin_and_src().is_some() {
            return None;
        }
        if self.retiring.is_retiring(self.live, self.canvas_visible) && self.mount_token.is_some() {
            return None;
        }
        let src = self.displayed_snapshot()?;
        let vp = self.viewport();
        let scale = self.scale();
        Some(ComponentSnapshotImgSpec { src, width_px: vp.width as f64 * scale, height_px: vp.height as f64 * scale })
    }

    /// Points per canvas unit: how large the canvas draws this card.
    fn drawn_zoom(&self) -> f64 {
        self.content_rect.filter(|_| self.frame.w > 0.0).map_or(1.0, |rect| rect.width / self.frame.w)
    }

    /// Guest window id of the mounted component iframe.
    pub fn iframe_window_id(&self) -> Option<u64> {
        if self.mounted_origin_and_src().is_some() { self.active_window_id } else { None }
    }

    /// True when the live-only updated dot should render (suppressed off-live per 6c m4).
    pub fn show_updated_dot(&self) -> bool {
        self.live && self.design_live && self.displayed_feedback().updated
    }

    /// True when the live-only "Show error" button should render (suppressed off-live per 6c m4).
    pub fn show_error_pill(&self) -> bool {
        let fb = self.displayed_feedback();
        self.live && fb.error.is_some() && fb.error_hidden && self.overlay().is_none()
    }

    /// Delay (ms) until the next pending internal timer fires, if any.
    #[must_use]
    pub fn next_timer_delay_ms(&self) -> Option<u64> {
        let mut earliest: Option<i64> = None;
        for due in [
            self.warm_snapshot_due_ms,
            self.retiring.fallback_due_ms(),
            self.error_clear_due_ms,
            self.refused_toast_due_ms,
        ]
        .into_iter()
        .flatten()
        {
            earliest = Some(earliest.map_or(due, |cur| cur.min(due)));
        }
        earliest.map(|due| due.saturating_sub(self.now_ms).max(0) as u64)
    }

    /// Schedules Rune `tx.wake_after` for the earliest pending component node timer.
    pub fn schedule_timers(&self, tx: &mut Tx) {
        if let Some(delay) = self.next_timer_delay_ms() {
            tx.wake_after(Duration::from_millis(delay));
        }
    }

    /// Polls pending timers up to `now_ms` and re-arms `tx.wake_after` for any remaining deadline.
    pub fn poll(&mut self, now_ms: i64, tx: &mut Tx) {
        let delta = now_ms.saturating_sub(self.now_ms);
        if delta > 0 {
            self.advance_ms(delta);
        } else {
            self.fire_due_timers();
        }
        self.schedule_timers(tx);
    }

    /// Advances internal timers by `delta_ms` (warm snapshot, retiring fallback, feedback, probes).
    pub fn advance_ms(&mut self, delta_ms: i64) {
        let step = delta_ms.max(0);
        self.now_ms += step;
        if !self.shared_clock_owned_by_host {
            self.stores.feedback.borrow_mut().tick(step as u64);
            self.stores.probes.borrow_mut().tick(step as u64);
        }
        self.retiring.tick(self.now_ms);
        if !self.retiring.is_retiring(self.live, self.canvas_visible) {
            self.retiring_pending = None;
        }
        self.fire_due_timers();
        self.reconcile();
    }

    fn fire_due_timers(&mut self) {
        if let Some(due) = self.error_clear_due_ms
            && self.now_ms >= due
        {
            self.error_clear_due_ms = None;
        }
        if let Some(due) = self.warm_snapshot_due_ms
            && self.now_ms >= due
        {
            self.warm_snapshot_due_ms = None;
            self.trigger_warm_snapshot();
        }
        if self.refused_toast_due_ms.is_some_and(|due| self.now_ms >= due) {
            self.refused_toast_due_ms = None;
            self.show_refused_toast();
        }
    }

    fn trigger_warm_snapshot(&mut self) {
        let Some((_, current_src, _)) = self.mounted_origin_and_src() else {
            return;
        };
        if !self.canvas_visible {
            return;
        }
        self.warm_snapshot_done_src = Some(current_src);
        let Some(key) = self.snapshot_key() else {
            return;
        };
        let Some(rect) = self.content_rect else {
            return;
        };
        if rect.width < 1.0 || rect.height < 1.0 {
            return;
        }
        let pending = begin_frame_snapshot_capture(
            &mut self.stores.snapshots.borrow_mut(),
            &self.frame.id,
            FrameSnapshotKey::String(key),
            screen_rect_to_snapshot_rect(rect),
        );
        self.port.begin_capture(pending);
    }

    /// Completes an asynchronous capture started via [`ComponentNodePort::begin_capture`].
    pub fn finish_capture(&mut self, pending: PendingFrameCapture, outcome: FrameCaptureOutcome) -> Option<String> {
        finish_frame_snapshot_capture(&mut self.stores.snapshots.borrow_mut(), pending, outcome)
    }

    /// Completes the retiring capture (if one is in flight) and releases the retiring iframe.
    pub fn finish_retiring_capture(&mut self, outcome: FrameCaptureOutcome) -> Option<String> {
        let result = self.retiring_pending.take().and_then(|pending| {
            finish_frame_snapshot_capture(&mut self.stores.snapshots.borrow_mut(), pending, outcome)
        });
        self.retiring.finish();
        result
    }

    fn next_mount_token(&mut self) -> String {
        let id = self.token_counter;
        self.token_counter += 1;
        format!("comp{id:020x}")
    }

    fn sync_probe(&mut self, origin: &str, page_key: String) {
        *self.probe_rect.borrow_mut() = self.content_rect;
        *self.probe_page_width.borrow_mut() = self.viewport().width as f64;
        if self.probe_reg.is_some() && self.probe_origin.as_deref() == Some(origin) {
            self.stores.probes.borrow_mut().set_probe_page_key(&self.frame.id, page_key);
            return;
        }
        if let Some(reg) = self.probe_reg.take() {
            self.stores.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg);
        }
        let origin_owned = origin.to_owned();
        let port = Rc::clone(&self.port);
        let probe_rect = Rc::clone(&self.probe_rect);
        let probe_page_width = Rc::clone(&self.probe_page_width);
        let probe_rect2 = Rc::clone(&self.probe_rect);
        let probe_page_width2 = Rc::clone(&self.probe_page_width);
        let probes_for_scroll = Rc::clone(&self.stores.probes);
        let fid_for_scroll = self.frame.id.clone();
        let probe = FrameProbe {
            frame_id: self.frame.id.clone(),
            kind: FrameProbeKind::App,
            page_key,
            post: Rc::new(move |cmd: FrameCommand| {
                let app_cmd = match cmd {
                    FrameCommand::App(c) => Some(c),
                    FrameCommand::Inspect(i) => Some(AppBridgeCommand::Inspect(i)),
                    FrameCommand::Design(_) => None,
                };
                if let Some(c) = app_cmd
                    && let Some(payload) =
                        aiden_design_core::app_bridge_messages::format_app_bridge_command(&origin_owned, &c)
                {
                    port.post_command(payload, &origin_owned);
                }
            }),
            page_point: Rc::new(move |sx, sy| {
                let r = (*probe_rect.borrow())?;
                let pw = *probe_page_width.borrow();
                crate::nodes::shared::PageGeometry::new(crate::nodes::shared::screen_rect_to_measure_box(r), pw)?
                    .page_point(sx, sy)
            }),
            screen_rect: Rc::new(move |rect| {
                let r = (*probe_rect2.borrow())?;
                let pw = *probe_page_width2.borrow();
                let scroll = probes_for_scroll.borrow().frame_scroll(&fid_for_scroll);
                let mapped =
                    crate::nodes::shared::PageGeometry::new(crate::nodes::shared::screen_rect_to_measure_box(r), pw)?
                        .screen_rect(&rect, scroll)?;
                Some(crate::nodes::shared::measure_box_to_screen_rect(mapped))
            }),
        };
        let reg = self.stores.probes.borrow_mut().register_frame_probe(probe);
        self.probe_reg = Some(reg);
        self.probe_origin = Some(origin.to_owned());
    }

    /// Reconciles server error state, mount requests, focus guard, warm & retiring captures, and auto-leave.
    pub fn reconcile(&mut self) {
        // Server error state
        let board_clone = self.board().cloned();
        if self.design_live
            && let Some(b) = &board_clone
        {
            let server_err = if b.phase == DesignAppPhase::Crashed {
                let code = b.exit_code.flatten().map(i64::from);
                let message = match code {
                    Some(c) => format!("The component board server stopped (exit code {c})."),
                    None => "The component board server stopped.".to_owned(),
                };
                Some(DesignAppFrameError::Server { message, exit_code: code, signal: b.signal.clone() })
            } else {
                None
            };
            self.stores.feedback.borrow_mut().note_server_state(&self.frame.id, server_err);
        }

        // Compute mountKey
        let next_mount_key = if self.design_live
            && self.live
            && let Some(b) = &board_clone
            && b.phase == DesignAppPhase::Running
            && let Some(origin) = &b.origin
        {
            Some(format!("{}|{}|{}|{}|{}", self.chat_id, self.frame.id, origin, self.card_path(), self.mount_nonce))
        } else {
            None
        };

        if self.mount_key != next_mount_key {
            self.mount_key = next_mount_key.clone();
            self.mount_result = None;
            self.active_window_id = None;
            self.loaded_src = None;
            self.ready_src = None;
            self.warm_snapshot_done_src = None;
            self.warm_snapshot_due_ms = None;
            self.forget_frame_events();
            if next_mount_key.is_some() {
                let token = self.next_mount_token();
                self.mount_token = Some(token.clone());
                self.mount_revision = board_clone.as_ref().map(|b| b.revision).unwrap_or(0);
                self.port.on_mount_request(&self.chat_id, &self.frame.id, &token);
            } else {
                self.mount_token = None;
            }
        }

        // Retry mount on revision bump after app-not-running
        if let Some(b) = &board_clone
            && matches!(
                self.mount_result,
                Some(DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::AppNotRunning })
            )
            && b.revision != self.mount_revision
        {
            self.mount_nonce += 1;
            self.reconcile();
            return;
        }

        let mounted = self.mounted_origin_and_src();
        if let Some((origin, src, _)) = &mounted {
            if self.active_window_id.is_none() {
                let wid = self.next_window_id;
                self.next_window_id += 1;
                self.active_window_id = Some(wid);
            }
            if self.guard_hold.is_none() {
                self.guard_hold = Some(self.stores.focus_guard.borrow_mut().hold());
            }
            self.sync_probe(origin, format!("{src}#{}", self.page_loads));
        } else {
            if let Some(hold) = self.guard_hold.take() {
                self.stores.focus_guard.borrow_mut().release(hold);
            }
            if let Some(reg) = self.probe_reg.take() {
                self.stores.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg);
                self.probe_origin = None;
            }
        }

        // Warm 450 ms snapshot once per live component load (`component-node.tsx:445-460`)
        let current_src = mounted.as_ref().map(|(_, s, _)| s.as_str());
        if self.warm_snapshot_done_src.as_deref() != current_src {
            self.warm_snapshot_done_src = None;
        }
        if !self.canvas_visible
            || current_src.is_none()
            || self.loaded_src.as_deref() != current_src
            || self.ready_src.as_deref() != current_src
        {
            self.warm_snapshot_due_ms = None;
        } else if let Some(src) = current_src
            && self.warm_snapshot_done_src.as_deref() != Some(src)
            && self.warm_snapshot_due_ms.is_none()
        {
            self.warm_snapshot_due_ms = Some(self.now_ms + COMPONENT_WARM_SNAPSHOT_MS);
        }

        // Retiring frame capture
        let fb = self.displayed_feedback();
        let showing = current_src.is_some()
            && self.loaded_src.as_deref() == current_src
            && self.ready_src.as_deref() == current_src
            && fb.error.is_none();
        let ver_key = FrameSnapshotKey::String(self.snapshot_key().unwrap_or_default());
        if let Some((fid, key, rect)) = self.retiring.sync(
            &self.frame.id,
            &ver_key,
            self.live,
            self.canvas_visible,
            showing,
            self.content_rect,
            self.canvas_bounds,
            false,
            self.now_ms,
        ) {
            let pending = begin_frame_snapshot_capture(
                &mut self.stores.snapshots.borrow_mut(),
                &fid,
                key,
                screen_rect_to_snapshot_rect(rect),
            );
            self.retiring_pending = Some(pending.clone());
            self.port.begin_capture(pending);
        }

        // UI n8: clear entered state when a board crash, stop, or page error covers the card.
        let covered = self.overlay().is_some() || self.page_card();
        if self.entered && covered {
            self.entered = false;
            self.port.on_leave(&self.frame.id);
        }
    }

    /// Delivers the mount reply from main (`designCanvas:appFrameMount`).
    pub fn resolve_mount(&mut self, token: &str, result: DesignAppFrameMountResult) {
        if self.mount_token.as_deref() != Some(token) {
            return;
        }
        self.mount_result = Some(result);
        self.reconcile();
    }

    /// Updates the board snapshot and reconciles (e.g. crash, stop, restart).
    pub fn set_board_snapshot(&mut self, snapshot: Option<DesignBoardSnapshot>) {
        self.board_snapshot = snapshot;
        self.reconcile();
    }

    /// Updates `entered` state and reconciles.
    pub fn set_entered(&mut self, entered: bool) {
        self.entered = entered;
        self.reconcile();
    }

    /// Updates `live` state and reconciles.
    pub fn set_live(&mut self, live: bool) {
        self.live = live;
        self.reconcile();
    }

    /// Updates `canvas_visible` state and reconciles (cancels pending warm snapshot when hidden).
    pub fn set_canvas_visible(&mut self, visible: bool) {
        self.canvas_visible = visible;
        self.reconcile();
    }

    /// Updates `save_gen` and reconciles.
    pub fn set_save_gen(&mut self, save_gen: u64) {
        self.save_gen = save_gen;
        self.reconcile();
    }

    /// Marks the iframe as loaded and reconciles (arming the 450 ms warm snapshot once ready too).
    pub fn on_iframe_load(&mut self) {
        if let Some((_, src, _)) = self.mounted_origin_and_src() {
            self.loaded_src = Some(src);
            self.reconcile();
        }
    }

    /// Marks the iframe as loaded and schedules Rune timers via `tx.wake_after`.
    pub fn on_iframe_load_tx(&mut self, tx: &mut Tx) {
        self.on_iframe_load();
        self.schedule_timers(tx);
    }

    fn report_error(&self, origin: AppFrameErrorReportOrigin, message: String, at: Option<DesignAppFrameErrorAt>) {
        self.port.on_error_report(AppFrameErrorReport {
            frame_id: self.frame.id.clone(),
            route: self.card_path(),
            error: Some(AppFrameErrorReportDetail { origin, message, at, more: None }),
        });
    }

    /// Delivers what main tells about this card's page (`useAppFrameEvents`); another mount's is dropped.
    pub fn receive_main_event(&mut self, event: DesignAppFrameEvent) {
        let Some((_, _, current)) = self.mounted_origin_and_src() else {
            return;
        };
        let (DesignAppFrameEvent::Blocked { frame_id, mount_token, .. }
        | DesignAppFrameEvent::DialogSuppressed { frame_id, mount_token, .. }
        | DesignAppFrameEvent::NavigationRefused { frame_id, mount_token, .. }
        | DesignAppFrameEvent::NavigationRestore { frame_id, mount_token }
        | DesignAppFrameEvent::LoadFailed { frame_id, mount_token, .. }) = &event;
        if *frame_id != self.frame.id || *mount_token != current {
            return;
        }
        match event {
            // Main sends running totals for this mount.
            DesignAppFrameEvent::Blocked { count, hosts, .. } => {
                if self.blocked_count < count {
                    self.blocked_count = count;
                    self.blocked_hosts = hosts;
                }
            }
            DesignAppFrameEvent::DialogSuppressed { dialog, .. } => {
                if !self.suppressed_dialogs.contains(&dialog) {
                    self.suppressed_dialogs.push(dialog);
                }
            }
            // At most one toast per gap, and the one shown carries the latest link.
            DesignAppFrameEvent::NavigationRefused { url, .. } => {
                self.pending_refused_url = Some(url);
                if self.refused_toast_due_ms.is_some() {
                    return;
                }
                let due = self.last_refused_toast_ms.map_or(self.now_ms, |at| at + APP_FRAME_REFUSED_TOAST_GAP_MS);
                if due <= self.now_ms {
                    self.show_refused_toast();
                } else {
                    self.refused_toast_due_ms = Some(due);
                }
            }
            DesignAppFrameEvent::NavigationRestore { .. } => self.iframe_navigations += 1,
            DesignAppFrameEvent::LoadFailed { failure, .. } => {
                let reason = match failure {
                    AppFrameLoadFailure::Http { status } => LoadFailureReason::Http(status as u16),
                    AppFrameLoadFailure::Network { code } => LoadFailureReason::Network(code),
                };
                let sentence = load_failure_sentence(reason, &self.card_path());
                self.stores.feedback.borrow_mut().note_load_failed(
                    &self.frame.id,
                    sentence.clone(),
                    self.now_ms as f64,
                );
                self.report_error(AppFrameErrorReportOrigin::Load, sentence, None);
                self.reconcile();
            }
        }
    }

    /// Delivers a main event and schedules any armed Rune timers via `tx.wake_after`.
    pub fn receive_main_event_tx(&mut self, event: DesignAppFrameEvent, tx: &mut Tx) {
        self.receive_main_event(event);
        self.schedule_timers(tx);
    }

    fn show_refused_toast(&mut self) {
        if let Some(url) = self.pending_refused_url.take() {
            self.last_refused_toast_ms = Some(self.now_ms);
            self.port.on_refused_toast(RefusedNavigationToast::for_url(url));
        }
    }

    /// Another mount's page starts with nothing blocked.
    fn forget_frame_events(&mut self) {
        self.blocked_count = 0;
        self.blocked_hosts.clear();
        self.suppressed_dialogs.clear();
        self.pending_refused_url = None;
        self.refused_toast_due_ms = None;
        self.last_refused_toast_ms = None;
        self.blocked_popover_open = false;
    }

    /// Double click on the card: goes into its page, unless a lock or a card covers it.
    pub fn double_click(&mut self) {
        let covered = self.overlay().is_some() || self.page_card();
        if self.frame.locked != Some(true) && self.mounted_origin_and_src().is_some() && !covered {
            self.port.on_enter(&self.frame.id);
        }
    }

    /// Delivers a postMessage event from `(origin, source_window_id, data)`.
    pub fn receive_message(&mut self, origin: &str, source_window_id: Option<u64>, data: &Value) {
        let Some((mounted_origin, iframe_src, _)) = self.mounted_origin_and_src() else {
            return;
        };
        if origin != mounted_origin {
            return;
        }
        if self.active_window_id.is_none() || source_window_id != self.active_window_id {
            return;
        }
        let Some(msg) = parse_app_bridge_message(Some(data), origin) else {
            return;
        };
        match msg {
            AppBridgeMessage::Ready => {
                self.page_loads += 1;
                self.ready_src = Some(iframe_src.clone());
                let had_page_err = matches!(
                    self.stores.feedback.borrow().frame_feedback(&self.frame.id).error,
                    Some(DesignAppFrameError::Page { .. })
                );
                self.stores.feedback.borrow_mut().note_frame_signal(
                    &self.frame.id,
                    FrameSignalKind::Ready,
                    self.now_ms as f64,
                    true,
                );
                if had_page_err {
                    self.error_clear_due_ms = Some(self.now_ms + PAGE_ERROR_CLEAR_MS as i64);
                }
                if self.dark() {
                    self.post_app_command(&mounted_origin, &AppBridgeCommand::SetScheme { dark: true });
                }
                self.stores.probes.borrow_mut().deliver_frame_event(
                    &self.frame.id,
                    FrameEvent::Ready { page_key: format!("{iframe_src}#{}", self.page_loads) },
                );
                self.reconcile();
            }
            AppBridgeMessage::Error { kind, message, at } => {
                let page_kind = match kind {
                    aiden_design_core::app_bridge_messages::AppBridgeErrorKind::Error => PageErrorKind::Error,
                    aiden_design_core::app_bridge_messages::AppBridgeErrorKind::Rejection => PageErrorKind::Rejection,
                    aiden_design_core::app_bridge_messages::AppBridgeErrorKind::Overlay => PageErrorKind::Overlay,
                    aiden_design_core::app_bridge_messages::AppBridgeErrorKind::Module => PageErrorKind::Module,
                };
                let err_at = at.map(|a| DesignAppFrameErrorAt { path: a.path, line: a.line });
                self.stores.feedback.borrow_mut().note_page_error(
                    &self.frame.id,
                    page_kind,
                    message.clone(),
                    err_at.clone(),
                    self.now_ms as f64,
                );
                self.error_clear_due_ms = None;
                self.stores.probes.borrow_mut().deliver_frame_event(
                    &self.frame.id,
                    FrameEvent::Error {
                        error: DesignAppFrameError::Page {
                            kind: page_kind,
                            message: message.clone(),
                            at: err_at.clone(),
                            more: 0,
                        },
                    },
                );
                self.report_error(AppFrameErrorReportOrigin::Page, message, err_at);
                self.reconcile();
            }
            AppBridgeMessage::Hmr => {
                let had_page_err = matches!(
                    self.stores.feedback.borrow().frame_feedback(&self.frame.id).error,
                    Some(DesignAppFrameError::Page { .. })
                );
                self.stores.feedback.borrow_mut().note_frame_signal(
                    &self.frame.id,
                    FrameSignalKind::Hmr,
                    self.now_ms as f64,
                    true,
                );
                if had_page_err {
                    self.error_clear_due_ms = Some(self.now_ms + PAGE_ERROR_CLEAR_MS as i64);
                }
                self.stores.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Hmr);
                self.reconcile();
            }
            AppBridgeMessage::Escape => {
                if self.entered {
                    self.entered = false;
                    self.port.on_leave(&self.frame.id);
                    self.reconcile();
                }
            }
            AppBridgeMessage::Scroll { x, y } => {
                self.stores.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Scroll { x, y });
            }
            AppBridgeMessage::EditStart { request_id, element } => {
                let page_key = format!("{iframe_src}#{}", self.page_loads);
                let message = FrameEditStart { request_id, element };
                self.stores
                    .probes
                    .borrow_mut()
                    .deliver_frame_event(&self.frame.id, FrameEvent::EditStart { page_key, message });
            }
            AppBridgeMessage::EditEnd { request_id, cancelled, plain, changes, text, element } => {
                let page_key = format!("{iframe_src}#{}", self.page_loads);
                let message = FrameEditEnd { request_id, cancelled, plain, changes, text, element };
                self.stores
                    .probes
                    .borrow_mut()
                    .deliver_frame_event(&self.frame.id, FrameEvent::EditEnd { page_key, message });
            }
            other => {
                let page_key = format!("{iframe_src}#{}", self.page_loads);
                self.stores.probes.borrow_mut().deliver_frame_reply(&self.frame.id, &page_key, FrameReply::App(other));
            }
        }
    }

    /// Delivers a postMessage event and schedules any armed Rune timers via `tx.wake_after`.
    pub fn receive_message_tx(&mut self, origin: &str, source_window_id: Option<u64>, data: &Value, tx: &mut Tx) {
        self.receive_message(origin, source_window_id, data);
        self.schedule_timers(tx);
    }

    fn post_app_command(&self, origin: &str, cmd: &AppBridgeCommand) {
        if let Some(payload) = aiden_design_core::app_bridge_messages::format_app_bridge_command(origin, cmd) {
            self.port.post_command(payload, origin);
        }
    }

    /// Adds the current component error (page, load, or crashed board) as a real [`DesignErrorChip`]
    /// in the shared [`ElementChipStore`], announcing full / duplicate / added status.
    pub fn handle_fix_with_aiden(&mut self) {
        let err = self.displayed_feedback().error.or_else(|| {
            let ov = self.overlay()?;
            if !ov.fix_with_aiden {
                return None;
            }
            let message = ov.detail.unwrap_or_else(|| "The component board server stopped.".to_owned());
            Some(DesignAppFrameError::Server { message, exit_code: None, signal: None })
        });
        let Some(err) = err else {
            return;
        };
        let (origin, message, more) = match err {
            DesignAppFrameError::Page { message, more, .. } => {
                (ChipErrorOrigin::Page, message, (more > 0).then_some(more))
            }
            DesignAppFrameError::Load { message } => (ChipErrorOrigin::Load, message, None),
            DesignAppFrameError::Server { message, .. } => (ChipErrorOrigin::Server, message, None),
        };
        let path = self.card_path();
        let chip = DesignErrorChip {
            id: format!("comp-err-{}-{}", self.frame.id, self.now_ms),
            origin,
            app_root: self.app_root().to_owned(),
            frame_id: Some(self.frame.id.clone()),
            frame_title: Some(self.frame.title.clone()),
            route: (!path.is_empty()).then_some(path),
            component_file: self.frame.component_file.clone(),
            export_name: self.frame.export_name.clone(),
            viewport: Some(self.viewport()),
            look: Some(if self.dark() { DesignColorScheme::Dark } else { DesignColorScheme::Light }),
            message,
            source: None,
            more,
            logs: None,
        };
        match self.stores.chips.add(&self.chat_id, &self.workspace_id, DesignChip::Error(chip), None, None) {
            AddChipOutcome::Full => self.announce(CHIP_STORE_FULL_MESSAGE),
            AddChipOutcome::Already => self.announce("Already in your message"),
            AddChipOutcome::Added | AddChipOutcome::Replaced => self.announce("Added the error to your message"),
            AddChipOutcome::Stale => {}
        }
    }

    /// Copies the current component error reference via [`error_reference`] and [`ComponentNodePort::write_clipboard`].
    pub fn handle_copy_error(&mut self) {
        let Some(err) = self.displayed_feedback().error else {
            return;
        };
        let message = match &err {
            DesignAppFrameError::Page { message, .. }
            | DesignAppFrameError::Load { message }
            | DesignAppFrameError::Server { message, .. } => message.as_str(),
        };
        let path = self.card_path();
        let text = error_reference(message, None, (!path.is_empty()).then_some(path.as_str()), &[]);
        self.port.write_clipboard(&text);
        self.announce("Copied error");
    }

    /// Toggles dark mode on the component card.
    pub fn toggle_dark(&mut self) {
        let next = if self.dark() { None } else { Some(DesignColorScheme::Dark) };
        self.frame.color_scheme = next;
        self.port
            .on_color_scheme_patch(ComponentColorSchemePatch { frame_id: self.frame.id.clone(), color_scheme: next });
        if let Some((origin, src, _)) = self.mounted_origin_and_src()
            && self.ready_src.as_deref() == Some(src.as_str())
        {
            let dark = self.dark();
            self.post_app_command(&origin, &AppBridgeCommand::SetScheme { dark });
            self.stores.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Scheme { dark });
        }
    }

    /// Triggers a download export (`PNG image` or `PDF`).
    pub fn download(&mut self, format: DesignExportFormat) {
        self.download_menu_open = false;
        self.more_menu_open = false;
        self.download_sub_open = false;
        self.port.on_download(&self.frame.id, format);
    }

    /// Applies a viewport preset or custom viewport.
    pub fn apply_viewport(&mut self, width: i64, height: i64) {
        let w = width.clamp(ComponentFrameLimits::MIN_WIDTH, ComponentFrameLimits::MAX_VIEWPORT);
        let h = height.clamp(ComponentFrameLimits::MIN_HEIGHT, ComponentFrameLimits::MAX_VIEWPORT);
        let vp = AppViewport { width: w, height: h };
        self.frame.viewport = Some(vp);
        self.port.on_viewport_change(&self.frame.id, vp);
        self.size_menu_open = false;
        self.custom_open = false;
    }

    /// Announces text politely.
    pub fn announce(&mut self, msg: &str) {
        self.said = next_announcement(&self.said, msg);
    }
}

impl AppFrameErrorCardHost for ComponentNodeState {
    fn error_card_state_mut(&mut self) -> &mut AppFrameErrorCardState {
        &mut self.error_card
    }

    fn on_fix(&mut self) {
        self.handle_fix_with_aiden();
    }

    fn on_copy(&mut self) {
        self.handle_copy_error();
    }

    fn on_show_page(&mut self) {
        let fid = self.frame.id.clone();
        self.stores.feedback.borrow_mut().hide_frame_error(&fid);
    }

    fn on_reload(&mut self) {
        let fid = self.frame.id.clone();
        self.stores.feedback.borrow_mut().hide_frame_error(&fid);
        self.mount_nonce += 1;
        self.reconcile();
    }
}

fn format_label(format: DesignExportFormat) -> &'static str {
    match format {
        DesignExportFormat::Png => "PNG image",
        DesignExportFormat::Pdf => "PDF",
        DesignExportFormat::Source => "Original file",
    }
}

/// Host state accessors for [`component_node_view_for`].
pub struct ComponentNodeHooks<S> {
    pub state: for<'a> fn(&'a S, &str) -> Option<&'a ComponentNodeState>,
    pub state_mut: for<'a> fn(&'a mut S, &str) -> Option<&'a mut ComponentNodeState>,
}

impl<S> Clone for ComponentNodeHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for ComponentNodeHooks<S> {}

/// Rune `El` view for `ComponentNodeView` with explicit palette and typography (self-hosted [`ComponentNodeState`]).
pub fn component_node_view_with(state: &ComponentNodeState, p: &Pal, t: &Type) -> El {
    let hooks = ComponentNodeHooks { state: |s, _| Some(s), state_mut: |s, _| Some(s) };
    component_node_view_for(state, &state.frame.id, hooks, p, t)
}

/// Host-generic Rune `El` view for `ComponentNodeView`, registering every event handler on `S`.
pub fn component_node_view_for<S: 'static>(
    host: &S,
    frame_id: &str,
    hooks: ComponentNodeHooks<S>,
    p: &Pal,
    t: &Type,
) -> El {
    component_node_view_titled(host, frame_id, hooks, NodeTitleRow::default(), p, t)
}

/// [`component_node_view_for`] with the canvas's own title field and actions in its title row.
pub fn component_node_view_titled<S: 'static>(
    host: &S,
    frame_id: &str,
    hooks: ComponentNodeHooks<S>,
    title_row: NodeTitleRow,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(state) = (hooks.state)(host, frame_id) else {
        return el().key(format!("component-node-{frame_id}"));
    };
    let lookup_id = frame_id.to_owned();
    let state_frame_id = state.frame.id.clone();
    let key_prefix = format!("component-node-{state_frame_id}");
    let name = if state.frame.title.is_empty() { "card".to_owned() } else { state.frame.title.clone() };
    let vp = state.viewport();
    let dark = state.dark();
    let compact = state.compact();
    let formats = design_export_formats(state.frame.kind);
    let locked = state.frame.locked == Some(true);
    let fb = state.displayed_feedback();
    let effective_saved_ms =
        latest_save_epoch_ms(fb.last_changed_epoch_ms.map(|ms| ms as f64), state.app_last_saved_at_ms);
    let ready_status = ready_for_dev_status(
        &state.frame,
        ReadyForDevContext { last_saved_at_ms: effective_saved_ms, open_comments: state.open_comments },
    );

    // Title slot: optional updated dot, title, optional export name
    let mut title_slot = row().items_center().gap(space::S1_5).min_w(0.0);
    if state.show_updated_dot() {
        let dot_color = p.accent;
        let lid = lookup_id.clone();
        title_slot = title_slot.child(
            row()
                .key(format!("{key_prefix}-updated-dot"))
                .role("button")
                .label("Updated")
                .help("Updated after save")
                .focusable(true)
                .items_center()
                .on_press(move |host: &mut S, _: &mut Tx| {
                    if let Some(s) = (hooks.state_mut)(host, &lid) {
                        let fid = s.frame.id.clone();
                        s.stores.feedback.borrow_mut().clear_frame_updated(&fid);
                    }
                })
                .child(el().w(8.0).h(8.0).radius(RADII.pill).fill(dot_color).a11y_hidden()),
        );
    }
    title_slot = title_slot.child(text(state.frame.title.clone()).font(t.strong_plain).color(p.text).truncate());
    if let Some(exp) = &state.frame.export_name
        && exp != &state.frame.title
    {
        title_slot = title_slot.child(text(exp.clone()).font(t.small).color(p.text2).truncate());
    }
    if state.live {
        let lid = lookup_id.clone();
        title_slot = title_slot.children(blocked_label(
            &key_prefix,
            state.blocked_count,
            &state.suppressed_dialogs,
            state.blocked_popover_open,
            move |host: &mut S| {
                if let Some(s) = (hooks.state_mut)(host, &lid) {
                    s.blocked_popover_open = !s.blocked_popover_open;
                }
            },
            p,
            t,
        ));
    }

    // Toolbar: Card size, wide Dark + Download, and More ("Component card options")
    let mut toolbar = row().key(format!("{key_prefix}-toolbar")).items_center().gap(space::S0_5);
    let lid_size = lookup_id.clone();
    toolbar = toolbar.child(
        Button::<S>::new(format!("{key_prefix}-size"), format!("{}×{}", vp.width, vp.height))
            .aria_label("Card size")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .expanded(state.size_menu_open)
            .on_press(move |host: &mut S, _| {
                if let Some(s) = (hooks.state_mut)(host, &lid_size) {
                    s.size_menu_open = !s.size_menu_open;
                    s.download_menu_open = false;
                    s.more_menu_open = false;
                }
            })
            .build(p, t),
    );

    if !compact {
        let lid_dark = lookup_id.clone();
        toolbar = toolbar.child(
            Button::<S>::new(format!("{key_prefix}-dark"), format!("Show {name} dark"))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::MOON)
                .icon_only()
                .pressed(dark)
                .on_press(move |host: &mut S, _| {
                    if let Some(s) = (hooks.state_mut)(host, &lid_dark) {
                        s.toggle_dark();
                    }
                })
                .build(p, t),
        );
        if !formats.is_empty() {
            let lid_dl = lookup_id.clone();
            toolbar = toolbar.child(
                Button::<S>::new(format!("{key_prefix}-download"), format!("Download {name}"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::DOWNLOAD)
                    .icon_only()
                    .expanded(state.download_menu_open)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_dl) {
                            s.download_menu_open = !s.download_menu_open;
                            s.more_menu_open = false;
                            s.size_menu_open = false;
                        }
                    })
                    .build(p, t),
            );
        }
    }

    let lid_more = lookup_id.clone();
    toolbar = toolbar.child(
        Button::<S>::new(format!("{key_prefix}-more"), "···")
            .aria_label("Component card options")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .expanded(state.more_menu_open)
            .on_press(move |host: &mut S, _| {
                if let Some(s) = (hooks.state_mut)(host, &lid_more) {
                    s.more_menu_open = !s.more_menu_open;
                    s.download_menu_open = false;
                    s.size_menu_open = false;
                    if !s.more_menu_open {
                        s.download_sub_open = false;
                    }
                }
            })
            .build(p, t),
    );

    // Body layers
    let overlay = state.overlay();
    let page_card = state.page_card();
    let displayed_snapshot = state.displayed_snapshot();
    let mut body = col().key(format!("{key_prefix}-content")).w_full().h_full();

    if let Some(iframe) = state.iframe() {
        let mut iframe_el = el()
            .key(format!("app-frame-iframe-{state_frame_id}"))
            .role("document")
            .label(iframe.title.clone())
            .w((iframe.width as f64 * iframe.scale * state.drawn_zoom()) as f32)
            .h((iframe.height as f64 * iframe.scale * state.drawn_zoom()) as f32)
            .focusable(!iframe.inert);
        if iframe.inert {
            iframe_el = iframe_el.inert();
        }
        if iframe.invisible {
            iframe_el = iframe_el.opacity(0.0);
        }
        body = body.child(state.stores.live_pages.draw::<S>(iframe_el, &state_frame_id, !iframe.inert, p, t));
    }

    if let Some(snap_img) = state.off_live_snapshot_img() {
        body = body.child(
            col()
                .key(format!("{key_prefix}-snapshot-wrapper"))
                .w_full()
                .h_full()
                .child(sized_snapshot_image_el(
                    format!("{key_prefix}-component-snapshot"),
                    &snap_img.src,
                    (snap_img.width_px * state.drawn_zoom()) as f32,
                    (snap_img.height_px * state.drawn_zoom()) as f32,
                    p,
                ))
                .child(sr_only(text("Snapshot. Select to load live.").font(t.small).color(p.text2))),
        );
    }

    if let Some((_, src, _)) = state.mounted_origin_and_src()
        && state.loaded_src.as_deref() != Some(src.as_str())
        && overlay.is_none()
        && !page_card
        && displayed_snapshot.is_none()
    {
        body = body.child(frame_skeleton(format!("{key_prefix}-loading-skeleton"), &state.frame.title, p));
    }

    if page_card && let Some(err) = &fb.error {
        let err_card = app_frame_error_card_for::<S, ComponentNodeState>(
            &lookup_id,
            hooks.state_mut,
            &AppFrameErrorCardProps {
                error: err,
                source: None,
                logs: None,
                has_show_page: true,
                has_reload: true,
                has_retry: false,
            },
            &state.error_card,
            p,
            t,
        );
        body = body.child(
            app_frame_card(&key_prefix, &state.frame.title, displayed_snapshot.as_deref(), err_card, p).pin(
                Some(0.0),
                Some(0.0),
                Some(0.0),
                Some(0.0),
            ),
        );
    }

    if let Some(ov) = &overlay {
        let mut inner = col().items_center().gap(space::S2).child(text(&ov.title).font(t.strong_plain).color(p.text2));
        if let Some(detail) = &ov.detail {
            inner = inner.child(text(detail.clone()).font(t.small).color(p.text2).wrap().align(rune::Align::Center));
        }
        let mut btns = row().flex_wrap().items_center().justify_center().gap(space::S2);
        if ov.action == Some(ComponentOverlayAction::Start) {
            let lid = lookup_id.clone();
            btns = btns.child(
                Button::<S>::new(format!("{key_prefix}-start-board"), "Start board")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.port.on_start_board(&s.chat_id, s.app_root());
                        }
                    })
                    .build(p, t),
            );
        }
        if ov.action == Some(ComponentOverlayAction::Retry) {
            let lid = lookup_id.clone();
            btns = btns.child(
                Button::<S>::new(format!("{key_prefix}-retry-board"), "Retry")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.port.on_retry_board(&s.chat_id, s.app_root());
                        }
                    })
                    .build(p, t),
            );
        }
        if ov.fix_with_aiden {
            let lid = lookup_id.clone();
            btns = btns.child(
                Button::<S>::new(format!("{key_prefix}-fix-aiden"), "Fix with Aiden")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.handle_fix_with_aiden();
                        }
                    })
                    .build(p, t),
            );
        }
        inner = inner.child(btns);
        body =
            body.child(app_frame_card(&key_prefix, &state.frame.title, displayed_snapshot.as_deref(), inner, p).pin(
                Some(0.0),
                Some(0.0),
                Some(0.0),
                Some(0.0),
            ));
    }

    if state.show_error_pill() {
        let red = p.status(Tone::Red);
        let lid = lookup_id.clone();
        body = body.child(
            row()
                .key(format!("{key_prefix}-show-error"))
                .role("button")
                .label("Show error")
                .focusable(true)
                .px(space::S2_5)
                .py(space::S1)
                .radius(RADII.pill)
                .fill(red.surface)
                .on_press(move |host: &mut S, _: &mut Tx| {
                    if let Some(s) = (hooks.state_mut)(host, &lid) {
                        let fid = s.frame.id.clone();
                        s.stores.feedback.borrow_mut().show_frame_error(&fid);
                    }
                })
                .child(text("Show error").font(t.small_strong).color(red.ink)),
        );
    }

    if let Some(guide) = state.frame.guide {
        body = body.child(layout_guide_view(&state_frame_id, guide, state.scale(), p));
    }

    let status_el = ready_for_dev_badge(&state.frame, effective_saved_ms, state.open_comments, false, p, t);
    let chrome = canvas_node_chrome(
        format!("{key_prefix}-chrome"),
        &state.frame.title,
        Some(NodeTitleRow::title(title_row.title, title_row.pressable, title_slot)),
        status_el,
        NodeTitleRow::toolbar(title_row.actions, Some(toolbar)),
        body,
        state.selected,
        false,
        p,
        t,
    );

    let mut root = col()
        .key(key_prefix.clone())
        .w_full()
        .h_full()
        .fill(p.window_base)
        .child(chrome)
        .child(live_announcement(format!("{key_prefix}-said"), &state.said));

    if state.live && state.blocked_popover_open {
        let lid = lookup_id.clone();
        let close = move |host: &mut S| {
            if let Some(s) = (hooks.state_mut)(host, &lid) {
                s.blocked_popover_open = false;
            }
        };
        root = root.child(blocked_popover(&key_prefix, &state.blocked_hosts, &state.suppressed_dialogs, close, p, t));
    }

    // Open dropdown menus rendered as portaled overlay surfaces
    if state.size_menu_open {
        let mut menu_box = col()
            .key(format!("{key_prefix}-size-menu"))
            .role("menu")
            .label("Card size")
            .min_w(168.0)
            .padding(space::S1)
            .radius(RADII.menu)
            .fill(p.popover);
        for preset in COMPONENT_SIZE_PRESETS {
            let lid = lookup_id.clone();
            menu_box = menu_box.child(
                row()
                    .key(format!("{key_prefix}-preset-{}", preset.id))
                    .role("menuitem")
                    .label(preset.label)
                    .focusable(true)
                    .px(space::S2)
                    .py(space::S1_5)
                    .gap(space::S3)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.apply_viewport(preset.width, preset.height);
                        }
                    })
                    .child(text(preset.label).font(t.small).color(p.text))
                    .child(text(format!("{}×{}", preset.width, preset.height)).font(t.small).color(p.text2)),
            );
        }
        let lid_custom = lookup_id.clone();
        menu_box = menu_box.child(
            row()
                .key(format!("{key_prefix}-preset-custom"))
                .role("menuitem")
                .label("Custom…")
                .focusable(true)
                .px(space::S2)
                .py(space::S1_5)
                .radius(RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |host: &mut S, _: &mut Tx| {
                    if let Some(s) = (hooks.state_mut)(host, &lid_custom) {
                        let vp = s.viewport();
                        s.custom_w = vp.width.to_string();
                        s.custom_h = vp.height.to_string();
                        s.size_menu_open = false;
                        s.custom_open = true;
                    }
                })
                .child(text("Custom…").font(t.small).color(p.text)),
        );
        root = root.child(with_shadows(menu_box, p.elevation.popover).pin(Some(44.0), Some(8.0), None, None));
    }

    if state.download_menu_open && !compact {
        let mut menu_box = col()
            .key(format!("{key_prefix}-download-menu"))
            .role("menu")
            .label("Download")
            .min_w(176.0)
            .padding(space::S1)
            .radius(RADII.menu)
            .fill(p.popover);
        for &fmt in formats {
            let lbl = format_label(fmt);
            let lid = lookup_id.clone();
            menu_box = menu_box.child(
                row()
                    .key(format!("{key_prefix}-dl-{}", fmt.as_str()))
                    .role("menuitem")
                    .label(lbl)
                    .focusable(true)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.download(fmt);
                        }
                    })
                    .child(text(lbl).font(t.small).color(p.text)),
            );
        }
        root = root.child(with_shadows(menu_box, p.elevation.popover).pin(Some(44.0), Some(8.0), None, None));
    }

    if state.more_menu_open {
        let mut menu_box = col()
            .key(format!("{key_prefix}-more-menu"))
            .role("menu")
            .label("Component card options")
            .min_w(192.0)
            .padding(space::S1)
            .radius(RADII.menu)
            .fill(p.popover);
        if compact {
            let lid_more_dark = lookup_id.clone();
            menu_box = menu_box.child(
                row()
                    .key(format!("{key_prefix}-more-dark"))
                    .role("menuitemcheckbox")
                    .label("Dark")
                    .checked(dark)
                    .focusable(true)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_more_dark) {
                            s.toggle_dark();
                            s.more_menu_open = false;
                        }
                    })
                    .child(text("Dark").font(t.small).color(p.text)),
            );
            if !formats.is_empty() {
                let lid_sub_press = lookup_id.clone();
                let lid_sub_key = lookup_id.clone();
                menu_box = menu_box.child(
                    row()
                        .key(format!("{key_prefix}-more-download-sub"))
                        .role("menuitem")
                        .label("Download")
                        .expanded(state.download_sub_open)
                        .focusable(true)
                        .px(space::S2)
                        .py(space::S1_5)
                        .radius(RADII.control)
                        .hover_fill(p.list_hover)
                        .on_press(move |host: &mut S, _: &mut Tx| {
                            if let Some(s) = (hooks.state_mut)(host, &lid_sub_press) {
                                s.download_sub_open = true;
                            }
                        })
                        .on_key(move |host: &mut S, ev: &KeyEvent, _| {
                            if ev.key == Key::Right
                                && let Some(s) = (hooks.state_mut)(host, &lid_sub_key)
                            {
                                s.download_sub_open = true;
                                return true;
                            }
                            false
                        })
                        .child(text("Download").font(t.small).color(p.text)),
                );
            }
        }
        if state.has_check_consistency {
            let lid_cons = lookup_id.clone();
            menu_box = menu_box.child(
                row()
                    .key(format!("{key_prefix}-more-consistency"))
                    .role("menuitem")
                    .label("Check consistency")
                    .focusable(true)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_cons) {
                            s.port.on_check_consistency(&s.frame.id);
                            s.more_menu_open = false;
                        }
                    })
                    .child(text("Check consistency").font(t.small).color(p.text)),
            );
        }
        if state.has_toggle_ready {
            let checked = !matches!(ready_status, ReadyForDevStatus::None);
            menu_box = menu_box.child(
                row()
                    .key(format!("{key_prefix}-more-ready"))
                    .role("menuitemcheckbox")
                    .label("Ready for dev")
                    .checked(checked)
                    .disabled(locked)
                    .focusable(!locked)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .child(text("Ready for dev").font(t.small).color(p.text)),
            );
        }
        let lid_dup = lookup_id.clone();
        let lid_rem = lookup_id.clone();
        menu_box = menu_box
            .child(
                row()
                    .key(format!("{key_prefix}-more-duplicate"))
                    .role("menuitem")
                    .label("Duplicate")
                    .focusable(true)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_dup) {
                            s.port.on_duplicate(&s.frame.id);
                            s.more_menu_open = false;
                        }
                    })
                    .child(text("Duplicate").font(t.small).color(p.text)),
            )
            .child(
                row()
                    .key(format!("{key_prefix}-more-remove"))
                    .role("menuitem")
                    .label("Remove from canvas")
                    .focusable(true)
                    .px(space::S2)
                    .py(space::S1_5)
                    .radius(RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_rem) {
                            s.port.on_remove(&s.frame.id);
                            s.more_menu_open = false;
                        }
                    })
                    .child(text("Remove from canvas").font(t.small).color(p.text)),
            );
        root = root.child(with_shadows(menu_box, p.elevation.popover).pin(Some(44.0), Some(8.0), None, None));

        if compact && state.download_sub_open && !formats.is_empty() {
            let mut sub_box = col()
                .key(format!("{key_prefix}-more-download-submenu"))
                .role("menu")
                .label("Download formats")
                .min_w(176.0)
                .padding(space::S1)
                .radius(RADII.menu)
                .fill(p.popover);
            for &fmt in formats {
                let lbl = format_label(fmt);
                let lid = lookup_id.clone();
                sub_box = sub_box.child(
                    row()
                        .key(format!("{key_prefix}-sub-dl-{}", fmt.as_str()))
                        .role("menuitem")
                        .label(lbl)
                        .focusable(true)
                        .px(space::S2)
                        .py(space::S1_5)
                        .radius(RADII.control)
                        .hover_fill(p.list_hover)
                        .on_press(move |host: &mut S, _: &mut Tx| {
                            if let Some(s) = (hooks.state_mut)(host, &lid) {
                                s.download(fmt);
                            }
                        })
                        .child(text(lbl).font(t.small).color(p.text)),
                );
            }
            root = root.child(with_shadows(sub_box, p.elevation.popover).pin(Some(44.0), Some(212.0), None, None));
        }
    }

    root
}
