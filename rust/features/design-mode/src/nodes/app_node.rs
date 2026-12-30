//! Live running web app route frame node (`renderer/design/nodes/app-node.tsx`,
//! `frame-actions.tsx`, `app-frame-menus.tsx`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use aiden_core::{utf16_len, utf16_prefix};
use aiden_design_core::app_bridge_messages::{
    AppBridgeCommand, AppBridgeErrorKind, AppBridgeMessage, parse_app_bridge_message,
};
use aiden_design_core::app_devices::{APP_DEVICE_NAMES, AppDevice};
use aiden_design_core::app_frame::{
    APP_DEFAULT_SCALE, APP_DEFAULT_VIEWPORT, APP_FRAME_SANDBOX, AppResizeMode, AppViewport, DESIGN_FRAME_HEADER_PX,
    app_frame_allow, app_frame_name, is_app_frame_id, is_app_route,
};
use aiden_design_core::app_frame_errors::{
    AppFrameErrorReport, AppFrameErrorReportDetail, AppFrameErrorReportOrigin, DesignAppFrameError,
    DesignAppFrameErrorAt, LoadFailureReason, PageErrorKind, error_reference, load_failure_sentence,
    server_stopped_sentence,
};
use aiden_design_core::app_frame_events::{
    APP_FRAME_BLOCKED_HOSTS, AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent, DesignAppFrameMountError,
    DesignAppFrameMountResult,
};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, consent_display_text,
    design_app_problem_message,
};
use aiden_design_core::element_chips::{ChipErrorOrigin, DesignChip, DesignErrorChip};
use aiden_design_core::frame_export::{DesignExportFormat, design_export_formats};
use aiden_design_core::inspect_values::InspectCommand;
use aiden_design_core::ready_for_dev::latest_save_epoch_ms;
use aiden_design_core::schema::{DesignColorScheme, DesignFrame};
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::space;
use aiden_ui::{Pal, Type};
use rune::{Align, El, Side, Tx, col, el, row, text};

use crate::frame_helpers::app_frame_feedback::FeedbackListenerId;
use crate::nodes::shared::NodeTitleRow;
use crate::nodes::shared::{
    AddChipOutcome, AppFrameErrorCardHost, AppFrameErrorCardProps, AppFrameErrorCardState, CHIP_STORE_FULL_MESSAGE,
    CanvasBounds, ChipRoom, DesignAppLogs, DesignAppLogsQuery, DesignElementChipTicket, ErrorCardLogs, ErrorCardSource,
    FocusGuardHoldId, FrameCaptureOutcome, FrameCommand, FrameEditEnd, FrameEditStart, FrameEvent, FrameFeedback,
    FrameProbe, FrameProbeKind, FrameReply, FrameRequestId, FrameSignalKind, FrameSnapshotKey, PAGE_ERROR_CLEAR_MS,
    PAGE_ERROR_REPEAT_MS, PageGeometry, PendingFrameCapture, ProbeRegistrationId, RequestResolution,
    RetiringFrameState, ScreenRect, SharedNodeStores, app_frame_card, app_frame_error_card_for, app_frame_picture,
    begin_frame_snapshot_capture, canvas_node_chrome, finish_frame_snapshot_capture, half_in_view, layout_guide_view,
    live_announcement, measure_box_to_screen_rect, next_announcement, read_last_log_lines, ready_for_dev_badge,
    screen_rect_to_measure_box, screen_rect_to_snapshot_rect, sr_only, visible_within, with_shadows,
};

/// At most this many bridge messages are read per second per frame; the rest are dropped (D12).
pub const APP_BRIDGE_MESSAGES_PER_SECOND: usize = 60;
/// Pictures of a live app frame are taken at most this often (D16).
pub const APP_FRAME_CAPTURE_GAP_MS: i64 = 2000;
/// A picture waits this long after a load or a hot update, so the page has drawn.
pub const APP_FRAME_CAPTURE_SETTLE_MS: i64 = 400;
/// Refused navigations show at most one toast per this long per frame; the latest link wins (D16).
pub const APP_FRAME_REFUSED_TOAST_GAP_MS: i64 = 1000;
/// Bounded restores for an unentered frame.
pub const APP_FRAME_RESTORES_NOT_ENTERED: u32 = 1;
/// Bounded restores for an entered frame.
pub const APP_FRAME_RESTORES_ENTERED: u32 = 3;
/// Stay duration in an entered frame after which its restore budget resets.
pub const APP_FRAME_RESTORE_STAY_MS: i64 = 10_000;
/// An updated dot clears once its frame has been at least half in view this long with window focused (S155).
pub const APP_FRAME_DOT_SEEN_MS: i64 = 1000;
/// Error report throttle/debounce window (ms) (S162, S328).
pub const APP_FRAME_ERROR_REPORT_MS: i64 = 250;
/// Width below which a live app frame header folds Dark and Download into More (3c, S92).
pub const APP_COMPACT_HEADER_PX: f64 = 240.0;

const PATH_CHARS: usize = 60;
const IPV6_SENTENCE: &str =
    "This app runs on IPv6 localhost, which the canvas can't show yet. Restart it on 127.0.0.1.";
const LOCALHOST_SENTENCE: &str = "Design mode only lets apps reach localhost for now.";

/// Host side-effect port injected into [`AppFrameState`] (replaces unbounded recording sinks).
pub trait AppNodePort {
    fn on_mount_request(&self, _req: AppMountRequest) {}
    fn on_start_app(&self, _chat_id: &str, _app_root: &str) {}
    fn on_retry_app(&self, _chat_id: &str, _app_root: &str) {}
    fn on_enter(&self, _frame_id: &str) {}
    fn on_leave(&self, _frame_id: &str) {}
    fn on_open_in_browser(&self, _url: &str) {}
    fn post_command(&self, _payload: Value, _origin: &str) {}
    fn begin_capture(&self, _pending: PendingFrameCapture) {}
    fn on_element_source_request(&self, _req: ElementSourceRequest) {}
    fn on_log_read(&self, _query: &DesignAppLogsQuery) {}
    fn write_clipboard(&self, _text: &str) {}
    fn on_resize_start(&self, _frame_id: &str, _mode: AppResizeMode) {}
    fn on_color_scheme_patch(&self, _scheme: Option<DesignColorScheme>) {}
    fn on_download(&self, _frame_id: &str, _format: DesignExportFormat) {}
    fn on_refused_toast(&self, _toast: RefusedNavigationToast) {}
    fn on_point_used(&self, _kind: &str) {}
    fn on_error_report(&self, _report: AppFrameErrorReport) {}
}

/// Default no-op [`AppNodePort`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopAppNodePort;

impl AppNodePort for NoopAppNodePort {}

/// Device preset matching `viewport` exactly, if any (`deviceOf` in `app-frame-menus.tsx`).
pub fn device_of(viewport: AppViewport) -> Option<AppDevice> {
    APP_DEVICE_NAMES.into_iter().find(|d| {
        let p = d.preset();
        p.width == viewport.width && p.height == viewport.height
    })
}

/// Action offered by a phase/mount overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppOverlayAction {
    Start,
    Connect,
    Retry,
}

impl AppOverlayAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Start app",
            Self::Connect => "Connect",
            Self::Retry => "Retry",
        }
    }
}

/// Overlay sentence + optional single button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppOverlay {
    pub text: String,
    pub action: Option<AppOverlayAction>,
}

/// Finds the app status for `app_root`, or a stopped stand-in if it is a candidate or chosen root.
pub fn app_status_for(snapshot: &DesignAppsSnapshot, app_root: &str) -> Option<DesignAppStatus> {
    if let Some(app) = snapshot.apps.iter().find(|e| e.app_root == app_root) {
        return Some(app.clone());
    }
    let candidate = snapshot.candidates.iter().find(|e| e.app_root == app_root);
    if candidate.is_none() && !snapshot.chosen.iter().any(|c| c == app_root) {
        return None;
    }
    Some(DesignAppStatus {
        workspace_id: snapshot.workspace_id.clone(),
        app_root: app_root.to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: None,
        framework_label: candidate.map(|c| c.framework_label.clone()).unwrap_or_else(|| "App".to_owned()),
        manager: None,
        script: None,
        phase: DesignAppPhase::Stopped,
        since: 0,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 0,
    })
}

/// Overlay for an app's phase (`phaseOverlay`).
pub fn phase_overlay(app: &DesignAppStatus) -> Option<AppOverlay> {
    match app.phase {
        DesignAppPhase::Running => None,
        DesignAppPhase::Consent => {
            Some(AppOverlay { text: "Waiting for you to allow the app to run".to_owned(), action: None })
        }
        DesignAppPhase::Installing | DesignAppPhase::Starting => Some(AppOverlay {
            text: if app.source == DesignAppSource::Attached {
                "Connecting…".to_owned()
            } else {
                "Starting…".to_owned()
            },
            action: None,
        }),
        DesignAppPhase::Crashed => {
            Some(AppOverlay { text: "The app's dev server stopped.".to_owned(), action: Some(AppOverlayAction::Retry) })
        }
        DesignAppPhase::Stopped => {
            let connect = app.source == DesignAppSource::Attached
                && app.url.is_some()
                && !matches!(app.problem, Some(DesignAppProblem::AttachUrlInvalid));
            if let Some(problem) = &app.problem {
                return Some(AppOverlay {
                    text: design_app_problem_message(problem, app.mock == Some(true)),
                    action: if connect { Some(AppOverlayAction::Connect) } else { None },
                });
            }
            if app.source == DesignAppSource::Attached {
                return Some(AppOverlay {
                    text: "Not connected".to_owned(),
                    action: if connect { Some(AppOverlayAction::Connect) } else { None },
                });
            }
            Some(AppOverlay { text: "Not running".to_owned(), action: Some(AppOverlayAction::Start) })
        }
    }
}

/// Overlay for a mount result (`mountOverlay`).
pub fn mount_overlay(result: &DesignAppFrameMountResult, app: &DesignAppStatus) -> Option<AppOverlay> {
    match result {
        DesignAppFrameMountResult::Ok { origin, .. } => {
            if origin.starts_with("http://[::1]") {
                Some(AppOverlay { text: IPV6_SENTENCE.to_owned(), action: None })
            } else {
                None
            }
        }
        DesignAppFrameMountResult::Err { error } => Some(AppOverlay {
            text: match error {
                DesignAppFrameMountError::TooManyFrames => "Too many live frames".to_owned(),
                DesignAppFrameMountError::LiveOff => "Live apps are off".to_owned(),
                DesignAppFrameMountError::AppNotRunning => {
                    if app.source == DesignAppSource::Attached {
                        "Connecting…".to_owned()
                    } else {
                        "Starting…".to_owned()
                    }
                }
                DesignAppFrameMountError::Unavailable => "This frame can't show the app.".to_owned(),
            },
            action: None,
        }),
    }
}

/// Escaped in-app path truncated to at most 60 UTF-16 code units (`shownPath`, matching JS `.length`/`.slice`).
pub fn shown_path(path: &str) -> String {
    let escaped = consent_display_text(path);
    if utf16_len(&escaped) > PATH_CHARS {
        let head = utf16_prefix(&escaped, PATH_CHARS - 1);
        format!("{head}…")
    } else {
        escaped
    }
}

/// Parses a refused link URL into its escaped host label and whether it can be opened in browser.
/// Strips `user[:pass]@` userinfo and lowercases the host to match WHATWG `new URL(url).host`.
pub fn refused_host(url: &str) -> (String, bool) {
    let lower = url.to_ascii_lowercase();
    let (scheme, default_port, rest) = if lower.starts_with("http://") {
        ("http:", ":80", &url[7..])
    } else if lower.starts_with("https://") {
        ("https:", ":443", &url[8..])
    } else if let Some((proto, _)) = url.split_once(':') {
        let p = format!("{}:", proto.to_ascii_lowercase());
        return (consent_display_text(&p), false);
    } else {
        return ("That link".to_owned(), false);
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host_port.is_empty() {
        return (consent_display_text(scheme), false);
    }
    let lower_host = host_port.to_ascii_lowercase();
    let normalized = lower_host.strip_suffix(default_port).unwrap_or(&lower_host);
    (consent_display_text(normalized), true)
}

/// Attributes and style of a mounted app iframe.
#[derive(Clone, Debug, PartialEq)]
pub struct AppIframeSpec {
    pub instance_id: u64,
    /// Counts assignments of `iframe.src`: the same address again loads it again.
    pub navigation: u64,
    pub frame_id: String,
    pub title: String,
    pub src: String,
    pub name: String,
    pub sandbox: String,
    pub allow: String,
    pub referrer_policy: String,
    pub inert: bool,
    pub entered_attr: bool,
    pub hidden_visibility: bool,
    pub loaded: bool,
    pub width: i64,
    pub height: f64,
    pub scale: f64,
    pub color_scheme: &'static str,
    pub has_v1_frame_id_attr: bool,
}

/// One mount request sent to `designCanvas:appFrameMount`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppMountRequest {
    pub chat_id: String,
    pub frame_id: String,
    pub mount_token: String,
}

/// One refused-navigation toast currently displayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedNavigationToast {
    pub message: String,
    pub url: Option<String>,
}

impl RefusedNavigationToast {
    /// The toast for a link out of the app; only a web address can be opened in the browser.
    #[must_use]
    pub fn for_url(url: String) -> Self {
        let (label, openable) = refused_host(&url);
        Self { message: format!("{label} is outside the app"), url: openable.then_some(url) }
    }
}

/// Recorded `designCanvas:elementSource` lookup request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementSourceRequest {
    pub frame_id: String,
    pub path: String,
    pub line: Option<i64>,
}

/// Cross-remount reported-error dedupe record (`reportedErrors` in `app-node.tsx`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedErrorRecord {
    pub run: String,
    pub route: String,
    pub key: String,
}

/// Shared cross-remount handles for [`AppFrameState`] (preserving feedback, snapshots, probes,
/// chips, document-level focus guard, and reported-error dedupe across remounts).
#[derive(Clone)]
pub struct AppFrameSharedStores {
    pub stores: SharedNodeStores,
    pub reported_errors: Rc<RefCell<HashMap<String, ReportedErrorRecord>>>,
}

impl Default for AppFrameSharedStores {
    fn default() -> Self {
        Self::new()
    }
}

impl AppFrameSharedStores {
    /// Creates a fresh bundle of shared cross-remount stores.
    #[must_use]
    pub fn new() -> Self {
        Self { stores: SharedNodeStores::new(), reported_errors: Rc::new(RefCell::new(HashMap::new())) }
    }

    /// Creates a bundle wrapping an existing canvas [`SharedNodeStores`].
    #[must_use]
    pub fn from_stores(stores: SharedNodeStores) -> Self {
        Self { stores, reported_errors: Rc::new(RefCell::new(HashMap::new())) }
    }
}

#[derive(Clone, Debug)]
struct RetainedIframe {
    key: String,
    origin: String,
    token: String,
    instance_id: u64,
}

#[derive(Clone, Debug, Default)]
struct RestoreTracker {
    key: Option<String>,
    count: u32,
    last_at: Option<i64>,
    to_path: bool,
}

#[derive(Clone, Debug)]
struct PendingErrorChipAdd {
    ticket: DesignElementChipTicket,
    chip: DesignErrorChip,
}

/// State backing `AppFrame`, `AppNode`, and `FrameActions` (`renderer/design/nodes/app-node.tsx`).
pub struct AppFrameState {
    pub frame: DesignFrame,
    pub chat_id: String,
    pub selected: bool,
    pub live: bool,
    pub canvas_visible: bool,
    pub entered: bool,
    pub design_live: bool,
    pub busy: bool,
    pub open_comments: usize,
    pub app_saved_at_ms: Option<f64>,
    pub show_node_chrome: bool,
    pub show_frame_actions: bool,
    pub show_ruler: bool,
    pub active_resize: Option<(String, AppResizeMode)>,
    pub now_ms: i64,
    /// When `true`, the host shell owns ticking the shared `probes` and `feedback` clocks (`CS-7`).
    pub shared_clock_owned_by_host: bool,
    pub window_focused: bool,
    pub canvas_inert: bool,
    pub content_rect: Option<ScreenRect>,
    pub canvas_bounds: CanvasBounds,

    // Apps status & optimistic override
    pub apps_snapshot: Option<Option<DesignAppsSnapshot>>,
    status_override: Option<DesignAppStatus>,

    // Mount & beforeMount (flushCanvas)
    pub awaiting_before_mount: bool,
    mount_nonce: u64,
    mount_key: Option<String>,
    mount_token: Option<String>,
    mount_revision: u64,
    mount_result: Option<DesignAppFrameMountResult>,
    token_counter: u64,

    // Iframe & load/ready pairing (N1)
    iframe_instance_counter: u64,
    active_iframe_instance: Option<u64>,
    active_iframe_src: Option<String>,
    iframe_navigations: u64,
    active_window_id: Option<u64>,
    next_window_id: u64,
    retained: Option<RetainedIframe>,
    loaded_key: Option<String>,
    ready_document: Option<String>,
    seen_key: Option<String>,
    seen_load: bool,
    seen_ready: bool,
    stuck_key: Option<String>,
    entered_key: Option<String>,
    guard_hold: Option<FocusGuardHoldId>,
    probe_reg: Option<ProbeRegistrationId>,
    probe_origin: Option<String>,
    probe_rect: Rc<RefCell<Option<ScreenRect>>>,
    probe_page_width: Rc<RefCell<f64>>,
    retiring: RetiringFrameState,
    retiring_pending: Option<PendingFrameCapture>,

    // Shared feedback subscription (throttles repeat errors via canonical store without re-entrant RefCell borrow)
    displayed_feedback: RefCell<FrameFeedback>,
    feedback_dirty: Rc<Cell<bool>>,
    feedback_listener: Option<FeedbackListenerId>,
    feedback_timer_due_ms: Option<i64>,

    // Bridge state, rate limit, scheme, breakpoints
    route_shown: String,
    page_key_for_path: String,
    page_path: Option<String>,
    breakpoints_key: Option<String>,
    breakpoints: Vec<i64>,
    posted_scheme_key: Option<String>,
    posted_scheme_dark: bool,
    page_loads: u64,
    readies_key: Option<String>,
    readies_count: u64,
    rate_window_start_ms: i64,
    rate_window_used: usize,

    // Capture throttling
    last_capture_ms: i64,
    pending_capture_due_ms: Option<i64>,

    // Restore budget
    restores: RestoreTracker,
    inside_since: Option<i64>,
    was_inside: bool,

    // Main notices (per mount token)
    events_token: Option<String>,
    pub blocked_count: i64,
    pub blocked_hosts: Vec<String>,
    pub suppressed_dialogs: Vec<AppFrameDialogKind>,
    last_refused_toast_ms: i64,
    pending_refused_url: Option<String>,
    refused_toast_due_ms: Option<i64>,
    pub active_toast: Option<RefusedNavigationToast>,

    // Updated dot clear
    dot_seen_since_ms: Option<i64>,

    // Error card source, logs, reporting, announcements
    source_key: Option<String>,
    pub card_source: Option<ErrorCardSource>,
    logs_key: Option<String>,
    pub card_logs: Option<ErrorCardLogs>,
    pub error_card: AppFrameErrorCardState,
    announced_error_key: Option<String>,
    pub said: String,
    pub announcement_changes: usize,
    pending_report_due_ms: Option<i64>,
    last_report_sig: Option<(bool, Option<String>, Option<String>, String)>,
    pending_log_chip: Option<PendingErrorChipAdd>,

    // Resize announcement
    was_resizing: bool,
    pub resize_announcement: String,

    // Open UI overlays
    pub blocked_popover_open: bool,
    pub download_menu_open: bool,
    pub more_menu_open: bool,
    pub device_menu_open: bool,

    // Shared per-canvas stores & injected host port
    pub shared: AppFrameSharedStores,
    port: Rc<dyn AppNodePort>,
}

impl Drop for AppFrameState {
    fn drop(&mut self) {
        self.cleanup_handles();
    }
}

impl AppFrameState {
    /// Creates a new `AppFrameState` with fresh shared stores and a no-op host port.
    pub fn new(frame: DesignFrame, design_live: bool, live: bool, apps: Option<DesignAppsSnapshot>) -> Self {
        Self::with_shared_and_port(
            frame,
            design_live,
            live,
            Some(apps),
            AppFrameSharedStores::new(),
            false,
            Rc::new(NoopAppNodePort),
        )
    }

    /// Creates a new `AppFrameState` sharing cross-remount stores with a no-op host port.
    pub fn with_shared(
        frame: DesignFrame,
        design_live: bool,
        live: bool,
        apps_snapshot: Option<Option<DesignAppsSnapshot>>,
        shared: AppFrameSharedStores,
        awaiting_before_mount: bool,
    ) -> Self {
        Self::with_shared_and_port(
            frame,
            design_live,
            live,
            apps_snapshot,
            shared,
            awaiting_before_mount,
            Rc::new(NoopAppNodePort),
        )
    }

    /// Creates a new `AppFrameState` sharing cross-remount stores and an injected [`AppNodePort`].
    pub fn with_shared_and_port(
        frame: DesignFrame,
        design_live: bool,
        live: bool,
        apps_snapshot: Option<Option<DesignAppsSnapshot>>,
        shared: AppFrameSharedStores,
        awaiting_before_mount: bool,
        port: Rc<dyn AppNodePort>,
    ) -> Self {
        let route = frame.route.clone().unwrap_or_else(|| "/".to_owned());
        let initial_fb = shared.stores.feedback.borrow().frame_feedback(&frame.id);
        let displayed_feedback = RefCell::new(initial_fb);
        let feedback_dirty = Rc::new(Cell::new(false));
        let dirty_flag = Rc::clone(&feedback_dirty);
        let listener_id = shared.stores.feedback.borrow_mut().subscribe(move || {
            dirty_flag.set(true);
        });

        let mut s = Self {
            frame,
            chat_id: "chat-1".to_owned(),
            selected: false,
            live,
            canvas_visible: true,
            entered: false,
            design_live,
            busy: false,
            open_comments: 0,
            app_saved_at_ms: None,
            show_node_chrome: false,
            show_frame_actions: false,
            show_ruler: false,
            active_resize: None,
            now_ms: 10_000,
            shared_clock_owned_by_host: false,
            window_focused: true,
            canvas_inert: false,
            content_rect: Some(ScreenRect { x: 0.0, y: 0.0, width: 640.0, height: 400.0 }),
            canvas_bounds: CanvasBounds { left: 0.0, top: 0.0, right: 1920.0, bottom: 1080.0 },
            apps_snapshot,
            status_override: None,
            awaiting_before_mount,
            mount_nonce: 0,
            mount_key: None,
            mount_token: None,
            mount_revision: 0,
            mount_result: None,
            token_counter: 1,
            iframe_instance_counter: 1,
            active_iframe_instance: None,
            active_iframe_src: None,
            iframe_navigations: 0,
            active_window_id: None,
            next_window_id: 1,
            retained: None,
            loaded_key: None,
            ready_document: None,
            seen_key: None,
            seen_load: false,
            seen_ready: false,
            stuck_key: None,
            entered_key: None,
            guard_hold: None,
            probe_reg: None,
            probe_origin: None,
            probe_rect: Rc::new(RefCell::new(Some(ScreenRect { x: 0.0, y: 0.0, width: 640.0, height: 400.0 }))),
            probe_page_width: Rc::new(RefCell::new(APP_DEFAULT_VIEWPORT.width as f64)),
            retiring: RetiringFrameState::new(live),
            retiring_pending: None,
            displayed_feedback,
            feedback_dirty,
            feedback_listener: Some(listener_id),
            feedback_timer_due_ms: None,
            route_shown: route,
            page_key_for_path: String::new(),
            page_path: None,
            breakpoints_key: None,
            breakpoints: Vec::new(),
            posted_scheme_key: None,
            posted_scheme_dark: false,
            page_loads: 0,
            readies_key: None,
            readies_count: 0,
            rate_window_start_ms: i64::MIN / 2,
            rate_window_used: 0,
            last_capture_ms: i64::MIN / 2,
            pending_capture_due_ms: None,
            restores: RestoreTracker::default(),
            inside_since: None,
            was_inside: false,
            events_token: None,
            blocked_count: 0,
            blocked_hosts: Vec::new(),
            suppressed_dialogs: Vec::new(),
            last_refused_toast_ms: i64::MIN / 2,
            pending_refused_url: None,
            refused_toast_due_ms: None,
            active_toast: None,
            dot_seen_since_ms: None,
            source_key: None,
            card_source: None,
            logs_key: None,
            card_logs: None,
            error_card: AppFrameErrorCardState::default(),
            announced_error_key: None,
            said: String::new(),
            announcement_changes: 0,
            pending_report_due_ms: None,
            last_report_sig: None,
            pending_log_chip: None,
            was_resizing: false,
            resize_announcement: String::new(),
            blocked_popover_open: false,
            download_menu_open: false,
            more_menu_open: false,
            device_menu_open: false,
            shared,
            port,
        };
        s.reconcile();
        s
    }

    fn cleanup_handles(&mut self) {
        if let Some(hold) = self.guard_hold.take() {
            self.shared.stores.focus_guard.borrow_mut().release(hold);
        }
        if let Some(reg) = self.probe_reg.take() {
            self.shared.stores.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg);
            self.probe_origin = None;
        }
        if let Some(listener) = self.feedback_listener.take() {
            self.shared.stores.feedback.borrow_mut().unsubscribe(listener);
        }
    }

    /// Releases the focus guard, probe, and feedback listener when unmounting this frame instance.
    pub fn unmount(&mut self) {
        self.cleanup_handles();
        self.pending_capture_due_ms = None;
        self.pending_report_due_ms = None;
        self.feedback_timer_due_ms = None;
    }

    pub fn app_root(&self) -> &str {
        self.frame.app_root.as_deref().unwrap_or(".")
    }

    pub fn route(&self) -> &str {
        self.frame.route.as_deref().unwrap_or("/")
    }

    pub fn viewport(&self) -> AppViewport {
        self.frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT)
    }

    pub fn scale(&self) -> f64 {
        self.frame.scale.unwrap_or(APP_DEFAULT_SCALE)
    }

    pub fn dark(&self) -> bool {
        self.frame.color_scheme == Some(DesignColorScheme::Dark)
    }

    pub fn compact_header(&self) -> bool {
        self.frame.w < APP_COMPACT_HEADER_PX
    }

    /// Displayed feedback snapshot (throttled via `FrameFeedbackStore::subscribe`).
    pub fn displayed_feedback(&self) -> FrameFeedback {
        if self.feedback_dirty.replace(false) {
            let next = self.shared.stores.feedback.borrow().frame_feedback(&self.frame.id);
            *self.displayed_feedback.borrow_mut() = next;
        }
        self.displayed_feedback.borrow().clone()
    }

    /// Resolved app status (including optimistic override).
    pub fn app_status(&self) -> Option<DesignAppStatus> {
        let snap = self.apps_snapshot.as_ref()?.as_ref()?;
        let base = app_status_for(snap, self.app_root())?;
        if let Some(ov) = &self.status_override
            && ov.app_root == base.app_root
            && ov.revision >= base.revision
        {
            return Some(ov.clone());
        }
        Some(base)
    }

    fn current_mount_origin_and_token(&self) -> Option<(String, String)> {
        self.mount_key.as_ref()?;
        let token = self.mount_token.as_ref()?;
        let Some(DesignAppFrameMountResult::Ok { origin, .. }) = &self.mount_result else {
            return None;
        };
        if origin.starts_with("http://[::1]") {
            return None;
        }
        Some((origin.clone(), token.clone()))
    }

    fn shown_iframe_info(&self) -> Option<(String, String, String, u64)> {
        if let Some((origin, token)) = self.current_mount_origin_and_token() {
            let key = format!("{origin}|{token}");
            let inst = self.active_iframe_instance.unwrap_or(1);
            return Some((key, origin, token, inst));
        }
        if self.retiring.is_retiring(self.live, self.canvas_visible)
            && let Some(ret) = &self.retained
        {
            return Some((ret.key.clone(), ret.origin.clone(), ret.token.clone(), ret.instance_id));
        }
        None
    }

    /// Current page error / load error / server error visible on the frame.
    pub fn current_error(&self) -> Option<DesignAppFrameError> {
        if !self.design_live {
            return None;
        }
        self.displayed_feedback().error
    }

    /// True when the frame is stuck behind `"This page leads outside the app."`.
    pub fn is_stuck(&self) -> bool {
        self.shown_iframe_info().is_some_and(|(k, _, _, _)| self.stuck_key.as_deref() == Some(k.as_str()))
    }

    /// True when a page/load error card covers the mounted iframe.
    pub fn page_card_showing(&self) -> bool {
        let fb = self.displayed_feedback();
        self.design_live
            && self.shown_iframe_info().is_some()
            && !fb.error_hidden
            && fb.error.as_ref().is_some_and(|e| !matches!(e, DesignAppFrameError::Server { .. }))
    }

    /// True when the iframe is entered and not blocked by stuck/error card.
    pub fn inside(&self) -> bool {
        let blocked = self.is_stuck() || self.page_card_showing();
        let iframe_key = self.current_mount_origin_and_token().map(|(o, t)| format!("{o}|{t}"));
        self.entered && iframe_key.is_some() && self.entered_key == iframe_key && !blocked
    }

    /// True when double-clicking the frame can enter it.
    pub fn enterable(&self) -> bool {
        let blocked = self.is_stuck() || self.page_card_showing();
        self.static_card_text().is_none() && self.live && self.current_mount_origin_and_token().is_some() && !blocked
    }

    /// Top-level static card sentence (`"Live apps are off"`, `"This app isn't in this workspace"`, etc.).
    pub fn static_card_text(&self) -> Option<String> {
        if !self.design_live {
            return Some("Live apps are off".to_owned());
        }
        match &self.apps_snapshot {
            None => None,
            Some(None) => Some(design_app_problem_message(&DesignAppProblem::Unavailable, false)),
            Some(Some(_)) => {
                if self.app_status().is_none() {
                    Some("This app isn't in this workspace".to_owned())
                } else {
                    None
                }
            }
        }
    }

    /// Current phase or mount overlay, if any.
    pub fn overlay(&self) -> Option<AppOverlay> {
        if self.static_card_text().is_some() {
            return None;
        }
        let app = self.app_status()?;
        if let Some(ov) = phase_overlay(&app) {
            return Some(ov);
        }
        if self.live
            && let Some(res) = &self.mount_result
        {
            return mount_overlay(res, &app);
        }
        None
    }

    /// Server crash error if the app is currently crashed.
    pub fn server_error(&self) -> Option<DesignAppFrameError> {
        if !self.design_live {
            return None;
        }
        let app = self.app_status()?;
        if app.phase != DesignAppPhase::Crashed {
            return None;
        }
        let exit_code = app.exit_code.flatten().map(i64::from);
        let message = server_stopped_sentence(exit_code, app.signal.as_deref());
        Some(DesignAppFrameError::Server { message, exit_code, signal: app.signal })
    }

    /// Active iframe specification when mounted on screen.
    pub fn iframe(&self) -> Option<AppIframeSpec> {
        if self.static_card_text().is_some() {
            return None;
        }
        if self.overlay().is_some() && self.shown_iframe_info().is_none() {
            return None;
        }
        let (shown_key, origin, token, inst) = self.shown_iframe_info()?;
        let loaded = self.loaded_key.as_deref() == Some(shown_key.as_str());
        let blocked = self.is_stuck() || self.page_card_showing();
        let inside = self.inside();
        let vp = self.viewport();
        let scale = self.scale();
        let content_h = (self.frame.h - DESIGN_FRAME_HEADER_PX as f64).max(0.0);
        let height = if scale > 0.0 { content_h / scale } else { vp.height as f64 };
        let src = self.active_iframe_src.clone().unwrap_or_else(|| format!("{origin}{}", self.route()));
        Some(AppIframeSpec {
            instance_id: inst,
            navigation: self.iframe_navigations,
            frame_id: self.frame.id.clone(),
            title: self.frame.title.clone(),
            src,
            name: app_frame_name(&self.frame.id, &token).unwrap_or_default(),
            sandbox: APP_FRAME_SANDBOX.to_owned(),
            allow: app_frame_allow(),
            referrer_policy: "no-referrer".to_owned(),
            inert: !inside,
            entered_attr: inside,
            hidden_visibility: blocked,
            loaded,
            width: vp.width,
            height,
            scale,
            color_scheme: if self.dark() { "dark" } else { "light" },
            has_v1_frame_id_attr: false,
        })
    }

    /// Guest window id of the active iframe.
    pub fn iframe_window_id(&self) -> Option<u64> {
        if self.shown_iframe_info().is_some() { self.active_window_id } else { None }
    }

    /// Current snapshot data URL when visible under a card, while loading, or when not live.
    pub fn displayed_snapshot(&self) -> Option<String> {
        let shown = self.shown_iframe_info();
        let loaded = shown.as_ref().is_some_and(|(k, _, _, _)| self.loaded_key.as_deref() == Some(k.as_str()));
        let show_picture = self.static_card_text().is_some()
            || self.overlay().is_some()
            || self.page_card_showing()
            || self.is_stuck()
            || shown.is_none()
            || !loaded;
        if !show_picture {
            return None;
        }
        self.shared.stores.snapshots.borrow().peek(&self.frame.id, &FrameSnapshotKey::Number(0)).map(|p| p.data_url)
    }

    /// Current page-reported breakpoints for this mount.
    pub fn page_breakpoints(&self) -> &[i64] {
        let shown_key = self.shown_iframe_info().map(|(k, _, _, _)| k);
        if shown_key.is_some() && self.breakpoints_key == shown_key { &self.breakpoints } else { &[] }
    }

    /// Current page-reported in-app path if different from the frame's route.
    pub fn shown_in_app_path(&self) -> Option<String> {
        let shown_key = self.shown_iframe_info().map(|(k, _, _, _)| k)?;
        if self.page_key_for_path != shown_key {
            return None;
        }
        let path = self.page_path.as_deref()?;
        if path == self.route() { None } else { Some(shown_path(path)) }
    }

    /// Current mount token (if any).
    pub fn current_mount_token(&self) -> Option<&str> {
        self.mount_token.as_deref()
    }

    /// Updates the observed iframe `src` after guest navigation (prior to restore/reload).
    pub fn observe_iframe_navigation(&mut self, src: impl Into<String>) {
        self.active_iframe_src = Some(src.into());
    }

    /// Completes an asynchronous capture started via [`AppNodePort::begin_capture`].
    /// Drops stale results automatically when the snapshot cache's capture epoch moved.
    pub fn finish_capture(&mut self, pending: PendingFrameCapture, outcome: FrameCaptureOutcome) -> Option<String> {
        finish_frame_snapshot_capture(&mut self.shared.stores.snapshots.borrow_mut(), pending, outcome)
    }

    /// Completes an in-flight retiring capture (if any) and unmounts the retiring iframe.
    pub fn finish_retiring_capture(&mut self, outcome: FrameCaptureOutcome) -> Option<String> {
        let result = self.retiring_pending.take().and_then(|pending| {
            finish_frame_snapshot_capture(&mut self.shared.stores.snapshots.borrow_mut(), pending, outcome)
        });
        self.retiring.finish();
        result
    }

    fn next_mount_token(&mut self) -> String {
        let id = self.token_counter;
        self.token_counter += 1;
        format!("tok{id:029x}")
    }

    fn sync_probe(&mut self, origin: &str, page_key: String) {
        *self.probe_rect.borrow_mut() = self.content_rect;
        *self.probe_page_width.borrow_mut() = self.viewport().width as f64;
        if self.probe_reg.is_some() && self.probe_origin.as_deref() == Some(origin) {
            self.shared.stores.probes.borrow_mut().set_probe_page_key(&self.frame.id, page_key);
            return;
        }
        if let Some(reg) = self.probe_reg.take() {
            self.shared.stores.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg);
        }
        let origin_owned = origin.to_owned();
        let port = Rc::clone(&self.port);
        let probe_rect = Rc::clone(&self.probe_rect);
        let probe_page_width = Rc::clone(&self.probe_page_width);
        let probe_rect2 = Rc::clone(&self.probe_rect);
        let probe_page_width2 = Rc::clone(&self.probe_page_width);
        let probes_for_scroll = Rc::clone(&self.shared.stores.probes);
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
                PageGeometry::new(screen_rect_to_measure_box(r), pw)?.page_point(sx, sy)
            }),
            screen_rect: Rc::new(move |rect| {
                let r = (*probe_rect2.borrow())?;
                let pw = *probe_page_width2.borrow();
                let scroll = probes_for_scroll.borrow().frame_scroll(&fid_for_scroll);
                let mapped = PageGeometry::new(screen_rect_to_measure_box(r), pw)?.screen_rect(&rect, scroll)?;
                Some(measure_box_to_screen_rect(mapped))
            }),
        };
        let reg = self.shared.stores.probes.borrow_mut().register_frame_probe(probe);
        self.probe_reg = Some(reg);
        self.probe_origin = Some(origin.to_owned());
    }

    fn arm_feedback_timer(&mut self, delay_ms: i64) {
        let due = self.now_ms + delay_ms;
        self.feedback_timer_due_ms = Some(self.feedback_timer_due_ms.map_or(due, |cur| cur.min(due)));
    }

    /// Delay (ms) until the next pending internal timer fires, if any.
    #[must_use]
    pub fn next_timer_delay_ms(&self) -> Option<u64> {
        let dot_due = if self.design_live && self.displayed_feedback().updated {
            let seen = self.window_focused
                && !self.canvas_inert
                && self.content_rect.is_some_and(|r| half_in_view(r, self.canvas_bounds));
            if seen {
                let since = self.dot_seen_since_ms.unwrap_or(self.now_ms);
                Some(since + APP_FRAME_DOT_SEEN_MS)
            } else {
                None
            }
        } else {
            None
        };
        let mut earliest: Option<i64> = None;
        for due in [
            self.pending_report_due_ms,
            self.pending_capture_due_ms,
            self.refused_toast_due_ms,
            self.retiring.fallback_due_ms(),
            self.feedback_timer_due_ms,
            dot_due,
        ]
        .into_iter()
        .flatten()
        {
            earliest = Some(earliest.map_or(due, |cur| cur.min(due)));
        }
        earliest.map(|due| due.saturating_sub(self.now_ms).max(0) as u64)
    }

    /// Schedules Rune `tx.wake_after` for the earliest pending app frame timer.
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
            self.reconcile();
        }
        self.schedule_timers(tx);
    }

    /// Reconciles route changes, server errors, mount lifecycle, focus guard, scheme posts, error reporting, and announcements.
    pub fn reconcile(&mut self) {
        // 1. Route change resets path, breakpoints, load, stuck, feedback, restores, readies
        let route = self.route().to_owned();
        if self.route_shown != route {
            self.route_shown = route.clone();
            self.breakpoints_key = None;
            self.breakpoints.clear();
            self.page_key_for_path.clear();
            self.page_path = None;
            self.loaded_key = None;
            self.stuck_key = None;
            self.ready_document = None;
            self.seen_key = None;
            self.seen_load = false;
            self.seen_ready = false;
            self.readies_key = None;
            self.readies_count = 0;
            self.restores = RestoreTracker::default();
            self.shared.stores.feedback.borrow_mut().forget_frame_feedback(&self.frame.id);
            if let Some((origin, _)) = self.current_mount_origin_and_token() {
                self.active_iframe_src = Some(format!("{origin}{route}"));
                self.iframe_navigations += 1;
            }
        }

        // 2. Resize announcement on resize end
        let resizing = self.design_live && self.active_resize.as_ref().is_some_and(|(fid, _)| fid == &self.frame.id);
        if self.was_resizing != resizing {
            self.was_resizing = resizing;
            if resizing {
                self.resize_announcement.clear();
            } else {
                let vp = self.viewport();
                self.resize_announcement = format!("Viewport {} by {}", vp.width, vp.height);
            }
        }

        // 3. Server crash error -> feedback store
        let app = self.app_status();
        let server_err = self.server_error();
        if self.design_live && app.is_some() {
            self.shared.stores.feedback.borrow_mut().note_server_state(&self.frame.id, server_err.clone());
        }

        // 4. Mount lifecycle
        let running = self.design_live
            && app.as_ref().is_some_and(|a| a.phase == DesignAppPhase::Running && a.origin.is_some())
            && is_app_frame_id(&self.frame.id);
        let next_mount_key = if running && self.live {
            app.as_ref().and_then(|a| a.origin.as_ref()).map(|o| format!("{o}|{}", self.mount_nonce))
        } else {
            None
        };
        if self.mount_key != next_mount_key {
            self.mount_key = next_mount_key.clone();
            self.mount_result = None;
            self.mount_token = None;
            self.active_iframe_instance = None;
            self.active_iframe_src = None;
            self.active_window_id = None;
            if next_mount_key.is_some() && !self.awaiting_before_mount {
                self.issue_mount_request(app.as_ref().map(|a| a.revision).unwrap_or(0));
            }
        } else if self.mount_key.is_some() && self.mount_token.is_none() && !self.awaiting_before_mount {
            self.issue_mount_request(app.as_ref().map(|a| a.revision).unwrap_or(0));
        }

        // Retry mount after app-not-running when revision moves
        let cur_rev = app.as_ref().map(|a| a.revision).unwrap_or(0);
        if matches!(
            self.mount_result,
            Some(DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::AppNotRunning })
        ) && cur_rev != self.mount_revision
        {
            self.mount_nonce += 1;
            self.reconcile();
            return;
        }

        // 5. Retained iframe & retiring capture (N1)
        let iframe_pair = self.current_mount_origin_and_token();
        let iframe_key = iframe_pair.as_ref().map(|(o, t)| format!("{o}|{t}"));
        if let (Some((origin, token)), Some(key)) = (&iframe_pair, &iframe_key) {
            if self.retained.as_ref().map(|r| r.key.as_str()) != Some(key.as_str()) {
                let inst = self.iframe_instance_counter;
                self.iframe_instance_counter += 1;
                self.active_iframe_instance = Some(inst);
                let src = format!("{origin}{}", self.route());
                self.active_iframe_src = Some(src);
                let wid = self.next_window_id;
                self.next_window_id += 1;
                self.active_window_id = Some(wid);
                self.retained = Some(RetainedIframe {
                    key: key.clone(),
                    origin: origin.clone(),
                    token: token.clone(),
                    instance_id: inst,
                });
            }
        } else if iframe_key.is_none() && self.live && self.retained.is_some() {
            // App stopped while live: drop retained iframe so leaving live later doesn't resurrect it!
            self.retained = None;
        }

        let current_key = iframe_key.as_deref().or_else(|| self.retained.as_ref().map(|r| r.key.as_str()));
        let error_now = self.current_error();
        let showing_for_retire = current_key.is_some()
            && self.loaded_key.as_deref() == current_key
            && self.ready_document.as_deref() == current_key
            && error_now.is_none()
            && self.stuck_key.as_deref() != current_key;
        if let Some((fid, key, rect)) = self.retiring.sync(
            &self.frame.id,
            &FrameSnapshotKey::Number(0),
            self.live,
            self.canvas_visible,
            showing_for_retire,
            self.content_rect,
            self.canvas_bounds,
            self.canvas_inert,
            self.now_ms,
        ) {
            let pending = begin_frame_snapshot_capture(
                &mut self.shared.stores.snapshots.borrow_mut(),
                &fid,
                key,
                screen_rect_to_snapshot_rect(rect),
            );
            self.retiring_pending = Some(pending.clone());
            self.port.begin_capture(pending);
        }

        // 6. Focus guard (held while iframe is on screen; released idempotently otherwise)
        let shown = self.shown_iframe_info();
        if shown.is_some() {
            if self.guard_hold.is_none() {
                self.guard_hold = Some(self.shared.stores.focus_guard.borrow_mut().hold());
            }
        } else if let Some(hold) = self.guard_hold.take() {
            self.shared.stores.focus_guard.borrow_mut().release(hold);
        }

        // 7. Reset per-mount notices when mount token changes
        let shown_token = shown.as_ref().map(|(_, _, t, _)| t.clone());
        if self.events_token != shown_token {
            self.events_token = shown_token;
            self.blocked_count = 0;
            self.blocked_hosts.clear();
            self.suppressed_dialogs.clear();
            self.pending_refused_url = None;
            self.refused_toast_due_ms = None;
            self.blocked_popover_open = false;
        }

        // 8. Probe registration
        if let Some((sk, origin, _, _)) = &shown {
            self.sync_probe(origin, format!("{sk}#{}", self.page_loads));
        } else if let Some(reg) = self.probe_reg.take() {
            self.shared.stores.probes.borrow_mut().unregister_frame_probe(&self.frame.id, reg);
            self.probe_origin = None;
        }

        // 9. Entered / stale leave lifecycle
        if self.entered && self.entered_key.is_none() && iframe_key.is_some() {
            self.entered_key = iframe_key.clone();
        } else if !self.entered && self.entered_key.is_some() {
            self.entered_key = None;
        }
        let blocked = self.is_stuck() || self.page_card_showing();
        let stale = self.entered
            && (blocked || iframe_key.is_none() || (self.entered_key.is_some() && self.entered_key != iframe_key));
        if stale {
            self.entered = false;
            self.entered_key = None;
            self.port.on_leave(&self.frame.id);
        }

        let inside_now = self.inside();
        if inside_now != self.was_inside {
            self.was_inside = inside_now;
            if inside_now {
                self.inside_since = Some(self.now_ms);
                self.restores.count = 0;
            } else {
                self.inside_since = None;
            }
        }

        // 10. Cancel pending capture if page is no longer cleanly showing
        let loaded = shown.as_ref().is_some_and(|(k, _, _, _)| self.loaded_key.as_deref() == Some(k.as_str()));
        if !(loaded && !self.is_stuck() && error_now.is_none()) {
            self.pending_capture_due_ms = None;
        }

        // 11. Post scheme when loaded & dark changed
        if loaded && let Some((sk, origin, _, _)) = &shown {
            let told =
                if self.posted_scheme_key.as_deref() == Some(sk.as_str()) { self.posted_scheme_dark } else { false };
            let dark = self.dark();
            if told != dark {
                self.posted_scheme_key = Some(sk.clone());
                self.posted_scheme_dark = dark;
                self.post_app_command(origin, &AppBridgeCommand::SetScheme { dark });
                self.shared.stores.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Scheme { dark });
            }
        }

        // 12. Source lookup for page error (`designCanvas:elementSource`)
        match &error_now {
            Some(DesignAppFrameError::Page { at: Some(at), .. }) => {
                let key = format!("{}\n{}", at.path, at.line.map(|l| l.to_string()).unwrap_or_default());
                if self.source_key.as_deref() != Some(key.as_str()) {
                    self.source_key = Some(key);
                    self.card_source = Some(ErrorCardSource::Pending);
                    self.port.on_element_source_request(ElementSourceRequest {
                        frame_id: self.frame.id.clone(),
                        path: at.path.clone(),
                        line: at.line,
                    });
                }
            }
            Some(DesignAppFrameError::Page { at: None, .. }) => {
                self.source_key = None;
                self.card_source = Some(ErrorCardSource::Missing);
            }
            _ => {
                self.source_key = None;
                self.card_source = None;
            }
        }

        // 13. Server crash logs state
        if let Some(a) = &app
            && server_err.is_some()
        {
            let lkey = format!("{}\n{}\n{}", a.app_root, a.since, a.revision);
            if a.source == DesignAppSource::Attached {
                self.logs_key = Some(lkey);
                self.card_logs = Some(ErrorCardLogs::Unseen);
            } else if self.logs_key.as_deref() != Some(lkey.as_str()) {
                self.logs_key = Some(lkey);
                self.card_logs = Some(ErrorCardLogs::Loading);
            }
        } else {
            self.logs_key = None;
            self.card_logs = None;
        }

        // 14. Polite announcement once per new page or load error (never per "more", never for crash)
        let err_key = match &error_now {
            Some(DesignAppFrameError::Page { message, .. }) => Some(format!("page\n{message}")),
            Some(DesignAppFrameError::Load { message }) => Some(format!("load\n{message}")),
            _ => None,
        };
        match err_key {
            None => self.announced_error_key = None,
            Some(k) if self.announced_error_key.as_deref() != Some(k.as_str()) => {
                self.announced_error_key = Some(k);
                let msg = format!("Error in {}", self.frame.title);
                self.announce(&msg);
            }
            _ => {}
        }

        // 15. Schedule throttled error report to main (`designCanvas:appFrameError`, S162, S181, S328)
        let run = app
            .as_ref()
            .and_then(|a| if a.phase == DesignAppPhase::Running { Some(a.since.to_string()) } else { None });
        let report_key = self.current_report_detail().map(|d| serde_json::to_string(&d).unwrap_or_default());
        let sig = (self.design_live, run.clone(), report_key, self.route().to_owned());
        if self.last_report_sig.as_ref() != Some(&sig) {
            self.last_report_sig = Some(sig);
            if self.design_live && run.is_some() && self.pending_report_due_ms.is_none() {
                self.pending_report_due_ms = Some(self.now_ms + APP_FRAME_ERROR_REPORT_MS);
            }
        }

        // 16. Track dot-seen start when visible + focused so `next_timer_delay_ms` can wake after 1 s
        if self.design_live && self.displayed_feedback().updated {
            let seen = self.window_focused
                && !self.canvas_inert
                && self.content_rect.is_some_and(|r| half_in_view(r, self.canvas_bounds));
            if seen {
                self.dot_seen_since_ms.get_or_insert(self.now_ms);
            } else {
                self.dot_seen_since_ms = None;
            }
        } else {
            self.dot_seen_since_ms = None;
        }
    }

    fn issue_mount_request(&mut self, revision: u64) {
        let token = self.next_mount_token();
        self.mount_token = Some(token.clone());
        self.mount_revision = revision;
        self.port.on_mount_request(AppMountRequest {
            chat_id: self.chat_id.clone(),
            frame_id: self.frame.id.clone(),
            mount_token: token,
        });
    }

    fn current_report_detail(&self) -> Option<AppFrameErrorReportDetail> {
        if !self.design_live {
            return None;
        }
        // Use immediate feedback (including repeat errors) when flushing report, matching TS ref.
        let err = self.shared.stores.feedback.borrow().frame_feedback(&self.frame.id).error?;
        match err {
            DesignAppFrameError::Page { message, at, more, .. } => Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Page,
                message,
                at,
                more: if more > 0 { Some(more) } else { None },
            }),
            DesignAppFrameError::Load { message } => Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Load,
                message,
                at: None,
                more: None,
            }),
            DesignAppFrameError::Server { .. } => None,
        }
    }

    /// Puts the node on its canvas's clock. What its first look already timed keeps its wait.
    pub fn start_clock_at(&mut self, now_ms: i64) {
        let moved = now_ms - self.now_ms;
        self.now_ms = now_ms;
        for due in [&mut self.pending_report_due_ms, &mut self.feedback_timer_due_ms, &mut self.dot_seen_since_ms] {
            *due = due.map(|at| at + moved);
        }
    }

    /// What main was last told of this frame's error.
    #[must_use]
    pub fn reported_error(&self) -> Option<ReportedErrorRecord> {
        self.shared.reported_errors.borrow().get(&self.frame.id).cloned()
    }

    fn flush_error_report(&mut self) {
        if !self.design_live {
            return;
        }
        let Some(run) = self
            .app_status()
            .and_then(|a| if a.phase == DesignAppPhase::Running { Some(a.since.to_string()) } else { None })
        else {
            return;
        };
        let route = self.route().to_owned();
        let detail = self.current_report_detail();
        let key = detail.as_ref().map(|d| serde_json::to_string(d).unwrap_or_default());
        let last = self.shared.reported_errors.borrow().get(&self.frame.id).cloned();
        let same = last.as_ref().is_some_and(|l| l.run == run && l.route == route);
        match key {
            None => {
                if last.is_none() {
                    return;
                }
                self.shared.reported_errors.borrow_mut().remove(&self.frame.id);
                if !same {
                    return;
                }
            }
            Some(k) => {
                if same && last.as_ref().map(|l| l.key.as_str()) == Some(k.as_str()) {
                    return;
                }
                self.shared
                    .reported_errors
                    .borrow_mut()
                    .insert(self.frame.id.clone(), ReportedErrorRecord { run, route: route.clone(), key: k });
            }
        }
        self.port.on_error_report(AppFrameErrorReport { frame_id: self.frame.id.clone(), route, error: detail });
    }

    /// Completes `beforeMount` (`flushCanvas`), allowing `designCanvas:appFrameMount` to proceed.
    pub fn finish_before_mount(&mut self) {
        self.awaiting_before_mount = false;
        self.reconcile();
    }

    /// Delivers the mount reply from main (`designCanvas:appFrameMount`).
    pub fn resolve_mount(&mut self, token: &str, result: DesignAppFrameMountResult) {
        if self.mount_token.as_deref() != Some(token) {
            return;
        }
        self.mount_result = Some(result);
        self.reconcile();
    }

    /// Updates the workspace apps snapshot (`designApp:status` notification).
    pub fn set_apps_snapshot(&mut self, snapshot: DesignAppsSnapshot) {
        self.apps_snapshot = Some(Some(snapshot));
        self.reconcile();
    }

    /// Updates `entered` state.
    pub fn set_entered(&mut self, entered: bool) {
        self.entered = entered;
        self.reconcile();
    }

    /// Updates `live` state.
    pub fn set_live(&mut self, live: bool) {
        self.live = live;
        self.reconcile();
    }

    /// Updates `live` state and schedules Rune timers via `tx.wake_after`.
    pub fn set_live_tx(&mut self, live: bool, tx: &mut Tx) {
        self.set_live(live);
        self.schedule_timers(tx);
    }

    /// Updates the frame's route (and optional title).
    pub fn set_route(&mut self, route: &str, title: Option<&str>) {
        self.frame.route = Some(route.to_owned());
        if let Some(t) = title {
            self.frame.title = t.to_owned();
        }
        self.reconcile();
    }

    /// Updates the frame's colorScheme (`Light` / `Dark`).
    pub fn set_color_scheme(&mut self, scheme: Option<DesignColorScheme>) {
        self.frame.color_scheme = scheme;
        self.reconcile();
    }

    /// Updates `active_resize` (for resize-end announcement).
    pub fn set_active_resize(&mut self, active: Option<(String, AppResizeMode)>) {
        self.active_resize = active;
        self.reconcile();
    }

    /// Marks the iframe as loaded (`onLoad`), pairing with `ready` for captures (N1).
    pub fn on_iframe_load(&mut self) {
        let Some((shown_key, _, _, _)) = self.shown_iframe_info() else { return };
        self.loaded_key = Some(shown_key.clone());
        self.mark_seen(&shown_key, true);
        self.reconcile();
    }

    /// Marks the iframe as loaded and schedules Rune timers via `tx.wake_after`.
    pub fn on_iframe_load_tx(&mut self, tx: &mut Tx) {
        self.on_iframe_load();
        self.schedule_timers(tx);
    }

    fn mark_seen(&mut self, key: &str, is_load: bool) {
        if self.seen_key.as_deref() != Some(key) {
            self.seen_key = Some(key.to_owned());
            self.seen_load = false;
            self.seen_ready = false;
        }
        if is_load {
            self.seen_load = true;
        } else {
            self.seen_ready = true;
        }
        if !self.seen_load || !self.seen_ready {
            return;
        }
        self.seen_load = false;
        self.seen_ready = false;
        self.ready_document = Some(key.to_owned());
        self.request_capture();
    }

    fn forget_document(&mut self, key: Option<&str>) {
        self.seen_key = key.map(str::to_owned);
        self.seen_load = false;
        self.seen_ready = false;
        self.ready_document = None;
    }

    fn request_capture(&mut self) {
        if self.pending_capture_due_ms.is_some() {
            return;
        }
        let gap_wait = self.last_capture_ms.saturating_add(APP_FRAME_CAPTURE_GAP_MS) - self.now_ms;
        let wait = APP_FRAME_CAPTURE_SETTLE_MS.max(gap_wait);
        self.pending_capture_due_ms = Some(self.now_ms + wait);
    }

    /// Delivers a `window` `message` event with lazy data unpacking (enforces 60/s budget BEFORE reading `data`, S326).
    pub fn receive_bridge_message_lazy<F>(&mut self, origin: &str, source_window_id: Option<u64>, read_data: F)
    where
        F: FnOnce() -> Value,
    {
        let Some((shown_key, shown_origin, _, _)) = self.shown_iframe_info() else {
            return;
        };
        if self.active_window_id.is_none() || source_window_id != self.active_window_id || origin != shown_origin {
            return;
        }
        // S326: rate budget counted BEFORE reading `event.data`.
        if self.now_ms - self.rate_window_start_ms >= 1000 {
            self.rate_window_start_ms = self.now_ms;
            self.rate_window_used = 0;
        }
        if self.rate_window_used >= APP_BRIDGE_MESSAGES_PER_SECOND {
            return;
        }
        self.rate_window_used += 1;
        let data = read_data();
        let Some(msg) = parse_app_bridge_message(Some(&data), origin) else {
            return;
        };
        match msg {
            AppBridgeMessage::Ready => {
                let dark = self.dark();
                self.posted_scheme_key = Some(shown_key.clone());
                self.posted_scheme_dark = dark;
                if dark {
                    self.post_app_command(&shown_origin, &AppBridgeCommand::SetScheme { dark: true });
                }
                self.page_loads += 1;
                if self.readies_key.as_deref() != Some(shown_key.as_str()) {
                    self.readies_key = Some(shown_key.clone());
                    self.readies_count = 0;
                }
                self.readies_count += 1;
                let counts = self.readies_count > 1;
                let had_page_err = matches!(
                    self.shared.stores.feedback.borrow().frame_feedback(&self.frame.id).error,
                    Some(DesignAppFrameError::Page { .. })
                );
                self.shared.stores.feedback.borrow_mut().note_frame_signal(
                    &self.frame.id,
                    FrameSignalKind::Ready,
                    self.now_ms as f64,
                    counts,
                );
                if had_page_err {
                    self.arm_feedback_timer(PAGE_ERROR_CLEAR_MS as i64);
                }
                self.mark_seen(&shown_key, false);
                let pk = format!("{shown_key}#{}", self.page_loads);
                self.shared
                    .stores
                    .probes
                    .borrow_mut()
                    .deliver_frame_event(&self.frame.id, FrameEvent::Ready { page_key: pk });
                self.reconcile();
            }
            AppBridgeMessage::Route { path } => {
                self.page_key_for_path = shown_key;
                self.page_path = Some(path);
            }
            AppBridgeMessage::Error { kind, message, at } => {
                let page_kind = match kind {
                    AppBridgeErrorKind::Error => PageErrorKind::Error,
                    AppBridgeErrorKind::Rejection => PageErrorKind::Rejection,
                    AppBridgeErrorKind::Overlay => PageErrorKind::Overlay,
                    AppBridgeErrorKind::Module => PageErrorKind::Module,
                };
                let err_at = at.map(|a| DesignAppFrameErrorAt { path: a.path, line: a.line });
                let had_error = self.shared.stores.feedback.borrow().frame_feedback(&self.frame.id).error.is_some();
                self.shared.stores.feedback.borrow_mut().note_page_error(
                    &self.frame.id,
                    page_kind,
                    message.clone(),
                    err_at.clone(),
                    self.now_ms as f64,
                );
                if had_error {
                    self.arm_feedback_timer(PAGE_ERROR_REPEAT_MS as i64);
                }
                self.shared.stores.probes.borrow_mut().deliver_frame_event(
                    &self.frame.id,
                    FrameEvent::Error {
                        error: DesignAppFrameError::Page { kind: page_kind, message, at: err_at, more: 0 },
                    },
                );
                self.reconcile();
            }
            AppBridgeMessage::Hmr => {
                let current_err = self.shared.stores.feedback.borrow().frame_feedback(&self.frame.id).error;
                if current_err.is_none() {
                    self.request_capture();
                } else if matches!(current_err, Some(DesignAppFrameError::Page { .. })) {
                    self.arm_feedback_timer(PAGE_ERROR_CLEAR_MS as i64);
                }
                self.shared.stores.feedback.borrow_mut().note_frame_signal(
                    &self.frame.id,
                    FrameSignalKind::Hmr,
                    self.now_ms as f64,
                    true,
                );
                self.shared.stores.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Hmr);
                self.reconcile();
            }
            AppBridgeMessage::Escape => {
                if self.inside() {
                    self.entered = false;
                    self.entered_key = None;
                    self.port.on_leave(&self.frame.id);
                    self.reconcile();
                }
            }
            AppBridgeMessage::Breakpoints { widths } => {
                self.breakpoints_key = Some(shown_key);
                self.breakpoints = widths;
            }
            AppBridgeMessage::Scroll { x, y } => {
                self.shared.stores.probes.borrow_mut().deliver_frame_event(&self.frame.id, FrameEvent::Scroll { x, y });
            }
            AppBridgeMessage::EditStart { request_id, element } => {
                let page_key = format!("{shown_key}#{}", self.page_loads);
                let message = FrameEditStart { request_id, element };
                self.shared
                    .stores
                    .probes
                    .borrow_mut()
                    .deliver_frame_event(&self.frame.id, FrameEvent::EditStart { page_key, message });
            }
            AppBridgeMessage::EditEnd { request_id, cancelled, plain, changes, text, element } => {
                let page_key = format!("{shown_key}#{}", self.page_loads);
                let message = FrameEditEnd { request_id, cancelled, plain, changes, text, element };
                self.shared
                    .stores
                    .probes
                    .borrow_mut()
                    .deliver_frame_event(&self.frame.id, FrameEvent::EditEnd { page_key, message });
            }
            other => {
                let pk = format!("{shown_key}#{}", self.page_loads);
                self.shared.stores.probes.borrow_mut().deliver_frame_reply(&self.frame.id, &pk, FrameReply::App(other));
            }
        }
    }

    /// Convenience wrapper over `receive_bridge_message_lazy`.
    pub fn receive_bridge_message(&mut self, origin: &str, source_window_id: Option<u64>, data: Value) {
        self.receive_bridge_message_lazy(origin, source_window_id, || data);
    }

    /// Delivers a bridge message and schedules any armed Rune timers via `tx.wake_after`.
    pub fn receive_bridge_message_tx(&mut self, origin: &str, source_window_id: Option<u64>, data: Value, tx: &mut Tx) {
        self.receive_bridge_message(origin, source_window_id, data);
        self.schedule_timers(tx);
    }

    /// Delivers a main -> renderer `designCanvas:appFrame` event.
    pub fn receive_main_event(&mut self, event: DesignAppFrameEvent) {
        let Some((_, _, current_token, _)) = self.shown_iframe_info() else {
            return;
        };
        match event {
            DesignAppFrameEvent::Blocked { frame_id, mount_token, count, hosts } => {
                if frame_id != self.frame.id || mount_token != current_token {
                    return;
                }
                if self.blocked_count < count {
                    self.blocked_count = count;
                    self.blocked_hosts = hosts;
                }
            }
            DesignAppFrameEvent::DialogSuppressed { frame_id, mount_token, dialog } => {
                if frame_id != self.frame.id || mount_token != current_token {
                    return;
                }
                if !self.suppressed_dialogs.contains(&dialog) {
                    self.suppressed_dialogs.push(dialog);
                }
            }
            DesignAppFrameEvent::NavigationRefused { frame_id, mount_token, url } => {
                if frame_id != self.frame.id || mount_token != current_token {
                    return;
                }
                self.pending_refused_url = Some(url);
                if self.refused_toast_due_ms.is_some() {
                    return;
                }
                let wait = self.last_refused_toast_ms.saturating_add(APP_FRAME_REFUSED_TOAST_GAP_MS) - self.now_ms;
                if wait <= 0 {
                    if let Some(u) = self.pending_refused_url.take() {
                        self.show_refused_toast(u);
                    }
                } else {
                    self.refused_toast_due_ms = Some(self.now_ms + wait);
                }
            }
            DesignAppFrameEvent::NavigationRestore { frame_id, mount_token } => {
                if frame_id != self.frame.id || mount_token != current_token {
                    return;
                }
                self.handle_navigation_restore();
            }
            DesignAppFrameEvent::LoadFailed { frame_id, mount_token, failure } => {
                if frame_id != self.frame.id || mount_token != current_token {
                    return;
                }
                let shown_key = self.shown_iframe_info().map(|(k, _, _, _)| k);
                self.forget_document(shown_key.as_deref());
                let reason = match failure {
                    AppFrameLoadFailure::Http { status } => LoadFailureReason::Http(status as u16),
                    AppFrameLoadFailure::Network { code } => LoadFailureReason::Network(code),
                };
                let sentence = load_failure_sentence(reason, self.route());
                self.shared.stores.feedback.borrow_mut().note_load_failed(&self.frame.id, sentence, self.now_ms as f64);
                self.reconcile();
            }
        }
    }

    /// Delivers a main event and schedules any armed Rune timers via `tx.wake_after`.
    pub fn receive_main_event_tx(&mut self, event: DesignAppFrameEvent, tx: &mut Tx) {
        self.receive_main_event(event);
        self.schedule_timers(tx);
    }

    /// The page's process died or never started: the load card says so until it is reloaded.
    pub fn page_gone(&mut self, sentence: &str) {
        let shown_key = self.shown_iframe_info().map(|(key, _, _, _)| key);
        self.forget_document(shown_key.as_deref());
        self.shared.stores.feedback.borrow_mut().note_load_failed(&self.frame.id, sentence, self.now_ms as f64);
        self.reconcile();
    }

    fn show_refused_toast(&mut self, url: String) {
        self.last_refused_toast_ms = self.now_ms;
        let toast = RefusedNavigationToast::for_url(url);
        self.active_toast = Some(toast.clone());
        self.port.on_refused_toast(toast);
    }

    fn handle_navigation_restore(&mut self) {
        let Some((shown_key, shown_origin, _, _)) = self.shown_iframe_info() else {
            return;
        };
        if self.is_stuck() {
            return;
        }
        let at = self.now_ms;
        let prev = if self.restores.key.as_deref() == Some(shown_key.as_str()) {
            self.restores.clone()
        } else {
            RestoreTracker { key: Some(shown_key.clone()), count: 0, last_at: None, to_path: false }
        };
        let entered_now = self.inside();
        let mut count = prev.count;
        if entered_now {
            let stayed_from = match (prev.last_at, self.inside_since) {
                (Some(l), Some(s)) => l.max(s),
                (None, Some(s)) => s,
                _ => i64::MAX,
            };
            if at.saturating_sub(stayed_from) >= APP_FRAME_RESTORE_STAY_MS {
                count = 0;
            }
        }
        count += 1;
        let limit = if entered_now { APP_FRAME_RESTORES_ENTERED } else { APP_FRAME_RESTORES_NOT_ENTERED };
        if count > limit {
            self.restores = RestoreTracker { key: Some(shown_key.clone()), count, last_at: Some(at), to_path: false };
            self.stuck_key = Some(shown_key);
            self.reconcile();
            return;
        }
        let mut path = if self.page_key_for_path == shown_key {
            self.page_path.as_deref().filter(|p| is_app_route(p)).map(str::to_owned)
        } else {
            None
        };
        if prev.to_path {
            path = None;
            self.page_path = None;
        }
        let to_path = path.as_deref().is_some_and(|p| p != self.route());
        self.restores = RestoreTracker { key: Some(shown_key.clone()), count, last_at: Some(at), to_path };
        self.forget_document(Some(&shown_key));
        let dest = path.as_deref().unwrap_or(self.route());
        self.active_iframe_src = Some(format!("{shown_origin}{dest}"));
        self.iframe_navigations += 1;
    }

    /// Clicks Reload (from stuck card or load-failed card): clears stuck state synchronously and reloads frame route.
    pub fn reload(&mut self) {
        let shown = self.shown_iframe_info();
        let shown_key = shown.as_ref().map(|(k, _, _, _)| k.clone());
        self.restores = RestoreTracker { key: shown_key.clone(), count: 0, last_at: None, to_path: false };
        self.page_path = None;
        self.stuck_key = None;
        self.forget_document(shown_key.as_deref());
        if let Some((_, origin, _, _)) = shown {
            self.active_iframe_src = Some(format!("{origin}{}", self.route()));
            self.iframe_navigations += 1;
        }
        self.reconcile();
    }

    /// Clicks `Start app`, `Connect`, or `Retry` on the phase/server overlay (instant optimistic `Starting…`).
    pub fn trigger_app_action(&mut self, action: AppOverlayAction) {
        let Some(base) =
            self.apps_snapshot.as_ref().and_then(|s| s.as_ref()).and_then(|s| app_status_for(s, self.app_root()))
        else {
            return;
        };
        let mut optimistic = base.clone();
        optimistic.phase = DesignAppPhase::Starting;
        optimistic.problem = None;
        self.status_override = Some(optimistic);
        match action {
            AppOverlayAction::Retry => self.port.on_retry_app(&self.chat_id, &base.app_root),
            AppOverlayAction::Start | AppOverlayAction::Connect => {
                self.port.on_start_app(&self.chat_id, &base.app_root);
            }
        }
        self.reconcile();
    }

    /// Resolves a pending `designCanvas:elementSource` lookup (`Some((path, line))` or `None`).
    pub fn resolve_element_source(&mut self, found: Option<(&str, Option<i64>)>) {
        self.card_source = Some(match found {
            Some((path, Some(line))) => ErrorCardSource::Found(format!("{path}:{line}")),
            Some((path, None)) => ErrorCardSource::Found(path.to_owned()),
            None => ErrorCardSource::Missing,
        });
    }

    /// Reads crashed server logs via the 2-step canonical `read_last_log_lines` protocol (S188) and updates the card.
    pub fn load_crash_logs<F>(&mut self, mut fetch: F)
    where
        F: FnMut(DesignAppLogsQuery) -> Option<DesignAppLogs>,
    {
        if self.server_error().is_none() {
            return;
        }
        if self.app_status().is_some_and(|a| a.source == DesignAppSource::Attached) {
            self.card_logs = Some(ErrorCardLogs::Unseen);
            return;
        }
        let port = Rc::clone(&self.port);
        let lines = read_last_log_lines(|req| {
            port.on_log_read(&req);
            fetch(req)
        });
        self.card_logs = Some(ErrorCardLogs::Lines(lines));
    }

    /// The lookup the error card still waits for: its key, and the path and line the page reported.
    #[must_use]
    pub fn wanted_error_source(&self) -> Option<(String, String, Option<i64>)> {
        if self.card_source != Some(ErrorCardSource::Pending) {
            return None;
        }
        let key = self.source_key.clone()?;
        match self.current_error()? {
            DesignAppFrameError::Page { at: Some(at), .. } => Some((key, at.path, at.line)),
            _ => None,
        }
    }

    /// The server run whose last output the card still waits for, with its app root.
    #[must_use]
    pub fn wanted_crash_logs(&self) -> Option<(String, String)> {
        if self.card_logs != Some(ErrorCardLogs::Loading) {
            return None;
        }
        Some((self.logs_key.clone()?, self.app_root().to_owned()))
    }

    /// Shows the last output of the server run `key`, and adds it to a waiting `Fix with Aiden` chip.
    /// An answer for an earlier run is dropped.
    pub fn resolve_crash_logs(&mut self, key: &str, lines: Vec<String>) {
        if self.logs_key.as_deref() != Some(key) {
            return;
        }
        self.card_logs = Some(ErrorCardLogs::Lines(lines.clone()));
        self.finish_fix_with_aiden_logs(lines);
    }

    /// Starts `Fix with Aiden` from the error card. For a started crashed server, returns `true` if awaiting log read (N3).
    pub fn trigger_fix_with_aiden(&mut self) -> bool {
        let Some(err) = self.current_error() else { return false };
        let Some(ws_id) = self.apps_snapshot.as_ref().and_then(|s| s.as_ref()).map(|s| s.workspace_id.clone()) else {
            return false;
        };
        let attached = self.app_status().is_some_and(|a| a.source == DesignAppSource::Attached);
        let source_line = match &self.card_source {
            Some(ErrorCardSource::Found(s)) => Some(s.clone()),
            _ => None,
        };
        let (origin, message, more) = match &err {
            DesignAppFrameError::Page { message, more, .. } => {
                (ChipErrorOrigin::Page, message.clone(), if *more > 0 { Some(*more) } else { None })
            }
            DesignAppFrameError::Load { message } => (ChipErrorOrigin::Load, message.clone(), None),
            DesignAppFrameError::Server { message, .. } => (ChipErrorOrigin::Server, message.clone(), None),
        };
        let chip = DesignErrorChip {
            id: format!("err-{}", self.now_ms),
            origin,
            app_root: self.app_root().to_owned(),
            frame_id: Some(self.frame.id.clone()),
            frame_title: Some(self.frame.title.clone()),
            route: Some(self.route().to_owned()),
            component_file: None,
            export_name: None,
            viewport: Some(self.viewport()),
            look: Some(if self.dark() { DesignColorScheme::Dark } else { DesignColorScheme::Light }),
            message,
            source: source_line,
            more,
            logs: None,
        };
        let ticket = self.shared.stores.chips.ticket(&self.chat_id);
        match self.shared.stores.chips.room(&self.chat_id, &ws_id, &DesignChip::Error(chip.clone())) {
            ChipRoom::Full => {
                self.announce(CHIP_STORE_FULL_MESSAGE);
                return false;
            }
            ChipRoom::Already => {
                self.announce("Already in your message");
                return false;
            }
            ChipRoom::Room | ChipRoom::Replace => {}
        }
        if origin == ChipErrorOrigin::Server && !attached {
            self.pending_log_chip = Some(PendingErrorChipAdd { ticket, chip });
            return true;
        }
        self.finish_error_chip_add(ticket, chip, &ws_id);
        false
    }

    /// Completes a deferred `Fix with Aiden` server log read (N3: drops if chips were cleared meanwhile).
    pub fn finish_fix_with_aiden_logs(&mut self, lines: Vec<String>) {
        let Some(mut pending) = self.pending_log_chip.take() else { return };
        let Some(ws_id) = self.apps_snapshot.as_ref().and_then(|s| s.as_ref()).map(|s| s.workspace_id.clone()) else {
            return;
        };
        if !lines.is_empty() {
            pending.chip.logs = Some(lines);
        }
        self.finish_error_chip_add(pending.ticket, pending.chip, &ws_id);
    }

    fn finish_error_chip_add(&mut self, ticket: DesignElementChipTicket, chip: DesignErrorChip, ws_id: &str) {
        match self.shared.stores.chips.add(&self.chat_id, ws_id, DesignChip::Error(chip), None, Some(ticket)) {
            AddChipOutcome::Stale => {}
            AddChipOutcome::Full => self.announce(CHIP_STORE_FULL_MESSAGE),
            AddChipOutcome::Already => self.announce("Already in your message"),
            AddChipOutcome::Added | AddChipOutcome::Replaced => {
                self.port.on_point_used("ask");
                self.announce("Added the error to your message");
            }
        }
    }

    /// Copies the error reference to clipboard (`errorReference`) and announces `"Copied the error"`.
    pub fn copy_error(&mut self) {
        let Some(err) = self.current_error() else { return };
        let message = match &err {
            DesignAppFrameError::Page { message, .. }
            | DesignAppFrameError::Load { message }
            | DesignAppFrameError::Server { message, .. } => message.as_str(),
        };
        let source = match &self.card_source {
            Some(ErrorCardSource::Found(s)) => Some(s.as_str()),
            _ => None,
        };
        let log_refs: Vec<&str> = match &self.card_logs {
            Some(ErrorCardLogs::Lines(lines)) => lines.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        let text = error_reference(message, source, Some(self.route()), &log_refs);
        self.port.write_clipboard(&text);
        self.announce("Copied the error");
    }

    /// Double-click gesture on the frame (enters only when `enterable()`).
    pub fn double_click(&mut self) {
        if self.enterable() {
            self.port.on_enter(&self.frame.id);
        }
    }

    /// Sends an inspect command through this frame's registered probe (`requestFromFrame`).
    pub fn request_inspect(&mut self, command: InspectCommand, timeout_ms: u64) -> Option<FrameRequestId> {
        self.shown_iframe_info()?;
        let id = self.shared.stores.probes.borrow_mut().request_from_frame(
            &self.frame.id,
            FrameCommand::Inspect(command),
            timeout_ms,
        );
        matches!(self.shared.stores.probes.borrow().request_state(id), RequestResolution::Pending).then_some(id)
    }

    /// Sends a generic `AppBridgeCommand` (such as `TokensRead` or `Scan`) through this frame's probe.
    pub fn request_app_command(&mut self, command: AppBridgeCommand, timeout_ms: u64) -> Option<FrameRequestId> {
        self.shown_iframe_info()?;
        let id = self.shared.stores.probes.borrow_mut().request_from_frame(
            &self.frame.id,
            FrameCommand::App(command),
            timeout_ms,
        );
        matches!(self.shared.stores.probes.borrow().request_state(id), RequestResolution::Pending).then_some(id)
    }

    fn post_app_command(&self, origin: &str, command: &AppBridgeCommand) {
        if let Some(payload) = aiden_design_core::app_bridge_messages::format_app_bridge_command(origin, command) {
            self.port.post_command(payload, origin);
        }
    }

    fn announce(&mut self, msg: &str) {
        self.said = next_announcement(&self.said, msg);
        self.announcement_changes += 1;
    }

    /// Advances all internal timers by `delta_ms` (feedback clears, repeat-error flush, captures,
    /// toasts, dot clear, error reports, probes).
    pub fn advance_ms(&mut self, delta_ms: i64) {
        let step = delta_ms.max(0);
        self.now_ms += step;
        if !self.shared_clock_owned_by_host {
            self.shared.stores.feedback.borrow_mut().tick(step as u64);
            self.shared.stores.probes.borrow_mut().tick(step as u64);
        }
        self.retiring.tick(self.now_ms);
        if !self.retiring.is_retiring(self.live, self.canvas_visible) {
            self.retiring_pending = None;
        }
        if let Some(due) = self.feedback_timer_due_ms
            && self.now_ms >= due
        {
            self.feedback_timer_due_ms = None;
        }

        // Refused navigation coalesced toast
        if let Some(due) = self.refused_toast_due_ms
            && self.now_ms >= due
        {
            self.refused_toast_due_ms = None;
            if let Some(url) = self.pending_refused_url.take() {
                self.show_refused_toast(url);
            }
        }

        // Capture throttle timer (real async capture port via begin_frame_snapshot_capture)
        if let Some(due) = self.pending_capture_due_ms
            && self.now_ms >= due
        {
            self.pending_capture_due_ms = None;
            let shown = self.shown_iframe_info();
            let loaded = shown.as_ref().is_some_and(|(k, _, _, _)| self.loaded_key.as_deref() == Some(k.as_str()));
            if loaded
                && !self.is_stuck()
                && self.current_error().is_none()
                && let Some(rect) = self.content_rect
                && visible_within(rect, self.canvas_bounds)
            {
                self.last_capture_ms = self.now_ms;
                let pending = begin_frame_snapshot_capture(
                    &mut self.shared.stores.snapshots.borrow_mut(),
                    &self.frame.id,
                    FrameSnapshotKey::Number(0),
                    screen_rect_to_snapshot_rect(rect),
                );
                self.port.begin_capture(pending);
            }
        }

        // Updated dot seen check (S155)
        if self.design_live && self.displayed_feedback().updated {
            let seen = self.window_focused
                && !self.canvas_inert
                && self.content_rect.is_some_and(|r| half_in_view(r, self.canvas_bounds));
            if !seen {
                self.dot_seen_since_ms = None;
            } else {
                let since = *self.dot_seen_since_ms.get_or_insert(self.now_ms);
                if self.now_ms - since >= APP_FRAME_DOT_SEEN_MS {
                    self.shared.stores.feedback.borrow_mut().clear_frame_updated(&self.frame.id);
                    self.dot_seen_since_ms = None;
                }
            }
        } else {
            self.dot_seen_since_ms = None;
        }

        // Error report timer (S162, S328)
        if let Some(due) = self.pending_report_due_ms
            && self.now_ms >= due
        {
            self.pending_report_due_ms = None;
            self.flush_error_report();
        }

        self.reconcile();
    }
}

impl AppFrameErrorCardHost for AppFrameState {
    fn error_card_state_mut(&mut self) -> &mut AppFrameErrorCardState {
        &mut self.error_card
    }

    fn on_fix(&mut self) {
        let awaiting_logs = self.trigger_fix_with_aiden();
        if awaiting_logs && let Some(ErrorCardLogs::Lines(lines)) = self.card_logs.clone() {
            self.finish_fix_with_aiden_logs(lines);
        }
    }

    fn on_copy(&mut self) {
        self.copy_error();
    }

    fn on_show_page(&mut self) {
        let fid = self.frame.id.clone();
        self.shared.stores.feedback.borrow_mut().hide_frame_error(&fid);
        self.reconcile();
    }

    fn on_reload(&mut self) {
        self.reload();
    }

    fn on_retry(&mut self) {
        if let Some(act) = self.overlay().and_then(|ov| ov.action) {
            self.trigger_app_action(act);
        }
    }
}

fn format_label(fmt: DesignExportFormat) -> &'static str {
    match fmt {
        DesignExportFormat::Png => "PNG image",
        DesignExportFormat::Pdf => "PDF",
        DesignExportFormat::Source => "Original file",
    }
}

fn dialog_kind_str(kind: AppFrameDialogKind) -> &'static str {
    match kind {
        AppFrameDialogKind::Alert => "alert",
        AppFrameDialogKind::Confirm => "confirm",
        AppFrameDialogKind::Prompt => "prompt",
        AppFrameDialogKind::Print => "print",
        AppFrameDialogKind::Beforeunload => "beforeunload",
    }
}

/// What a frame's page was stopped from doing (`BlockedLabel`): a press opens [`blocked_popover`].
/// None when nothing was.
pub(super) fn blocked_label<S: 'static>(
    key_prefix: &str,
    blocked: i64,
    dialogs: &[AppFrameDialogKind],
    open: bool,
    toggle: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if blocked == 0 && dialogs.is_empty() {
        return None;
    }
    let label = if blocked > 0 { format!("{blocked} blocked") } else { "Dialogs off".to_owned() };
    Some(
        Button::<S>::new(format!("{key_prefix}-blocked-label"), label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .tint(p.text3)
            .expanded(open)
            .on_press(move |host: &mut S, _| toggle(host))
            .build(p, t),
    )
}

/// The hosts a page could not reach and the dialogs it could not open, behind [`blocked_label`]:
/// Escape or a press outside closes it and gives the label focus again.
pub(super) fn blocked_popover<S: 'static>(
    key_prefix: &str,
    hosts: &[String],
    dialogs: &[AppFrameDialogKind],
    close: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let label_key = format!("{key_prefix}-blocked-label");
    let back_to = label_key.clone();
    let mut pop = col()
        .key(format!("{key_prefix}-blocked-popover"))
        .role("dialog")
        .label("Blocked requests")
        .w(288.0)
        .padding(space::S3)
        .gap(space::S2)
        .radius(RADII.menu)
        .fill(p.popover)
        .anchored(label_key, Side::Bottom, Align::End, 6.0)
        .raise()
        .modal_tx(true, move |host: &mut S, tx: &mut Tx| {
            close(host);
            tx.focus(back_to.clone(), tx.focus_visible());
        });
    if !hosts.is_empty() {
        let mut list = col().role("list").label("Blocked hosts").gap(space::S0_5);
        for (idx, host_name) in hosts.iter().enumerate() {
            list = list.child(
                row()
                    .key(format!("{key_prefix}-blocked-host-{idx}"))
                    .role("listitem")
                    .child(text(consent_display_text(host_name)).font(t.small).color(p.text)),
            );
        }
        pop = pop.child(list);
    }
    if hosts.len() >= APP_FRAME_BLOCKED_HOSTS {
        pop = pop.child(text("Other hosts may not be listed.").font(t.small).color(p.text2));
    }
    if !dialogs.is_empty() {
        let names: Vec<&str> = dialogs.iter().copied().map(dialog_kind_str).collect();
        pop = pop.child(
            text(format!("Dialogs are turned off on the canvas: {}", names.join(", "))).font(t.small).color(p.text2),
        );
    }
    with_shadows(pop.child(text(LOCALHOST_SENTENCE).font(t.small).color(p.text2)), p.elevation.popover)
}

/// Host state accessors for [`app_frame_view_for`].
pub struct AppFrameHooks<S> {
    pub state: for<'a> fn(&'a S, &str) -> Option<&'a AppFrameState>,
    pub state_mut: for<'a> fn(&'a mut S, &str) -> Option<&'a mut AppFrameState>,
}

impl<S> Clone for AppFrameHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for AppFrameHooks<S> {}

/// Rune `El` view for `AppFrame` with explicit palette and typography (self-hosted [`AppFrameState`]).
pub fn app_frame_view_with(state: &AppFrameState, p: &Pal, t: &Type) -> El {
    let hooks = AppFrameHooks { state: |s, _| Some(s), state_mut: |s, _| Some(s) };
    app_frame_view_for(state, &state.frame.id, hooks, p, t)
}

/// Host-generic Rune `El` view for `AppFrame`, registering every event handler on `S`.
pub fn app_frame_view_for<S: 'static>(host: &S, frame_id: &str, hooks: AppFrameHooks<S>, p: &Pal, t: &Type) -> El {
    app_frame_view_titled(host, frame_id, hooks, NodeTitleRow::default(), p, t)
}

/// [`app_frame_view_for`] with the canvas's own title field and actions in its title row.
pub fn app_frame_view_titled<S: 'static>(
    host: &S,
    frame_id: &str,
    hooks: AppFrameHooks<S>,
    title_row: NodeTitleRow,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(state) = (hooks.state)(host, frame_id) else {
        return el().key(format!("app-frame-{frame_id}"));
    };
    let lookup_id = frame_id.to_owned();
    let state_frame_id = state.frame.id.clone();
    let key_prefix = format!("app-frame-{state_frame_id}");
    let vp = state.viewport();
    let dark = state.dark();
    let fb = state.displayed_feedback();
    let error = state.current_error();
    let server_err = state.server_error();
    let shown = state.shown_iframe_info();
    let stuck = state.is_stuck();
    let page_card = state.page_card_showing();
    let snapshot = state.displayed_snapshot();
    let name = if state.frame.title.is_empty() { "frame".to_owned() } else { state.frame.title.clone() };

    // Title slot: optional Updated dot, title, optional variant label
    let mut title_slot = row().items_center().gap(space::S1_5).min_w(0.0);
    if state.design_live && fb.updated {
        title_slot = title_slot.child(
            row()
                .key(format!("{key_prefix}-updated-dot"))
                .items_center()
                .child(el().w(8.0).h(8.0).radius(RADII.pill).fill(p.accent).a11y_hidden())
                .child(sr_only(text("Updated").font(t.small).color(p.text))),
        );
    }
    title_slot = title_slot.child(text(state.frame.title.clone()).font(t.strong_plain).color(p.text).truncate());
    if let Some(lbl) = &state.frame.label {
        title_slot = title_slot.child(text(lbl.clone()).font(t.small).color(p.text2).truncate());
    }

    // Status row
    let mut status_row = row().items_center().gap(space::S1_5);
    let mut status_count = 0usize;
    if let Some(badge) = ready_for_dev_badge(
        &state.frame,
        latest_save_epoch_ms(fb.last_changed_epoch_ms.map(|ms| ms as f64), state.app_saved_at_ms),
        state.open_comments,
        false,
        p,
        t,
    ) {
        status_row = status_row.child(badge);
        status_count += 1;
    }
    if let Some(path_str) = state.shown_in_app_path() {
        status_row = status_row.child(text(path_str).font(t.small).color(p.text2).max_w(160.0));
        status_count += 1;
    }
    if !state.design_live {
        status_row = status_row.child(text(format!("{} × {}", vp.width, vp.height)).font(t.small).color(p.text2));
        status_count += 1;
    }
    if error.is_some() && fb.error_hidden {
        let lid = lookup_id.clone();
        status_row = status_row.child(
            Button::<S>::new(format!("{key_prefix}-error-label"), "Error")
                .variant(Variant::Bar)
                .size(Size::Small)
                .tint(p.status(Tone::Red).ink)
                .on_press(move |host: &mut S, _| {
                    if let Some(s) = (hooks.state_mut)(host, &lid) {
                        let fid = s.frame.id.clone();
                        s.shared.stores.feedback.borrow_mut().show_frame_error(&fid);
                        s.reconcile();
                    }
                })
                .build(p, t),
        );
        status_count += 1;
    }
    let lid_blocked = lookup_id.clone();
    if let Some(label) = blocked_label(
        &key_prefix,
        state.blocked_count,
        &state.suppressed_dialogs,
        state.blocked_popover_open,
        move |host: &mut S| {
            if let Some(s) = (hooks.state_mut)(host, &lid_blocked) {
                s.blocked_popover_open = !s.blocked_popover_open;
            }
        },
        p,
        t,
    ) {
        status_row = status_row.child(label);
        status_count += 1;
    }
    let status_el = (status_count > 0).then(|| status_row.key(format!("{key_prefix}-status-{status_count}")));

    // Header actions (`FrameActions`) when enabled or inside `AppNode`
    let compact = state.compact_header();
    let toolbar = if state.show_node_chrome || state.show_frame_actions {
        let live_actions = state.design_live && state.show_node_chrome;
        let fold = live_actions && compact;
        let formats = design_export_formats(state.frame.kind);
        let mut actions = row().key(format!("{key_prefix}-header-actions")).items_center().gap(space::S0_5);
        if live_actions {
            let dev = device_of(vp);
            let spoken = match dev {
                Some(d) => format!("Viewport, {}, {} by {}", d.preset().label, vp.width, vp.height),
                None => format!("Viewport, {} by {}", vp.width, vp.height),
            };
            let visible = if compact {
                String::new()
            } else if let Some(d) = dev {
                d.preset().label.to_owned()
            } else {
                format!("{} × {}", vp.width, vp.height)
            };
            let lid_dev = lookup_id.clone();
            let mut btn = Button::<S>::new(format!("{key_prefix}-device-btn"), visible)
                .aria_label(spoken)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(state.frame.locked == Some(true))
                .expanded(state.device_menu_open)
                .on_press(move |host: &mut S, _| {
                    if let Some(s) = (hooks.state_mut)(host, &lid_dev) {
                        s.device_menu_open = !s.device_menu_open;
                    }
                });
            if compact {
                btn = btn.icon(&lucide::MONITOR_SMARTPHONE).icon_only();
            }
            actions = actions.child(btn.build(p, t));
        }
        if !fold {
            let lid_dark = lookup_id.clone();
            actions = actions.child(
                Button::<S>::new(format!("{key_prefix}-dark-btn"), format!("Show {name} dark"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::MOON)
                    .icon_only()
                    .pressed(dark)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_dark) {
                            let next = if s.dark() { None } else { Some(DesignColorScheme::Dark) };
                            s.frame.color_scheme = next;
                            s.port.on_color_scheme_patch(next);
                            s.reconcile();
                        }
                    })
                    .build(p, t),
            );
            if !formats.is_empty() {
                let lid_dl = lookup_id.clone();
                actions = actions.child(
                    Button::<S>::new(format!("{key_prefix}-download-btn"), format!("Download {name}"))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::DOWNLOAD)
                        .icon_only()
                        .expanded(state.download_menu_open)
                        .on_press(move |host: &mut S, _| {
                            if let Some(s) = (hooks.state_mut)(host, &lid_dl) {
                                s.download_menu_open = !s.download_menu_open;
                                s.more_menu_open = false;
                            }
                        })
                        .build(p, t),
                );
            }
        }
        if live_actions {
            let lid_more = lookup_id.clone();
            actions = actions.child(
                Button::<S>::new(format!("{key_prefix}-more-btn"), format!("More actions for {name}"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::ELLIPSIS)
                    .icon_only()
                    .expanded(state.more_menu_open)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_more) {
                            s.more_menu_open = !s.more_menu_open;
                            s.download_menu_open = false;
                        }
                    })
                    .build(p, t),
            );
        }
        Some(actions)
    } else {
        None
    };

    // Body
    let static_card = state.static_card_text();
    let overlay = state.overlay();
    let body = if let Some(card_text) = static_card {
        app_frame_card(
            &key_prefix,
            &state.frame.title,
            snapshot.as_deref(),
            text(card_text).font(t.strong_plain).color(p.text2),
            p,
        )
    } else if let (Some(ov), None, Some(s_err)) = (&overlay, &shown, &server_err) {
        let card = app_frame_error_card_for::<S, AppFrameState>(
            &lookup_id,
            hooks.state_mut,
            &AppFrameErrorCardProps {
                error: s_err,
                source: state.card_source.as_ref(),
                logs: state.card_logs.as_ref(),
                has_show_page: false,
                has_reload: false,
                has_retry: ov.action.is_some(),
            },
            &state.error_card,
            p,
            t,
        );
        app_frame_card(&key_prefix, &state.frame.title, snapshot.as_deref(), card, p)
    } else if let (Some(ov), None) = (&overlay, &shown) {
        let mut inner =
            col().items_center().gap(space::S2).child(text(ov.text.clone()).font(t.strong_plain).color(p.text2));
        if let Some(act) = ov.action {
            let lid = lookup_id.clone();
            inner = inner.child(
                Button::<S>::new(format!("{key_prefix}-overlay-action"), act.label())
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.trigger_app_action(act);
                        }
                    })
                    .build(p, t),
            );
        }
        app_frame_card(&key_prefix, &state.frame.title, snapshot.as_deref(), inner, p)
    } else {
        let mut container = col().w_full().h_full();
        let iframe_spec = state.iframe();
        let is_loaded = iframe_spec.as_ref().is_some_and(|i| i.loaded);
        if iframe_spec.is_none() || !is_loaded {
            container =
                container.child(app_frame_picture(&key_prefix, &state.frame.title, snapshot.as_deref(), false, p));
        }
        if let Some(iframe) = iframe_spec {
            let mut iframe_el = el()
                .key(format!("app-frame-iframe-{state_frame_id}"))
                .role("document")
                .label(iframe.title.clone())
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(p.background)
                .focusable(!iframe.inert);
            if iframe.inert {
                iframe_el = iframe_el.inert();
            }
            if !iframe.loaded || iframe.hidden_visibility {
                iframe_el = iframe_el.opacity(0.0);
            }
            let pages = &state.shared.stores.live_pages;
            container = container.child(pages.draw::<S>(iframe_el, &state_frame_id, !iframe.inert, p, t));
        }
        if page_card
            && !stuck
            && let Some(err) = &error
        {
            let card = app_frame_error_card_for::<S, AppFrameState>(
                &lookup_id,
                hooks.state_mut,
                &AppFrameErrorCardProps {
                    error: err,
                    source: state.card_source.as_ref(),
                    logs: state.card_logs.as_ref(),
                    has_show_page: true,
                    has_reload: matches!(err, DesignAppFrameError::Load { .. }),
                    has_retry: false,
                },
                &state.error_card,
                p,
                t,
            );
            container =
                container.child(app_frame_card(&key_prefix, &state.frame.title, snapshot.as_deref(), card, p).pin(
                    Some(0.0),
                    Some(0.0),
                    Some(0.0),
                    Some(0.0),
                ));
        }
        if stuck {
            let lid_reload = lookup_id.clone();
            let stuck_content = col()
                .items_center()
                .gap(space::S2)
                .child(text("This page leads outside the app.").font(t.strong_plain).color(p.text2))
                .child(
                    Button::<S>::new(format!("{key_prefix}-stuck-reload"), "Reload")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |host: &mut S, _| {
                            if let Some(s) = (hooks.state_mut)(host, &lid_reload) {
                                s.reload();
                            }
                        })
                        .build(p, t),
                );
            container = container.child(
                app_frame_card(&key_prefix, &state.frame.title, snapshot.as_deref(), stuck_content, p).pin(
                    Some(0.0),
                    Some(0.0),
                    Some(0.0),
                    Some(0.0),
                ),
            );
        }
        container
    };

    let mut content = col().key(format!("{key_prefix}-content")).w_full().h_full().child(body);
    if let Some(guide) = state.frame.guide {
        content = content.child(layout_guide_view(&state_frame_id, guide, state.scale(), p));
    }

    let chrome = canvas_node_chrome(
        format!("{key_prefix}-chrome"),
        &state.frame.title,
        Some(NodeTitleRow::title(title_row.title, title_row.pressable, title_slot)),
        status_el,
        NodeTitleRow::toolbar(title_row.actions, toolbar),
        content,
        state.selected,
        state.busy,
        p,
        t,
    );

    let mut root = col().key(key_prefix.clone()).w_full().h_full().fill(p.window_base);

    // Resize controls for `AppNode` when selected
    if state.show_node_chrome && state.selected {
        let mut resizers = row().key(format!("{key_prefix}-resizers")).gap(space::S1);
        if state.design_live {
            for (name, mode) in [
                ("line-top", AppResizeMode::Top),
                ("line-right", AppResizeMode::Right),
                ("line-bottom", AppResizeMode::Bottom),
                ("line-left", AppResizeMode::Left),
                ("handle-tl", AppResizeMode::Corner),
                ("handle-tr", AppResizeMode::Corner),
                ("handle-bl", AppResizeMode::Corner),
                ("handle-br", AppResizeMode::Corner),
            ] {
                let lid = lookup_id.clone();
                resizers = resizers.child(el().key(format!("{key_prefix}-resize-{name}")).w(8.0).h(8.0).on_press(
                    move |host: &mut S, _: &mut Tx| {
                        if let Some(s) = (hooks.state_mut)(host, &lid) {
                            s.port.on_resize_start(&s.frame.id, mode);
                        }
                    },
                ));
            }
        } else {
            for idx in 0..8 {
                resizers = resizers.child(el().key(format!("{key_prefix}-aspect-resize-{idx}")).w(8.0).h(8.0));
            }
        }
        root = root.child(resizers);
    }

    root = root.child(chrome);

    // Optional breakpoints ruler output
    if state.show_ruler {
        let bp_text = state.page_breakpoints().iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        root = root.child(text(bp_text).key(format!("{key_prefix}-breakpoints")).role("status").label("Breakpoints"));
    }

    // Blocked hosts / dialogs popover
    if state.blocked_popover_open {
        let lid = lookup_id.clone();
        let close = move |host: &mut S| {
            if let Some(s) = (hooks.state_mut)(host, &lid) {
                s.blocked_popover_open = false;
            }
        };
        root = root.child(blocked_popover(&key_prefix, &state.blocked_hosts, &state.suppressed_dialogs, close, p, t));
    }

    // Download menu
    if state.download_menu_open {
        let formats = design_export_formats(state.frame.kind);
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
                            s.port.on_download(&s.frame.id, fmt);
                            s.download_menu_open = false;
                        }
                    })
                    .child(text(lbl).font(t.small).color(p.text)),
            );
        }
        root = root.child(with_shadows(menu_box, p.elevation.popover).pin(Some(44.0), Some(8.0), None, None));
    }

    // More menu (with folded Dark + Download when compact)
    if state.more_menu_open {
        let mut menu_box = col()
            .key(format!("{key_prefix}-more-menu"))
            .role("menu")
            .label(format!("More actions for {name}"))
            .min_w(192.0)
            .padding(space::S1)
            .radius(RADII.menu)
            .fill(p.popover);
        if compact {
            let lid_more_dark = lookup_id.clone();
            menu_box = menu_box
                .child(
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
                                let next = if s.dark() { None } else { Some(DesignColorScheme::Dark) };
                                s.frame.color_scheme = next;
                                s.port.on_color_scheme_patch(next);
                                s.more_menu_open = false;
                                s.reconcile();
                            }
                        })
                        .child(text("Dark").font(t.small).color(p.text)),
                )
                .child(
                    row()
                        .key(format!("{key_prefix}-more-download"))
                        .role("menuitem")
                        .label("Download")
                        .focusable(true)
                        .px(space::S2)
                        .py(space::S1_5)
                        .radius(RADII.control)
                        .hover_fill(p.list_hover)
                        .child(text("Download").font(t.small).color(p.text)),
                );
        }
        root = root.child(with_shadows(menu_box, p.elevation.popover).pin(Some(44.0), Some(8.0), None, None));
    }

    // Active refused-navigation toast
    if let Some(toast) = &state.active_toast {
        let mut toast_el = row()
            .key(format!("{key_prefix}-toast"))
            .role("status")
            .items_center()
            .gap(space::S2)
            .padding(space::S2)
            .radius(RADII.button)
            .fill(p.popover)
            .child(text(toast.message.clone()).font(t.small).color(p.text));
        if let Some(url) = &toast.url {
            let url_clone = url.clone();
            let lid_open = lookup_id;
            toast_el = toast_el.child(
                Button::<S>::new(format!("{key_prefix}-toast-open"), "Open in browser")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |host: &mut S, _| {
                        if let Some(s) = (hooks.state_mut)(host, &lid_open) {
                            s.port.on_open_in_browser(&url_clone);
                        }
                    })
                    .build(p, t),
            );
        }
        root = root.child(with_shadows(toast_el, p.elevation.popover).pin(None, Some(8.0), Some(8.0), None));
    }

    // Live announcements
    if state.design_live {
        root = root.child(live_announcement(format!("{key_prefix}-announcement"), &state.said));
        if state.show_node_chrome {
            root = root.child(live_announcement(format!("{key_prefix}-resize-status"), &state.resize_announcement));
        }
    }

    root
}
