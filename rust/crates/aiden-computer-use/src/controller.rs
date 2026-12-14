//! Generation-owned Computer Use controller (`main/services/computer-use/controller.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use base64::Engine as _;
use regex::Regex;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::access_gate::COMPUTER_USE_SETUP_REASON;
use crate::contract::{
    CUA_DRIVER_ELEMENT_TOKEN_PATTERN, CUA_DRIVER_TYPED_TARGET_TOOLS, CuaDriverError, CuaDriverToolInfo,
    FORM_FILL_UNAVAILABLE_MESSAGE,
};
use crate::driver::{CuaDriverCallOptions, CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use crate::safety::{
    ComputerUseBoundTarget, ComputerUseGrantLedger, ComputerUseGrantPrepared, ComputerUseSafetyError,
    computer_use_needs_approval, normalize_computer_use_args, parse_computer_use_key_chord,
    summarize_computer_use_approval,
};

/// Timeout for action driver calls (30s).
pub const ACTION_TIMEOUT_MS: u64 = 30_000;
/// Timeout for window/app discovery calls (120s).
pub const COMPUTER_USE_DISCOVERY_TIMEOUT_MS: u64 = 120_000;
/// Timeout for capture calls (60s).
pub const CAPTURE_TIMEOUT_MS: u64 = 60_000;
const MAX_DRIVER_TEXT_CHARS: usize = 96_000;
const MAX_IMAGE_BASE64_CHARS: usize = 60 * 1024 * 1024;
const AX_WALK_CEILING: i64 = 2_000;
const AX_WALK_FLOOR: i64 = 500;

static DATA_IMAGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)data:image/[a-z0-9.+-]+;base64,[a-z0-9+/=]+").unwrap_or_else(|e| panic!("valid regex: {e}"))
});
static ENCODED_BLOB_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z0-9+/]{256,}={0,2}").unwrap_or_else(|e| panic!("valid regex: {e}")));
static IDENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,63}$").unwrap_or_else(|e| panic!("valid regex: {e}")));
static BASE64_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]*={0,2}$").unwrap_or_else(|e| panic!("valid regex: {e}")));
static SECURE_TEXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)secure\s*text\s*field").unwrap_or_else(|e| panic!("valid regex: {e}")));
static TOGGLE_ROLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)checkbox|radiobutton").unwrap_or_else(|e| panic!("valid regex: {e}")));

const ACTION_EFFECTS: [&str; 5] = ["confirmed", "partial", "unverifiable", "suspected_noop", "refused"];
const ACTION_ROUTES: [&str; 6] =
    ["accessibility", "synthetic_events", "global_input", "system_api", "dom", "trusted_input"];
const DELIVERY_MODES: [&str; 4] = ["background", "foreground", "not_applicable", "unknown"];
const EVIDENCE_KINDS: [&str; 2] = ["value_readback", "window_change"];
const ESCALATION_TARGETS: [&str; 4] = ["pixel", "foreground", "page", "session"];
const ESCALATION_REASONS: [&str; 5] =
    ["route_unavailable", "delivery_failed", "effect_unconfirmed", "suspected_noop", "permission_required"];
const WINDOW_TARGET_REFUSALS: [&str; 6] = [
    "ambiguous_window_target",
    "window_target_not_found",
    "window_id_not_found",
    "window_owner_pid_mismatch",
    "desktop_coordinate_scope_required",
    "element_bounds_unavailable",
];
const FOCUS_REFUSALS: [&str; 2] = ["window_not_key", "target_focus_unconfirmed"];
const READINESS_REFUSALS: [&str; 3] =
    ["windowserver_connection_invalid", "permission_required", "direct_capture_consent_required"];
const FOREGROUND_REFUSALS: [&str; 2] = ["background_unavailable", "electron_main_process_unavailable"];
const VERIFY_STATUSES: [&str; 3] = ["satisfied", "unsatisfied", "unknown"];
const UNKNOWN_REASONS: [&str; 7] = [
    "invalid_predicate",
    "unsupported_predicate",
    "untrusted_source",
    "multi_match",
    "target_missing",
    "observation_unavailable",
    "stability_unproven",
];

fn ax_walk_budget(maximum_elements: i64) -> i64 {
    (maximum_elements * 5).clamp(AX_WALK_FLOOR, AX_WALK_CEILING)
}

/// Controller lifecycle state (`ComputerUseController::lifecycleState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerLifecycleState {
    /// Never started.
    New,
    /// Host/session starting.
    Starting,
    /// Session ready.
    Ready,
    /// Poisoned after a contract/transport/abort failure; will not restart in this response.
    Poisoned,
    /// Closed permanently.
    Closed,
}

impl ControllerLifecycleState {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Poisoned => "poisoned",
            Self::Closed => "closed",
        }
    }
}

/// Target metadata returned in tool results and approvals (`ComputerUseTargetDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerUseTargetDetails {
    /// Process id.
    pub pid: u64,
    /// Window id.
    pub window_id: u64,
    /// App name.
    pub app: Option<String>,
    /// Window title.
    pub title: Option<String>,
}

impl ComputerUseTargetDetails {
    /// Converts to the TS wire JSON object (`pid`, `windowId`, `app?`, `title?`).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("pid", Value::from(self.pid as f64));
        obj.insert("windowId", Value::from(self.window_id as f64));
        if let Some(app) = &self.app
            && !app.is_empty()
        {
            obj.insert("app", Value::from(app.as_str()));
        }
        if let Some(title) = &self.title
            && !title.is_empty()
        {
            obj.insert("title", Value::from(title.as_str()));
        }
        Value::Object(obj)
    }
}

/// An element as an approval describes it (role + label only, never value).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputerUseApprovalElement {
    /// AX role.
    pub role: Option<String>,
    /// Label.
    pub label: Option<String>,
}

/// Prepared approval descriptor (`ComputerUseApprovalDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerUseApprovalDescriptor {
    /// Always `"computer_use"`.
    pub tool_name: &'static str,
    /// Human-readable summary + target.
    pub summary: String,
    /// Target window metadata.
    pub target: ComputerUseTargetDetails,
    /// One-use prepared grant.
    pub grant: ComputerUseGrantPrepared,
    /// Target element in latest capture.
    pub element: Option<ComputerUseApprovalElement>,
    /// Focused element for `type` / `key`.
    pub focused_element: Option<ComputerUseApprovalElement>,
    /// Whether latest full capture showed a secure text field.
    pub secure_field_in_capture: Option<bool>,
    /// Menu path for `menu`.
    pub menu_path: Option<Vec<String>>,
}

/// Image content block returned by `computer_use`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerUseImage {
    /// Base64 payload.
    pub data: String,
    /// `"image/png"` or `"image/jpeg"`.
    pub mime_type: String,
    /// Decoded pixel width.
    pub width: u32,
    /// Decoded pixel height.
    pub height: u32,
}

/// One content block in a tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContentBlock {
    /// Text JSON block.
    Text {
        /// Text string.
        text: String,
    },
    /// Screenshot image block.
    Image {
        /// Base64 data.
        data: String,
        /// MIME type.
        mime_type: String,
    },
}

/// Structured tool result details (`ComputerUseResultDetails`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComputerUseResultDetails {
    /// Action name.
    pub action: String,
    /// Effective capture mode.
    pub mode: Option<String>,
    /// Requested capture mode.
    pub requested_mode: Option<String>,
    /// Active target metadata.
    pub target: Option<ComputerUseTargetDetails>,
    /// Screenshot width.
    pub width: Option<u32>,
    /// Screenshot height.
    pub height: Option<u32>,
    /// Element count.
    pub element_count: Option<usize>,
    /// Whether vision degraded to accessibility text.
    pub degraded_to_accessibility: Option<bool>,
    /// Driver `effect`.
    pub driver_effect: Option<String>,
    /// Driver `route`.
    pub driver_route: Option<String>,
    /// Driver `delivery.mode`.
    pub delivery_mode: Option<String>,
    /// Driver `delivery.delivered_count`.
    pub delivered_count: Option<u64>,
    /// Evidence kinds.
    pub evidence: Option<Vec<String>>,
    /// Escalation advice `(target, reason)`.
    pub escalation: Option<(String, String)>,
    /// Whether `capture_after` succeeded.
    pub captured_after: Option<bool>,
    /// Whether capture was a `changes_only` diff.
    pub changes_only: Option<bool>,
    /// Aggregate verify status.
    pub verify_status: Option<String>,
}

/// Result returned by [`ComputerUseController::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerUseToolResult {
    /// Content blocks (text JSON + optional image).
    pub content: Vec<ToolContentBlock>,
    /// Structured metadata.
    pub details: ComputerUseResultDetails,
}

impl ComputerUseToolResult {
    /// Parses the primary JSON text payload block.
    pub fn payload_json(&self) -> Option<Value> {
        match self.content.first() {
            Some(ToolContentBlock::Text { text }) => aiden_json::parse(text).ok(),
            _ => None,
        }
    }
}

/// Error returned by [`ComputerUseController`] operations.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ControllerError {
    /// Safety / contract validation / translated refusal error.
    #[error("{0}")]
    Safety(#[from] ComputerUseSafetyError),
    /// Driver transport/startup error.
    #[error("{0}")]
    Driver(#[from] CuaDriverError),
    /// Driver action error (non-poisoning or raw rejection).
    #[error("{message}")]
    DriverAction {
        /// Message.
        message: String,
        /// Optional refusal code.
        code: Option<String>,
    },
}

impl ControllerError {
    /// Machine-readable error code when present.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Safety(e) => Some(e.code.as_str()),
            Self::Driver(e) => Some(e.code.as_str()),
            Self::DriverAction { code, .. } => code.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Bounds {
    fn to_json(self) -> Value {
        let mut obj = Object::new();
        obj.insert("x", Value::from(self.x));
        obj.insert("y", Value::from(self.y));
        obj.insert("width", Value::from(self.width));
        obj.insert("height", Value::from(self.height));
        Value::Object(obj)
    }
}

#[derive(Debug, Clone)]
struct WindowRecord {
    pid: u64,
    window_id: u64,
    app_name: String,
    title: String,
    bounds: Option<Bounds>,
    z_index: f64,
    is_on_screen: bool,
}

#[derive(Debug, Clone)]
struct AppRecord {
    pid: Option<u64>,
    name: Option<String>,
    bundle_id: Option<String>,
    running: Option<bool>,
    active: Option<bool>,
}

/// Captured accessibility element record (`ElementRecord`).
#[derive(Debug, Clone)]
pub struct ElementRecord {
    /// Zero-based index.
    pub index: u64,
    /// Snapshot-bound token (`sXXXXXXXX:N`).
    pub token: Option<String>,
    /// Role.
    pub role: Option<String>,
    /// Label.
    pub label: Option<String>,
    /// Value.
    pub value: Option<String>,
    /// Checked state for checkbox/radio controls.
    pub checked: Option<bool>,
    /// Selected state.
    pub selected: Option<bool>,
    /// Enabled state.
    pub enabled: Option<bool>,
    /// Advertised AX actions.
    pub actions: Option<Vec<String>>,
    frame: Option<Bounds>,
    screenshot_frame: Option<Bounds>,
    parent_index: Option<u64>,
    depth: Option<u64>,
}

#[derive(Debug, Clone)]
struct ActiveTarget {
    window: WindowRecord,
    screenshot_width: Option<u32>,
    screenshot_height: Option<u32>,
    elements: BTreeMap<u64, ElementRecord>,
}

#[derive(Debug, Clone)]
struct WindowFacts {
    pid: u64,
    window_id: u64,
    focused: Option<ComputerUseApprovalElement>,
    secure_field: bool,
}

#[derive(Debug)]
struct ParsedDriverResult {
    text: String,
    image: Option<ComputerUseImage>,
    structured: Option<Object>,
}

#[derive(Debug)]
struct DriverActionOutcome {
    effect: String,
    route: String,
    delivery_mode: Option<String>,
    delivered_count: Option<u64>,
    evidence: Vec<(String, Option<String>)>,
    escalation: Option<(String, String)>,
}

#[derive(Debug)]
struct DriverCall {
    tool: String,
    args: Object,
}

#[derive(Debug)]
struct InternalDriverActionError {
    message: String,
    poisons_session: bool,
    code: Option<String>,
    execution_unknown: bool,
    effect: Option<String>,
    reason: Option<String>,
}

struct ControllerState {
    lifecycle_state: ControllerLifecycleState,
    host: Option<Arc<dyn CuaDriverHostLike>>,
    session: Option<Arc<dyn CuaDriverSessionLike>>,
    close_failed: bool,
    target: Option<ActiveTarget>,
    last_tree_snapshot: Option<(u64, u64, String)>,
    window_facts: Option<WindowFacts>,
}

impl Default for ControllerState {
    fn default() -> Self {
        Self {
            lifecycle_state: ControllerLifecycleState::New,
            host: None,
            session: None,
            close_failed: false,
            target: None,
            last_tree_snapshot: None,
            window_facts: None,
        }
    }
}

/// Generation-owned Computer Use controller (`ComputerUseController`).
pub struct ComputerUseController {
    generation_id: String,
    supports_images: bool,
    host_factory: Arc<dyn CuaDriverHostFactory>,
    revision: Arc<AtomicU64>,
    grants: ComputerUseGrantLedger,
    lifecycle: CancellationToken,
    state: Mutex<ControllerState>,
    startup_lock: AsyncMutex<()>,
    close_lock: AsyncMutex<bool>,
    in_flight: AtomicU64,
    in_flight_done: tokio::sync::Notify,
}

struct InFlightGuard<'a>(&'a ComputerUseController);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.0.in_flight.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.in_flight_done.notify_waiters();
        }
    }
}

impl ComputerUseController {
    /// Creates a new lazy, generation-owned controller.
    #[must_use]
    pub fn new(
        generation_id: impl Into<String>,
        supports_images: bool,
        host_factory: Arc<dyn CuaDriverHostFactory>,
    ) -> Self {
        let generation_id = generation_id.into();
        let revision = Arc::new(AtomicU64::new(0));
        let rev_reader = Arc::clone(&revision);
        let grants =
            ComputerUseGrantLedger::new(generation_id.clone(), Arc::new(move || rev_reader.load(Ordering::SeqCst)));
        Self {
            generation_id,
            supports_images,
            host_factory,
            revision,
            grants,
            lifecycle: CancellationToken::new(),
            state: Mutex::new(ControllerState::default()),
            startup_lock: AsyncMutex::new(()),
            close_lock: AsyncMutex::new(false),
            in_flight: AtomicU64::new(0),
            in_flight_done: tokio::sync::Notify::new(),
        }
    }

    /// Returns this controller's generation id.
    #[must_use]
    pub fn generation_id(&self) -> &str {
        &self.generation_id
    }

    /// Returns current lifecycle state.
    #[must_use]
    pub fn lifecycle_state(&self) -> ControllerLifecycleState {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).lifecycle_state
    }

    /// Returns current target revision counter.
    #[must_use]
    pub fn target_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Prepares an approval descriptor for `args`, returning `Ok(None)` for read-only actions.
    pub async fn approval_for(
        &self,
        args: &Value,
        caller_cancel: Option<CancellationToken>,
    ) -> Result<Option<ComputerUseApprovalDescriptor>, ControllerError> {
        let normalized = normalize_computer_use_args(args)?;
        if !computer_use_needs_approval(&normalized) {
            return Ok(None);
        }
        let signal = self.signal_for(caller_cancel);
        let action = normalized.get("action").and_then(Value::as_str).unwrap_or("");
        let normalized_val = Value::Object(normalized.clone());
        if action == "focus_app" {
            let app = normalized.get("app").and_then(Value::as_str);
            let preview = self.resolve_target(app, None, None, &signal).await?;
            let bound = ComputerUseBoundTarget { pid: preview.pid, window_id: preview.window_id };
            let summary = format!(
                "{} \u{2014} {}",
                summarize_computer_use_approval(&normalized_val)?,
                approval_target_summary(&preview)
            );
            let grant = self.grants.prepare(&normalized_val, Some(bound))?;
            return Ok(Some(ComputerUseApprovalDescriptor {
                tool_name: "computer_use",
                summary,
                target: target_details(&preview),
                grant,
                element: None,
                focused_element: None,
                secure_field_in_capture: None,
                menu_path: None,
            }));
        }
        let (target, catalog, facts) = {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let target = s.target.clone().ok_or_else(|| {
                ComputerUseSafetyError::new(
                    "target_required",
                    "No active window. Capture or focus an app before this action.",
                )
            })?;
            let catalog = s.session.as_ref().map(|sess| sess.tool_catalog());
            let facts = s
                .window_facts
                .as_ref()
                .filter(|f| f.pid == target.window.pid && f.window_id == target.window.window_id)
                .cloned();
            (target, catalog, facts)
        };
        let _ = build_driver_call(&normalized, &target, catalog.as_ref())?;
        let element = acted_element(&normalized, &target);
        let typing = matches!(action, "type" | "key");
        let focused_element = if typing { facts.as_ref().and_then(|f| f.focused.clone()) } else { None };
        let secure_field_in_capture = facts.as_ref().and_then(|f| if f.secure_field { Some(true) } else { None });
        let menu_path = if action == "menu" {
            normalized
                .get("menu_path")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).map(ToOwned::to_owned).collect())
        } else {
            None
        };
        let summary = format!(
            "{} \u{2014} {}",
            summarize_computer_use_approval(&normalized_val)?,
            approval_target_summary(&target.window)
        );
        let grant = self.grants.prepare(&normalized_val, None)?;
        Ok(Some(ComputerUseApprovalDescriptor {
            tool_name: "computer_use",
            summary,
            target: target_details(&target.window),
            grant,
            element,
            focused_element,
            secure_field_in_capture,
            menu_path,
        }))
    }

    /// Issues the one-use authorization for `tool_call_id`.
    pub fn authorize(
        &self,
        tool_call_id: &str,
        args: &Value,
        approval: &ComputerUseApprovalDescriptor,
    ) -> Result<(), ControllerError> {
        self.assert_usable()?;
        self.grants.authorize(tool_call_id, args, &approval.grant)?;
        Ok(())
    }

    /// Executes one Computer Use action (`ComputerUseController::execute`).
    pub async fn execute(
        &self,
        tool_call_id: &str,
        raw_args: &Value,
        caller_cancel: Option<CancellationToken>,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _in_flight_guard = InFlightGuard(self);
        self.assert_usable()?;
        let args = normalize_computer_use_args(raw_args)?;
        let normalized_val = Value::Object(args.clone());
        let consumed = self.grants.consume(tool_call_id, &normalized_val)?;
        let signal = self.signal_for(caller_cancel);
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        let result = match action {
            "capture" => self.capture(&args, &signal).await,
            "wait" => {
                let seconds = args.get("seconds").and_then(Value::as_f64).unwrap_or(1.0);
                wait_for(Duration::from_secs_f64(seconds), &signal).await?;
                let mut payload = Object::new();
                payload.insert("ok", Value::Bool(true));
                payload.insert("action", Value::from("wait"));
                payload.insert("seconds", Value::from(seconds));
                Ok(text_result(
                    payload,
                    ComputerUseResultDetails { action: "wait".to_owned(), ..Default::default() },
                    None,
                ))
            }
            "list_apps" => self.list_apps_result(&signal).await,
            "list_windows" => self.list_windows_result(&signal).await,
            "focus_app" => self.focus_app(&args, &signal, consumed.bound_target).await,
            "verify" => self.verify(&args, &signal).await,
            _ => self.mutate(&args, &signal).await,
        };
        if result.is_err() && signal.is_cancelled() {
            self.poison();
        }
        result
    }

    /// Closes this controller, aborting any running work and tearing down the host.
    pub async fn close(&self) {
        let mut closed = self.close_lock.lock().await;
        if *closed {
            return;
        }
        *closed = true;
        self.lifecycle.cancel();
        let (session, host) = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.lifecycle_state = ControllerLifecycleState::Closed;
            s.target = None;
            self.revision.fetch_add(1, Ordering::SeqCst);
            self.grants.clear();
            (s.session.take(), s.host.take())
        };
        let mut failed = false;
        if let Some(session) = session
            && session.close().await.is_err()
        {
            failed = true;
        }
        if let Some(host) = host
            && host.shutdown().await.is_err()
        {
            failed = true;
        }
        if failed {
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).close_failed = true;
        }
    }

    /// Closes and returns an error if driver teardown failed (`closeAndSettle`).
    pub async fn close_and_settle(&self) -> Result<(), String> {
        self.close().await;
        loop {
            let notified = self.in_flight_done.notified();
            if self.in_flight.load(Ordering::SeqCst) == 0 {
                break;
            }
            notified.await;
        }
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).close_failed {
            return Err("Computer Use teardown failed.".to_owned());
        }
        Ok(())
    }

    /// Fail-closed Form Fill capture (`controller.ts:2013`).
    pub async fn form_fill_capture(
        &self,
        _pid: u64,
        _window_id: u64,
    ) -> Result<(u64, Vec<ElementRecord>, u64), ComputerUseSafetyError> {
        Err(ComputerUseSafetyError::new("form_fill_unavailable", FORM_FILL_UNAVAILABLE_MESSAGE))
    }

    /// Fail-closed Form Fill batch execution (`controller.ts:2025`).
    pub async fn execute_form_fill_batch(&self) -> Result<(), ComputerUseSafetyError> {
        Err(ComputerUseSafetyError::new("form_fill_unavailable", FORM_FILL_UNAVAILABLE_MESSAGE))
    }

    fn assert_usable(&self) -> Result<(), ComputerUseSafetyError> {
        match self.lifecycle_state() {
            ControllerLifecycleState::Closed => {
                Err(ComputerUseSafetyError::new("controller_closed", "Computer Use has closed."))
            }
            ControllerLifecycleState::Poisoned => Err(ComputerUseSafetyError::new(
                "controller_poisoned",
                "Computer Use stopped after an earlier failure and will not restart in this response.",
            )),
            _ => Ok(()),
        }
    }

    fn signal_for(&self, caller: Option<CancellationToken>) -> CancellationToken {
        let combined = self.lifecycle.child_token();
        if let Some(caller) = caller {
            if caller.is_cancelled() {
                combined.cancel();
            } else {
                let child = combined.clone();
                tokio::spawn(async move {
                    caller.cancelled().await;
                    child.cancel();
                });
            }
        }
        combined
    }

    async fn get_session(&self, signal: &CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, ControllerError> {
        self.assert_usable()?;
        if signal.is_cancelled() {
            return Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled.").into());
        }
        {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.lifecycle_state == ControllerLifecycleState::Ready
                && let Some(sess) = &s.session
                && sess.ready()
            {
                return Ok(Arc::clone(sess));
            }
        }
        let _startup_guard = self.startup_lock.lock().await;
        self.assert_usable()?;
        {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.lifecycle_state == ControllerLifecycleState::Ready
                && let Some(sess) = &s.session
                && sess.ready()
            {
                return Ok(Arc::clone(sess));
            }
        }
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.lifecycle_state = ControllerLifecycleState::Starting;
        }
        let host = match self.host_factory.create_host(signal.clone()).await {
            Ok(h) => h,
            Err(err) => {
                self.poison();
                return Err(err.into());
            }
        };
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.host = Some(Arc::clone(&host));
        }
        let session = match host.create_session(signal.clone()).await {
            Ok(sess) => sess,
            Err(err) => {
                self.poison();
                drop(host.shutdown().await);
                return Err(err.into());
            }
        };
        if self.lifecycle_state() == ControllerLifecycleState::Closed || signal.is_cancelled() {
            drop(session.close().await);
            drop(host.shutdown().await);
            return Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled.").into());
        }
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.session = Some(Arc::clone(&session));
            s.lifecycle_state = ControllerLifecycleState::Ready;
        }
        Ok(session)
    }

    async fn call_driver(
        &self,
        name: &str,
        args: Object,
        signal: &CancellationToken,
        timeout_ms: u64,
    ) -> Result<ParsedDriverResult, ControllerError> {
        let session = self.get_session(signal).await?;
        if signal.is_cancelled() {
            self.poison();
            return Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled.").into());
        }
        let raw = match session
            .call_tool(
                name,
                args,
                CuaDriverCallOptions { cancel: Some(signal.clone()), timeout: Some(Duration::from_millis(timeout_ms)) },
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                if err.code != "request_too_large" {
                    self.poison();
                }
                return Err(err.into());
            }
        };
        match parse_driver_result(&raw) {
            Ok(parsed) => Ok(parsed),
            Err(err) => {
                if err.poisons_session {
                    self.poison();
                }
                Err(self.refusal_error(err))
            }
        }
    }

    fn refusal_error(&self, error: InternalDriverActionError) -> ControllerError {
        let detail: String = error.message.chars().take(1_000).collect();
        let code = error.code.as_deref();
        if error.execution_unknown || code == Some("foreground_partial_unknown") {
            self.invalidate_active_target_snapshot();
            let suffix = code.map(|c| format!(" ({c})")).unwrap_or_default();
            return ComputerUseSafetyError::new(
                "execution_unknown",
                format!(
                    "cua-driver could not report whether this action ran{suffix}; it may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. ({detail})"
                ),
            )
            .into();
        }
        if code == Some("stale_element_token") {
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "stale_element",
                format!("The element token from the latest capture is no longer valid. Capture the window again before acting. ({detail})"),
            )
            .into();
        }
        if code == Some("screenshot_context_missing") {
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "snapshot_required",
                format!("cua-driver holds no screenshot of this window from this session. Capture it again with a screenshot before using pixel coordinates. ({detail})"),
            )
            .into();
        }
        if let Some(c) = code
            && WINDOW_TARGET_REFUSALS.contains(&c)
        {
            self.clear_target();
            return ComputerUseSafetyError::new(
                "target_unavailable",
                format!("The captured window no longer resolves to one exact target ({c}). Call list_windows, then capture the intended pid and window_id again. ({detail})"),
            )
            .into();
        }
        if code == Some("write_not_applied") {
            self.invalidate_active_target_snapshot();
            return ComputerUseSafetyError::new(
                "write_not_applied",
                format!("cua-driver read the control back and the value did not change. Capture the window again and choose another route (an element click or the key action) instead of repeating set_value. ({detail})"),
            )
            .into();
        }
        if let Some(c) = code
            && FOCUS_REFUSALS.contains(&c)
        {
            return ComputerUseSafetyError::new(
                "focus_unconfirmed",
                format!("The target did not have keyboard focus, so nothing was sent. Click the element first or capture again. ({detail})"),
            )
            .into();
        }
        let readiness = if let Some(c) = code
            && READINESS_REFUSALS.contains(&c)
        {
            Some(c)
        } else if code == Some("background_unavailable")
            && error.reason.as_deref() == Some("windowserver_connection_invalid")
        {
            Some("windowserver_connection_invalid")
        } else {
            None
        };
        if let Some(r) = readiness {
            return ComputerUseSafetyError::new(
                "permission_required",
                format!("macOS has not granted Aiden Computer Use what this action needs ({r}). {COMPUTER_USE_SETUP_REASON} ({detail})"),
            )
            .into();
        }
        if code == Some("background_unavailable")
            && (error.reason.as_deref() == Some("drag_and_drop_session")
                || error.effect.as_deref().is_some_and(|e| e != "refused"))
        {
            self.invalidate_active_target_snapshot();
            if error.reason.as_deref() == Some("drag_and_drop_session") {
                return ComputerUseSafetyError::new(
                    "drag_released",
                    format!("The background drag started a macOS drag-and-drop session and was released at once, so the drop did not land at the requested point but the window may have changed. Capture the window again and check what changed. Prefer a route that is not a drag (a button, menu, or key action); only if nothing changed and the drag is the only route, retry it with delivery_mode \"foreground\", which visibly fronts the window and needs its own approval. ({detail})"),
                )
                .into();
            }
            let eff = error.effect.as_deref().map(|e| format!(" (effect {e})")).unwrap_or_default();
            return ComputerUseSafetyError::new(
                "execution_unknown",
                format!("cua-driver stopped this background action after some input was already sent{eff}, so it may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. ({detail})"),
            )
            .into();
        }
        if let Some(c) = code
            && FOREGROUND_REFUSALS.contains(&c)
        {
            return ComputerUseSafetyError::new(
                "foreground_required",
                format!("cua-driver cannot deliver this action in the background. Retry it with delivery_mode \"foreground\", which visibly fronts the window and needs its own approval. ({detail})"),
            )
            .into();
        }
        ControllerError::DriverAction { message: error.message, code: error.code }
    }

    fn poison(&self) {
        let session = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(s.lifecycle_state, ControllerLifecycleState::Closed | ControllerLifecycleState::Poisoned) {
                return;
            }
            s.lifecycle_state = ControllerLifecycleState::Poisoned;
            self.grants.clear();
            s.target = None;
            s.last_tree_snapshot = None;
            s.window_facts = None;
            self.revision.fetch_add(1, Ordering::SeqCst);
            s.session.clone()
        };
        if let Some(sess) = session {
            tokio::spawn(async move {
                drop(sess.close().await);
            });
        }
    }

    fn clear_target(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.target = None;
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    fn set_target(&self, window: WindowRecord, elements: Vec<ElementRecord>) -> ActiveTarget {
        self.revision.fetch_add(1, Ordering::SeqCst);
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.window_facts.as_ref().is_some_and(|f| f.pid != window.pid || f.window_id != window.window_id) {
            s.window_facts = None;
        }
        let map = elements.into_iter().map(|el| (el.index, el)).collect();
        let target = ActiveTarget { window, screenshot_width: None, screenshot_height: None, elements: map };
        s.target = Some(target.clone());
        target
    }

    fn invalidate_active_target_snapshot(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(target) = s.target.as_mut() {
            target.elements.clear();
            target.screenshot_width = None;
            target.screenshot_height = None;
            self.revision.fetch_add(1, Ordering::SeqCst);
        }
    }

    async fn load_windows(
        &self,
        signal: &CancellationToken,
        app: Option<&str>,
    ) -> Result<Vec<WindowRecord>, ControllerError> {
        let mut args = Object::new();
        if let Some(app) = app {
            args.insert("app", Value::from(app));
        }
        let res = self.call_driver("list_windows", args, signal, COMPUTER_USE_DISCOVERY_TIMEOUT_MS).await?;
        Ok(normalize_windows(&res))
    }

    async fn load_apps(&self, signal: &CancellationToken) -> Result<Vec<AppRecord>, ControllerError> {
        let res = self.call_driver("list_apps", Object::new(), signal, COMPUTER_USE_DISCOVERY_TIMEOUT_MS).await?;
        Ok(normalize_apps(&res))
    }

    async fn resolve_target(
        &self,
        app: Option<&str>,
        pid: Option<u64>,
        window_id: Option<u64>,
        signal: &CancellationToken,
    ) -> Result<WindowRecord, ControllerError> {
        let exact_window = pid.is_some() && window_id.is_some();
        if !exact_window && app.is_none() {
            return Err(ControllerError::DriverAction {
                message: "Capture requires app or exact pid and window_id. Call list_windows, then capture the intended target.".to_owned(),
                code: None,
            });
        }
        let windows = self.load_windows(signal, if exact_window { None } else { app.map(str::trim) }).await?;
        if let (Some(pid), Some(wid)) = (pid, window_id) {
            return windows.into_iter().find(|w| w.pid == pid && w.window_id == wid).ok_or_else(|| {
                ControllerError::DriverAction {
                    message: "The requested window is no longer available.".to_owned(),
                    code: None,
                }
            });
        }
        let raw_app = app.unwrap_or("");
        let query = raw_app.trim().to_lowercase();
        if let Some(w) = windows.iter().find(|w| w.app_name.trim().to_lowercase() == query) {
            return Ok(w.clone());
        }
        let apps = self.load_apps(signal).await?;
        let exact_pids: BTreeSet<u64> = apps
            .iter()
            .filter(|a| {
                a.running != Some(false)
                    && [a.name.as_deref(), a.bundle_id.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|v| v.trim().to_lowercase() == query)
            })
            .filter_map(|a| a.pid)
            .collect();
        if let Some(w) = windows.iter().find(|w| exact_pids.contains(&w.pid)) {
            return Ok(w.clone());
        }
        let partial_pids: BTreeSet<u64> = apps
            .iter()
            .filter(|a| {
                a.running != Some(false)
                    && [a.name.as_deref(), a.bundle_id.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|v| v.to_lowercase().contains(&query))
            })
            .filter_map(|a| a.pid)
            .collect();
        let mut partial_matches: BTreeMap<(u64, u64), WindowRecord> = BTreeMap::new();
        for w in windows.iter().filter(|w| w.app_name.to_lowercase().contains(&query) || partial_pids.contains(&w.pid))
        {
            partial_matches.entry((w.pid, w.window_id)).or_insert_with(|| w.clone());
        }
        if partial_matches.len() == 1
            && let Some(only) = partial_matches.values().next().cloned()
        {
            return Ok(only);
        }
        let app_json = aiden_json::to_string(&Value::from(raw_app));
        if partial_matches.len() > 1 {
            return Err(ControllerError::DriverAction {
                message: format!(
                    "{app_json} matched multiple windows. Call list_windows, then capture the intended pid and window_id exactly."
                ),
                code: None,
            });
        }
        Err(ControllerError::DriverAction { message: format!("No window matched app {app_json}."), code: None })
    }

    async fn resolve_desktop_window(&self, signal: &CancellationToken) -> Result<WindowRecord, ControllerError> {
        let windows = self.load_windows(signal, None).await?;
        let mut matches: Vec<(u8, WindowRecord)> = windows
            .into_iter()
            .filter(|w| w.is_on_screen)
            .filter_map(|w| desktop_shell_priority(&w).map(|p| (p, w)))
            .collect();
        if matches.is_empty() {
            return Err(ControllerError::DriverAction {
                message: "No exact desktop or OS shell window is available. Capture a specific app window instead."
                    .to_owned(),
                code: None,
            });
        }
        matches.sort_by_key(|(p, _)| *p);
        Ok(matches.remove(0).1)
    }

    async fn capture(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let requested_mode = args.get("mode").and_then(Value::as_str).unwrap_or("som");
        self.clear_target();
        let res = async {
            let app = args.get("app").and_then(Value::as_str);
            let target = if app.is_some_and(|a| matches!(a.trim().to_lowercase().as_str(), "screen" | "desktop")) {
                self.resolve_desktop_window(signal).await?
            } else {
                let pid = args.get("pid").and_then(Value::as_f64).map(|n| n as u64);
                let wid = args.get("window_id").and_then(Value::as_f64).map(|n| n as u64);
                self.resolve_target(app, pid, wid, signal).await?
            };
            let changes_only = args.get("changes_only") == Some(&Value::Bool(true));
            let since = if changes_only {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.last_tree_snapshot
                    .as_ref()
                    .filter(|(p, w, _)| *p == target.pid && *w == target.window_id)
                    .map(|(_, _, id)| id.clone())
            } else {
                None
            };
            let max_elements = args.get("max_elements").and_then(Value::as_f64).map_or(100, |n| n as i64);
            let max_image_dim = args.get("max_image_dimension").and_then(Value::as_f64).map(|n| n as i64);
            let mut result = self
                .capture_window(target, requested_mode, max_elements, signal, max_image_dim, since.as_deref())
                .await?;
            if changes_only && since.is_none() {
                with_capture_note(
                    &mut result,
                    "changes_only: no previous capture of this window in this session to compare against, so this is a full capture.",
                );
            }
            Ok(result)
        }
        .await;
        if res.is_err() {
            self.clear_target();
        }
        res
    }

    async fn capture_window(
        &self,
        window: WindowRecord,
        requested_mode: &str,
        maximum_elements: i64,
        signal: &CancellationToken,
        max_image_dimension: Option<i64>,
        since: Option<&str>,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let _ = self.set_target(window.clone(), Vec::new());
        let degraded = requested_mode == "vision" && !self.supports_images;
        let effective_mode = if degraded || since.is_some() { "ax" } else { requested_mode };
        let include_screenshot = self.supports_images && effective_mode != "ax";
        let mut driver_args = Object::new();
        driver_args.insert("pid", Value::from(window.pid as f64));
        driver_args.insert("window_id", Value::from(window.window_id as f64));
        if effective_mode == "vision" {
            driver_args.insert("include_accessibility_tree", Value::Bool(false));
            driver_args.insert("include_screenshot", Value::Bool(true));
            driver_args.insert("tree_format", Value::from("markdown"));
        } else {
            driver_args.insert("include_screenshot", Value::Bool(include_screenshot));
            driver_args.insert("max_elements", Value::from(ax_walk_budget(maximum_elements)));
            driver_args.insert("tree_format", Value::from("elements"));
            if let Some(since_id) = since {
                driver_args.insert("since", Value::from(since_id));
            }
        }
        if let Some(dim) = max_image_dimension
            && include_screenshot
        {
            driver_args.insert("max_image_dimension", Value::from(dim));
        }

        let result = self.call_driver("get_window_state", driver_args, signal, CAPTURE_TIMEOUT_MS).await?;
        if include_screenshot && result.image.is_none() {
            return Err(ControllerError::DriverAction {
                message: "Window capture returned no screenshot.".to_owned(),
                code: None,
            });
        }
        let snapshot_id = result.structured.as_ref().and_then(|s| safe_string(s.get("snapshot_id"), 128));
        if effective_mode != "vision" {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.last_tree_snapshot = snapshot_id.map(|id| (window.pid, window.window_id, id));
        }
        let since_status = if since.is_some() {
            result.structured.as_ref().and_then(|s| safe_string(s.get("since_status"), 64))
        } else {
            None
        };
        if since.is_some() && matches!(since_status.as_deref(), Some("no_change" | "diff")) {
            return Ok(self.capture_changes_result(
                window,
                requested_mode,
                &result,
                since_status.as_deref() == Some("no_change"),
            ));
        }
        let elements = if effective_mode == "vision" {
            Vec::new()
        } else {
            normalize_elements(&result, maximum_elements as usize)
        };
        let has_secure = elements.iter().any(|el| is_secure_text_role(el.role.as_deref()));
        let mut target = self.set_target(window.clone(), elements.clone());
        let width = result
            .image
            .as_ref()
            .map(|img| img.width)
            .or_else(|| result.structured.as_ref().and_then(|s| safe_u32(s.get("screenshot_width"), 1)));
        let height = result
            .image
            .as_ref()
            .map(|img| img.height)
            .or_else(|| result.structured.as_ref().and_then(|s| safe_u32(s.get("screenshot_height"), 1)));
        target.screenshot_width = result.image.as_ref().map(|i| i.width);
        target.screenshot_height = result.image.as_ref().map(|i| i.height);
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(t) = s.target.as_mut() {
                t.screenshot_width = target.screenshot_width;
                t.screenshot_height = target.screenshot_height;
            }
            if effective_mode != "vision" {
                let prev_focused = s
                    .window_facts
                    .as_ref()
                    .filter(|f| f.pid == target.window.pid && f.window_id == target.window.window_id)
                    .and_then(|f| f.focused.clone());
                s.window_facts = Some(WindowFacts {
                    pid: target.window.pid,
                    window_id: target.window.window_id,
                    focused: prev_focused,
                    secure_field: has_secure,
                });
            }
        }
        let tdetails = target_details(&target.window);
        let total_elements = result
            .structured
            .as_ref()
            .and_then(|s| safe_u64(s.get("total_element_count"), 0).or_else(|| safe_u64(s.get("element_count"), 0)))
            .unwrap_or(elements.len() as u64);
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("capture"));
        payload.insert("mode", Value::from(effective_mode));
        payload.insert("requested_mode", Value::from(requested_mode));
        payload.insert("target", tdetails.to_json());
        if let Some(w) = width {
            payload.insert("width", Value::from(w as i64));
        }
        if let Some(h) = height {
            payload.insert("height", Value::from(h as i64));
        }
        payload.insert("elements", Value::Array(elements.iter().map(public_element).collect()));
        payload.insert("total_elements", Value::from(total_elements as f64));
        if degraded {
            payload.insert("note", Value::from("Vision capture degraded to accessibility text for this model."));
        }
        if let Some(s) = result.structured.as_ref()
            && s.get("degraded") == Some(&Value::Bool(true))
            && let Some(reason) = safe_string(s.get("degraded_reason"), 1_000)
        {
            payload.insert("capture_note", Value::from(reason));
        }
        if since.is_some() {
            let reason = since_status.as_deref().unwrap_or("no since_status");
            payload.insert(
                "note",
                Value::from(format!(
                    "changes_only: cua-driver could not diff against the previous capture ({reason}), so this is a full accessibility capture without a screenshot."
                )),
            );
        }
        Ok(text_result(
            payload,
            ComputerUseResultDetails {
                action: "capture".to_owned(),
                mode: Some(effective_mode.to_owned()),
                requested_mode: Some(requested_mode.to_owned()),
                target: Some(tdetails),
                width,
                height,
                element_count: Some(elements.len()),
                degraded_to_accessibility: Some(degraded),
                ..Default::default()
            },
            if include_screenshot { result.image } else { None },
        ))
    }

    fn capture_changes_result(
        &self,
        window: WindowRecord,
        requested_mode: &str,
        result: &ParsedDriverResult,
        no_change: bool,
    ) -> ComputerUseToolResult {
        let target = self.set_target(window, Vec::new());
        let tdetails = target_details(&target.window);
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("capture"));
        payload.insert("mode", Value::from("ax"));
        payload.insert("requested_mode", Value::from(requested_mode));
        payload.insert("changes_only", Value::Bool(true));
        payload.insert("target", tdetails.to_json());
        if no_change {
            payload.insert("no_change", Value::Bool(true));
            if let Some(focused) = result.structured.as_ref().and_then(|s| safe_string(s.get("focused_element"), 500))
                && !focused.is_empty()
            {
                payload.insert("focused_element", Value::from(focused));
            }
            payload.insert(
                "note",
                Value::from("No visible rows changed since the previous capture, but element numbers may have shifted, so none are current. A changes_only read carries no element numbers; take a full capture before acting by element number or pixel."),
            );
        } else {
            let changes =
                result.structured.as_ref().and_then(|s| safe_string(s.get("tree_diff"), 20_000)).unwrap_or_default();
            payload.insert("changes", Value::from(changes));
            let counts = result.structured.as_ref().and_then(|s| s.get("diff_counts")).and_then(Value::as_object);
            let mut dc = Object::new();
            dc.insert("added", Value::from(counts.and_then(|c| safe_u64(c.get("added"), 0)).unwrap_or(0) as f64));
            dc.insert("changed", Value::from(counts.and_then(|c| safe_u64(c.get("changed"), 0)).unwrap_or(0) as f64));
            dc.insert("removed", Value::from(counts.and_then(|c| safe_u64(c.get("removed"), 0)).unwrap_or(0) as f64));
            payload.insert("diff_counts", Value::Object(dc));
            payload.insert(
                "note",
                Value::from("A changes_only read carries no element numbers; earlier element numbers are no longer valid. Take a full capture before acting by element number or pixel."),
            );
        }
        text_result(
            payload,
            ComputerUseResultDetails {
                action: "capture".to_owned(),
                mode: Some("ax".to_owned()),
                requested_mode: Some(requested_mode.to_owned()),
                target: Some(tdetails),
                element_count: Some(0),
                changes_only: Some(true),
                ..Default::default()
            },
            None,
        )
    }

    async fn list_apps_result(&self, signal: &CancellationToken) -> Result<ComputerUseToolResult, ControllerError> {
        let apps = self.load_apps(signal).await?;
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("list_apps"));
        payload.insert("count", Value::from(apps.len() as f64));
        payload.insert("apps", Value::Array(apps.iter().map(public_app).collect()));
        Ok(text_result(
            payload,
            ComputerUseResultDetails { action: "list_apps".to_owned(), ..Default::default() },
            None,
        ))
    }

    async fn list_windows_result(&self, signal: &CancellationToken) -> Result<ComputerUseToolResult, ControllerError> {
        let windows = self.load_windows(signal, None).await?;
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("list_windows"));
        payload.insert("count", Value::from(windows.len() as f64));
        payload.insert("windows", Value::Array(windows.iter().map(public_window).collect()));
        Ok(text_result(
            payload,
            ComputerUseResultDetails { action: "list_windows".to_owned(), ..Default::default() },
            None,
        ))
    }

    async fn focus_app(
        &self,
        args: &Object,
        signal: &CancellationToken,
        approved: Option<ComputerUseBoundTarget>,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let app = args.get("app").and_then(Value::as_str);
        let resolved = self.resolve_target(app, None, None, signal).await?;
        let Some(bound) = approved else {
            return Err(ComputerUseSafetyError::new(
                "approval_expired",
                "The focus target changed after the approval prompt. Approve the exact window again.",
            )
            .into());
        };
        if resolved.pid != bound.pid || resolved.window_id != bound.window_id {
            return Err(ComputerUseSafetyError::new(
                "approval_expired",
                "The focus target changed after the approval prompt. Approve the exact window again.",
            )
            .into());
        }
        let target = self.set_target(resolved.clone(), Vec::new());
        let mut effect = "targeted_background_window";
        let mut activated: Option<bool> = None;
        if args.get("raise_window") == Some(&Value::Bool(true)) {
            let mut bargs = Object::new();
            bargs.insert("pid", Value::from(target.window.pid as f64));
            bargs.insert("window_id", Value::from(target.window.window_id as f64));
            let res = match self.call_driver("bring_to_front", bargs, signal, ACTION_TIMEOUT_MS).await {
                Ok(r) => r,
                Err(e) => {
                    self.clear_target();
                    return Err(e);
                }
            };
            activated = res.structured.as_ref().and_then(|s| s.get("activated")).and_then(Value::as_bool);
            effect = "brought_to_front";
        }
        self.invalidate_active_target_snapshot();
        let tdetails = target_details(&target.window);
        let mut action_payload = Object::new();
        action_payload.insert("ok", Value::Bool(true));
        action_payload.insert("action", Value::from("focus_app"));
        action_payload.insert("effect", Value::from(effect));
        action_payload.insert("target", tdetails.to_json());
        if let Some(act) = activated {
            action_payload.insert("activated", Value::Bool(act));
        }
        if args.get("capture_after") == Some(&Value::Bool(true)) {
            match self.capture_window(target.window.clone(), "som", 100, signal, None, None).await {
                Ok(mut cap) => {
                    let cap_val = cap.payload_json().unwrap_or(Value::Null);
                    action_payload.insert("capture", cap_val);
                    cap.details.action = "focus_app".to_owned();
                    cap.details.captured_after = Some(true);
                    if let Some(ToolContentBlock::Text { text }) = cap.content.first_mut() {
                        *text = aiden_json::to_string(&Value::Object(action_payload));
                    }
                    return Ok(cap);
                }
                Err(e) => {
                    if signal.is_cancelled() {
                        return Err(e);
                    }
                    action_payload.insert(
                        "capture_warning",
                        Value::from("The focus action completed, but the follow-up capture failed. Do not repeat the action blindly."),
                    );
                    return Ok(text_result(
                        action_payload,
                        ComputerUseResultDetails {
                            action: "focus_app".to_owned(),
                            target: Some(tdetails),
                            ..Default::default()
                        },
                        None,
                    ));
                }
            }
        }
        Ok(text_result(
            action_payload,
            ComputerUseResultDetails { action: "focus_app".to_owned(), target: Some(tdetails), ..Default::default() },
            None,
        ))
    }

    async fn verify(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let target = {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.target.clone().ok_or_else(|| {
                ComputerUseSafetyError::new(
                    "target_required",
                    "No active window. Capture or focus an app before this action.",
                )
            })?
        };
        let session = self.get_session(signal).await?;
        let include_screenshot = args.get("include_screenshot") == Some(&Value::Bool(true)) && self.supports_images;
        let expect_vals: Vec<Value> = args
            .get("expect")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().map(driver_predicate).collect())
            .unwrap_or_default();
        let mut driver_args = Object::new();
        driver_args.insert("pid", Value::from(target.window.pid as f64));
        driver_args.insert("window_id", Value::from(target.window.window_id as f64));
        driver_args.insert("expect", Value::Array(expect_vals));
        if let Some(v) = args.get("stable_samples") {
            driver_args.insert("stable_samples", v.clone());
        }
        if let Some(v) = args.get("timeout_ms") {
            driver_args.insert("timeout_ms", v.clone());
        }
        if include_screenshot {
            driver_args.insert("include_screenshot", Value::Bool(true));
        }
        let catalog = session.tool_catalog();
        assert_schema_accepts(catalog.get("verify_state"), "verify_state", &driver_args)?;
        let result = self.call_driver("verify_state", driver_args, signal, ACTION_TIMEOUT_MS).await?;
        let (verify_status, verify_obj) = match parse_verification(result.structured.as_ref()) {
            Ok(v) => v,
            Err(err) => {
                if err.poisons_session {
                    self.poison();
                }
                return Err(self.refusal_error(err));
            }
        };
        let tdetails = target_details(&target.window);
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("verify"));
        payload.insert("target", tdetails.to_json());
        for (k, v) in verify_obj.iter() {
            payload.insert(k.as_str(), v.clone());
        }
        if args.get("include_screenshot") == Some(&Value::Bool(true)) && !self.supports_images {
            payload.insert("note", Value::from("This model cannot read images, so no screenshot was requested."));
        }
        Ok(text_result(
            payload,
            ComputerUseResultDetails {
                action: "verify".to_owned(),
                target: Some(tdetails),
                verify_status: Some(verify_status),
                ..Default::default()
            },
            if include_screenshot { result.image } else { None },
        ))
    }

    async fn mutate(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let target = {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.target.clone().ok_or_else(|| {
                ComputerUseSafetyError::new(
                    "target_required",
                    "No active window. Capture or focus an app before this action.",
                )
            })?
        };
        let session = self.get_session(signal).await?;
        let catalog = session.tool_catalog();
        let call = build_driver_call(args, &target, Some(&catalog))?;
        let acted = acted_element(args, &target);
        if args.get("delivery_mode").and_then(Value::as_str) == Some("foreground")
            && args.get("bring_to_front") == Some(&Value::Bool(true))
        {
            let mut bargs = Object::new();
            bargs.insert("pid", Value::from(target.window.pid as f64));
            bargs.insert("window_id", Value::from(target.window.window_id as f64));
            let _ = self.call_driver("bring_to_front", bargs, signal, ACTION_TIMEOUT_MS).await?;
        }
        let is_menu = call.tool == "invoke_menu";
        let result = match self.call_driver(&call.tool, call.args, signal, ACTION_TIMEOUT_MS).await {
            Ok(r) => r,
            Err(e) => {
                if is_menu {
                    self.invalidate_active_target_snapshot();
                }
                return Err(e);
            }
        };
        let outcome = match parse_action_result(result.structured.as_ref()) {
            Ok(o) => o,
            Err(err) => {
                if is_menu {
                    self.invalidate_active_target_snapshot();
                }
                if err.poisons_session {
                    self.poison();
                }
                return Err(self.refusal_error(err));
            }
        };
        self.invalidate_active_target_snapshot();
        self.record_focus(args, &target, acted);
        let tdetails = target_details(&target.window);
        let action_name = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut action_payload = Object::new();
        action_payload.insert("ok", Value::Bool(true));
        action_payload.insert("action", Value::from(action_name.as_str()));
        action_payload.insert("target", tdetails.to_json());
        if !result.text.is_empty() {
            let msg: String = result.text.chars().take(8_000).collect();
            action_payload.insert("message", Value::from(msg));
        }
        action_payload.insert("effect", Value::from(outcome.effect.as_str()));
        action_payload.insert("route", Value::from(outcome.route.as_str()));
        if let Some(dm) = &outcome.delivery_mode {
            let mut d = Object::new();
            d.insert("mode", Value::from(dm.as_str()));
            if let Some(cnt) = outcome.delivered_count {
                d.insert("delivered_count", Value::from(cnt as f64));
            }
            action_payload.insert("delivery", Value::Object(d));
        }
        if !outcome.evidence.is_empty() {
            let evs: Vec<Value> = outcome
                .evidence
                .iter()
                .map(|(k, d)| {
                    let mut o = Object::new();
                    o.insert("kind", Value::from(k.as_str()));
                    if let Some(det) = d {
                        o.insert("detail", Value::from(det.as_str()));
                    }
                    Value::Object(o)
                })
                .collect();
            action_payload.insert("evidence", Value::Array(evs));
        }
        if let Some((et, er)) = &outcome.escalation {
            let mut esc = Object::new();
            esc.insert("target", Value::from(et.as_str()));
            esc.insert("reason", Value::from(er.as_str()));
            action_payload.insert("escalation", Value::Object(esc));
        }
        if let Some(dm) = args.get("delivery_mode").and_then(Value::as_str) {
            action_payload.insert("delivery_mode", Value::from(dm));
        }

        let base_details = ComputerUseResultDetails {
            action: action_name.clone(),
            target: Some(tdetails.clone()),
            driver_effect: Some(outcome.effect.clone()),
            driver_route: Some(outcome.route.clone()),
            delivery_mode: outcome.delivery_mode.clone(),
            delivered_count: outcome.delivered_count,
            evidence: if outcome.evidence.is_empty() {
                None
            } else {
                Some(outcome.evidence.iter().map(|(k, _)| k.clone()).collect())
            },
            escalation: outcome.escalation.clone(),
            ..Default::default()
        };

        if args.get("capture_after") == Some(&Value::Bool(true)) {
            match self.capture_window(target.window.clone(), "som", 100, signal, None, None).await {
                Ok(mut cap) => {
                    let cap_val = cap.payload_json().unwrap_or(Value::Null);
                    action_payload.insert("capture", cap_val);
                    if let Some(ToolContentBlock::Text { text }) = cap.content.first_mut() {
                        *text = aiden_json::to_string(&Value::Object(action_payload));
                    }
                    cap.details.action = action_name;
                    cap.details.driver_effect = base_details.driver_effect;
                    cap.details.driver_route = base_details.driver_route;
                    cap.details.delivery_mode = base_details.delivery_mode;
                    cap.details.delivered_count = base_details.delivered_count;
                    cap.details.evidence = base_details.evidence;
                    cap.details.escalation = base_details.escalation;
                    cap.details.captured_after = Some(true);
                    return Ok(cap);
                }
                Err(e) => {
                    if signal.is_cancelled() {
                        return Err(e);
                    }
                    action_payload.insert(
                        "capture_warning",
                        Value::from(
                            "The action completed, but the follow-up capture failed. Do not repeat the action blindly.",
                        ),
                    );
                    return Ok(text_result(action_payload, base_details, None));
                }
            }
        }
        Ok(text_result(action_payload, base_details, None))
    }

    fn record_focus(&self, args: &Object, target: &ActiveTarget, acted: Option<ComputerUseApprovalElement>) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut facts = s
            .window_facts
            .as_ref()
            .filter(|f| f.pid == target.window.pid && f.window_id == target.window.window_id)
            .cloned()
            .unwrap_or(WindowFacts {
                pid: target.window.pid,
                window_id: target.window.window_id,
                focused: None,
                secure_field: false,
            });
        match args.get("action").and_then(Value::as_str).unwrap_or("") {
            "click" | "double_click" | "right_click" | "middle_click" | "set_value" => {
                facts.focused = acted;
            }
            "key" => {
                let keys = args.get("keys").and_then(Value::as_str).unwrap_or("");
                if keys.chars().count() != 1 {
                    facts.focused = None;
                }
            }
            "type" | "scroll" => {}
            _ => facts.focused = None,
        }
        s.window_facts = Some(facts);
    }
}

/// Authorizes an action in a chat that already holds Computer Use access
/// (`authorizeAllowedComputerUseAction` in `access-gate.ts`).
pub async fn authorize_allowed_computer_use_action(
    controller: &ComputerUseController,
    tool_call_id: &str,
    args: &Value,
    cancel: Option<CancellationToken>,
) -> Result<(), ControllerError> {
    if let Some(descriptor) = controller.approval_for(args, cancel).await? {
        controller.authorize(tool_call_id, args, &descriptor)?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Pure helpers
// -----------------------------------------------------------------------------

fn safe_string(value: Option<&Value>, maximum: usize) -> Option<String> {
    let s = value?.as_str()?;
    Some(s.replace('\0', "").chars().take(maximum).collect())
}

fn safe_number(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    n.is_finite().then_some(n)
}

fn safe_u64(value: Option<&Value>, min: u64) -> Option<u64> {
    let n = value?.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 || n < min as f64 || n > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(n as u64)
}

fn safe_u32(value: Option<&Value>, min: u32) -> Option<u32> {
    let v = safe_u64(value, u64::from(min))?;
    u32::try_from(v).ok()
}

fn parse_bounds(value: Option<&Value>) -> Option<Bounds> {
    let obj = value?.as_object()?;
    let x = safe_number(obj.get("x"))?;
    let y = safe_number(obj.get("y"))?;
    let width = safe_number(obj.get("width").or_else(|| obj.get("w")))?;
    let height = safe_number(obj.get("height").or_else(|| obj.get("h")))?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Bounds { x, y, width, height })
}

fn desktop_shell_priority(window: &WindowRecord) -> Option<u8> {
    let app = window.app_name.trim().to_lowercase();
    let title = window.title.trim().to_lowercase();
    if app == "finder" && (title == "desktop" || title.is_empty()) {
        return Some(0);
    }
    if matches!(app.as_str(), "progman" | "workerw" | "program manager") {
        return Some(0);
    }
    if matches!(app.as_str(), "explorer" | "explorer.exe")
        && matches!(title.as_str(), "desktop" | "program manager" | "taskbar" | "shell_traywnd" | "")
    {
        return Some(if title == "taskbar" || title == "shell_traywnd" { 1 } else { 0 });
    }
    if matches!(app.as_str(), "gnome-shell" | "plasmashell" | "xfdesktop") && (title == "desktop" || title.is_empty()) {
        return Some(0);
    }
    if app == "dock" && (title == "dock" || title.is_empty()) {
        return Some(1);
    }
    None
}

fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[0..8] != SIG {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2;
    while offset + 9 < bytes.len() {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        let marker = bytes[offset + 1];
        offset += 2;
        if marker == 0xd8 || marker == 0xd9 {
            continue;
        }
        if marker == 0xda || offset + 2 > bytes.len() {
            break;
        }
        let length = usize::from(u16::from_be_bytes([bytes[offset], bytes[offset + 1]]));
        if length < 2 || offset + length > bytes.len() {
            break;
        }
        if matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf) {
            let height = u32::from(u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]));
            return (width > 0 && height > 0).then_some((width, height));
        }
        offset += length;
    }
    None
}

fn parse_driver_image(data: &str, mime_type: &str) -> Result<ComputerUseImage, InternalDriverActionError> {
    if data.is_empty()
        || data.len() > MAX_IMAGE_BASE64_CHARS
        || data.starts_with("data:")
        || !data.len().is_multiple_of(4)
        || !BASE64_RE.is_match(data)
    {
        return Err(InternalDriverActionError {
            message: "Computer Use returned an invalid screenshot.".to_owned(),
            poisons_session: true,
            code: None,
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    }
    if mime_type != "image/png" && mime_type != "image/jpeg" {
        return Err(InternalDriverActionError {
            message: "Computer Use returned an unsupported screenshot type.".to_owned(),
            poisons_session: true,
            code: None,
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| InternalDriverActionError {
        message: "Computer Use returned an invalid screenshot.".to_owned(),
        poisons_session: true,
        code: None,
        execution_unknown: false,
        effect: None,
        reason: None,
    })?;
    let dims = if mime_type == "image/png" { parse_png_dimensions(&bytes) } else { parse_jpeg_dimensions(&bytes) };
    let Some((width, height)) = dims.filter(|(w, h)| *w >= 8 && *h >= 8) else {
        return Err(InternalDriverActionError {
            message: "Computer Use returned an unusable screenshot.".to_owned(),
            poisons_session: true,
            code: None,
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    };
    Ok(ComputerUseImage { data: data.to_owned(), mime_type: mime_type.to_owned(), width, height })
}

fn identifier(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    IDENT_RE.is_match(s).then(|| s.to_owned())
}

fn refusal_code(structured: Option<&Object>) -> Option<String> {
    let s = structured?;
    identifier(
        s.get("code")
            .or_else(|| s.get("refusal").and_then(Value::as_object).and_then(|r| r.get("code")))
            .or_else(|| s.get("error").and_then(Value::as_object).and_then(|e| e.get("code"))),
    )
}

fn parse_driver_result(raw: &Value) -> Result<ParsedDriverResult, InternalDriverActionError> {
    let malformed = || InternalDriverActionError {
        message: "Computer Use returned a malformed tool result.".to_owned(),
        poisons_session: true,
        code: None,
        execution_unknown: false,
        effect: None,
        reason: None,
    };
    let obj = raw.as_object().ok_or_else(malformed)?;
    let content = obj.get("content").and_then(Value::as_array).ok_or_else(malformed)?;
    let mut text_parts = Vec::new();
    let mut image: Option<ComputerUseImage> = None;
    for part in content {
        let p = part.as_object().ok_or_else(malformed)?;
        match p.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = p.get("text").and_then(Value::as_str).ok_or_else(malformed)?;
                text_parts.push(text.to_owned());
            }
            Some("image") => {
                if image.is_some() {
                    return Err(InternalDriverActionError {
                        message: "Computer Use returned multiple screenshots.".to_owned(),
                        poisons_session: true,
                        code: None,
                        execution_unknown: false,
                        effect: None,
                        reason: None,
                    });
                }
                let data = p.get("data").and_then(Value::as_str).ok_or_else(malformed)?;
                let mime = p.get("mimeType").and_then(Value::as_str).ok_or_else(malformed)?;
                image = Some(parse_driver_image(data, mime)?);
            }
            _ => {
                return Err(InternalDriverActionError {
                    message: "Computer Use returned unsupported result content.".to_owned(),
                    poisons_session: true,
                    code: None,
                    execution_unknown: false,
                    effect: None,
                    reason: None,
                });
            }
        }
    }
    let joined = text_parts.join("\n").replace('\0', "");
    let stripped_img = DATA_IMAGE_RE.replace_all(&joined, "[screenshot omitted]");
    let stripped_blob = ENCODED_BLOB_RE.replace_all(&stripped_img, "[encoded data omitted]");
    let text: String = stripped_blob.chars().take(MAX_DRIVER_TEXT_CHARS).collect();
    let structured = obj.get("structuredContent").and_then(Value::as_object).cloned();
    if obj.get("isError") == Some(&Value::Bool(true)) {
        let trimmed = text.trim();
        let message = if trimmed.is_empty() {
            "cua-driver rejected the action.".to_owned()
        } else {
            let short: String = trimmed.chars().take(2_000).collect();
            format!("cua-driver rejected the action: {short}")
        };
        let effect = structured.as_ref().and_then(|s| identifier(s.get("effect")));
        let reason = structured.as_ref().and_then(|s| identifier(s.get("reason")));
        let exec_unknown =
            structured.as_ref().and_then(|s| s.get("execution_state")).and_then(Value::as_str) == Some("unknown");
        return Err(InternalDriverActionError {
            message,
            poisons_session: false,
            code: refusal_code(structured.as_ref()),
            execution_unknown: exec_unknown,
            effect,
            reason,
        });
    }
    Ok(ParsedDriverResult { text, image, structured })
}

fn enum_str<'a>(value: Option<&'a Value>, allowed: &[&str]) -> Option<&'a str> {
    let s = value?.as_str()?;
    allowed.contains(&s).then_some(s)
}

fn parse_action_result(structured: Option<&Object>) -> Result<DriverActionOutcome, InternalDriverActionError> {
    let Some(s) = structured else {
        return Err(InternalDriverActionError {
            message: "Computer Use returned an action result outside the pinned contract.".to_owned(),
            poisons_session: true,
            code: None,
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    };
    let (Some(effect), Some(route)) =
        (enum_str(s.get("effect"), &ACTION_EFFECTS), enum_str(s.get("route"), &ACTION_ROUTES))
    else {
        return Err(InternalDriverActionError {
            message: "Computer Use returned an action result outside the pinned contract.".to_owned(),
            poisons_session: true,
            code: None,
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    };
    if effect == "refused" {
        let hint = s.get("error").and_then(Value::as_object).and_then(|e| safe_string(e.get("hint"), 1_000));
        let msg = match hint {
            Some(h) if !h.is_empty() => format!("cua-driver refused the action: {h}"),
            _ => "cua-driver refused the action.".to_owned(),
        };
        return Err(InternalDriverActionError {
            message: msg,
            poisons_session: false,
            code: refusal_code(Some(s)),
            execution_unknown: false,
            effect: None,
            reason: None,
        });
    }
    let delivery = s.get("delivery").and_then(Value::as_object);
    let delivery_mode = delivery.and_then(|d| enum_str(d.get("mode"), &DELIVERY_MODES)).map(ToOwned::to_owned);
    let delivered_count = delivery.and_then(|d| safe_u64(d.get("delivered_count"), 0));
    let mut evidence = Vec::new();
    if let Some(arr) = s.get("evidence").and_then(Value::as_array) {
        for item in arr.iter().take(16) {
            if let Some(o) = item.as_object()
                && let Some(kind) = enum_str(o.get("kind"), &EVIDENCE_KINDS)
            {
                let det = safe_string(o.get("detail"), 1_000);
                evidence.push((kind.to_owned(), det));
            }
        }
    }
    let escalation = s.get("escalation").and_then(Value::as_object).and_then(|e| {
        let t = enum_str(e.get("target"), &ESCALATION_TARGETS)?;
        let r = enum_str(e.get("reason"), &ESCALATION_REASONS)?;
        Some((t.to_owned(), r.to_owned()))
    });
    Ok(DriverActionOutcome {
        effect: effect.to_owned(),
        route: route.to_owned(),
        delivery_mode,
        delivered_count,
        evidence,
        escalation,
    })
}

fn normalize_windows(result: &ParsedDriverResult) -> Vec<WindowRecord> {
    let Some(raw) = result.structured.as_ref().and_then(|s| s.get("windows")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for val in raw.iter().take(2_000) {
        let Some(w) = val.as_object() else {
            continue;
        };
        let Some(pid) = safe_u64(w.get("pid"), 1) else {
            continue;
        };
        let Some(window_id) = safe_u64(w.get("window_id").or_else(|| w.get("windowId")), 1) else {
            continue;
        };
        let is_on_screen = w
            .get("is_on_screen")
            .and_then(Value::as_bool)
            .or_else(|| w.get("on_screen").and_then(Value::as_bool))
            .unwrap_or_else(|| w.get("off_screen") != Some(&Value::Bool(true)));
        windows.push(WindowRecord {
            pid,
            window_id,
            app_name: safe_string(w.get("app_name").or_else(|| w.get("appName")), 512).unwrap_or_default(),
            title: safe_string(w.get("title"), 1_000).unwrap_or_default(),
            bounds: parse_bounds(w.get("bounds")),
            z_index: safe_number(w.get("z_index").or_else(|| w.get("zIndex"))).unwrap_or(0.0),
            is_on_screen,
        });
    }
    windows.sort_by(|left, right| {
        right.is_on_screen.cmp(&left.is_on_screen).then_with(|| right.z_index.total_cmp(&left.z_index))
    });
    windows
}

fn normalize_apps(result: &ParsedDriverResult) -> Vec<AppRecord> {
    let Some(raw) = result.structured.as_ref().and_then(|s| s.get("apps")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for val in raw.iter().take(2_000) {
        let Some(a) = val.as_object() else {
            continue;
        };
        let rec = AppRecord {
            pid: safe_u64(a.get("pid"), 1),
            name: safe_string(a.get("name").or_else(|| a.get("app_name")).or_else(|| a.get("display_name")), 512),
            bundle_id: safe_string(a.get("bundle_id").or_else(|| a.get("bundleId")), 512),
            running: a.get("running").and_then(Value::as_bool),
            active: a.get("active").and_then(Value::as_bool),
        };
        if rec.pid.is_some() || rec.name.is_some() || rec.bundle_id.is_some() {
            apps.push(rec);
        }
    }
    apps
}

fn is_secure_text_role(role: Option<&str>) -> bool {
    let Some(r) = role else {
        return false;
    };
    let stripped = r.strip_prefix("AX").unwrap_or(r);
    SECURE_TEXT_RE.is_match(stripped)
}

fn element_at(target: &ActiveTarget, coord: [f64; 2]) -> Option<&ElementRecord> {
    let [x, y] = coord;
    let mut best: Option<&ElementRecord> = None;
    let mut best_area = f64::INFINITY;
    for el in target.elements.values() {
        let Some(frame) = el.screenshot_frame else {
            continue;
        };
        if x < frame.x || y < frame.y || x >= frame.x + frame.width || y >= frame.y + frame.height {
            continue;
        }
        let area = frame.width * frame.height;
        if area < best_area {
            best = Some(el);
            best_area = area;
        }
    }
    best
}

fn acted_element(args: &Object, target: &ActiveTarget) -> Option<ComputerUseApprovalElement> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    let rec = if action == "drag" {
        if let Some(idx) = args.get("from_element").and_then(Value::as_f64).map(|n| n as u64) {
            target.elements.get(&idx)
        } else if let Some(coord) = read_coord(args.get("from_coordinate")) {
            element_at(target, coord)
        } else {
            None
        }
    } else if let Some(idx) = args.get("element").and_then(Value::as_f64).map(|n| n as u64) {
        target.elements.get(&idx)
    } else if let Some(coord) = read_coord(args.get("coordinate")) {
        element_at(target, coord)
    } else {
        None
    }?;
    if rec.role.is_none() && rec.label.is_none() {
        return None;
    }
    Some(ComputerUseApprovalElement { role: rec.role.clone(), label: rec.label.clone() })
}

fn normalize_elements(result: &ParsedDriverResult, maximum: usize) -> Vec<ElementRecord> {
    let Some(raw) = result.structured.as_ref().and_then(|s| s.get("elements")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for val in raw.iter().take(maximum) {
        let Some(el) = val.as_object() else {
            continue;
        };
        let Some(index) = safe_u64(el.get("element_index").or_else(|| el.get("index")), 0) else {
            continue;
        };
        let role = safe_string(el.get("role"), 256);
        let selected = el.get("selected").and_then(Value::as_bool);
        let toggle = role.as_deref().is_some_and(|r| TOGGLE_ROLE_RE.is_match(r));
        let token = safe_string(el.get("element_token"), 512).filter(|t| CUA_DRIVER_ELEMENT_TOKEN_PATTERN.is_match(t));
        let actions = el
            .get("actions")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|a| safe_string(Some(a), 128)).take(32).collect::<Vec<_>>());
        out.push(ElementRecord {
            index,
            token,
            role,
            label: safe_string(el.get("label"), 1_000),
            value: safe_string(el.get("value"), 1_000),
            checked: if toggle { selected } else { None },
            selected,
            enabled: el.get("enabled").and_then(Value::as_bool),
            actions,
            frame: parse_bounds(el.get("frame")),
            screenshot_frame: parse_bounds(el.get("screenshot_frame")),
            parent_index: safe_u64(el.get("parent_index"), 0),
            depth: safe_u64(el.get("depth"), 0),
        });
    }
    out
}

fn public_window(w: &WindowRecord) -> Value {
    let mut obj = Object::new();
    obj.insert("pid", Value::from(w.pid as f64));
    obj.insert("window_id", Value::from(w.window_id as f64));
    obj.insert("app_name", Value::from(w.app_name.as_str()));
    obj.insert("title", Value::from(w.title.as_str()));
    if let Some(bounds) = w.bounds {
        obj.insert("bounds", bounds.to_json());
    }
    obj.insert("z_index", Value::from(w.z_index));
    obj.insert("is_on_screen", Value::Bool(w.is_on_screen));
    Value::Object(obj)
}

fn public_app(a: &AppRecord) -> Value {
    let mut obj = Object::new();
    if let Some(pid) = a.pid {
        obj.insert("pid", Value::from(pid as f64));
    }
    if let Some(name) = &a.name
        && !name.is_empty()
    {
        obj.insert("name", Value::from(name.as_str()));
    }
    if let Some(bid) = &a.bundle_id
        && !bid.is_empty()
    {
        obj.insert("bundle_id", Value::from(bid.as_str()));
    }
    if let Some(r) = a.running {
        obj.insert("running", Value::Bool(r));
    }
    if let Some(act) = a.active {
        obj.insert("active", Value::Bool(act));
    }
    Value::Object(obj)
}

fn public_element(el: &ElementRecord) -> Value {
    let mut obj = Object::new();
    obj.insert("element_index", Value::from(el.index as f64));
    if let Some(role) = &el.role
        && !role.is_empty()
    {
        obj.insert("role", Value::from(role.as_str()));
    }
    if let Some(label) = &el.label
        && !label.is_empty()
    {
        obj.insert("label", Value::from(label.as_str()));
    }
    if let Some(value) = &el.value
        && !value.is_empty()
    {
        obj.insert("value", Value::from(value.as_str()));
    }
    if let Some(selected) = el.selected {
        obj.insert("selected", Value::Bool(selected));
    }
    if el.enabled == Some(false) {
        obj.insert("enabled", Value::Bool(false));
    }
    if let Some(actions) = &el.actions
        && !actions.is_empty()
    {
        obj.insert("actions", Value::Array(actions.iter().map(|s| Value::from(s.as_str())).collect()));
    }
    if let Some(frame) = el.frame {
        obj.insert("frame", frame.to_json());
    }
    if let Some(p) = el.parent_index {
        obj.insert("parent_index", Value::from(p as f64));
    }
    if let Some(d) = el.depth {
        obj.insert("depth", Value::from(d as f64));
    }
    Value::Object(obj)
}

fn target_details(w: &WindowRecord) -> ComputerUseTargetDetails {
    ComputerUseTargetDetails {
        pid: w.pid,
        window_id: w.window_id,
        app: (!w.app_name.is_empty()).then(|| w.app_name.clone()),
        title: (!w.title.is_empty()).then(|| w.title.clone()),
    }
}

fn approval_target_summary(w: &WindowRecord) -> String {
    let app = if w.app_name.is_empty() { "Unknown app" } else { w.app_name.as_str() };
    let app_json = aiden_json::to_string(&Value::from(app));
    let title = if w.title.is_empty() {
        String::new()
    } else {
        format!(", title {}", aiden_json::to_string(&Value::from(w.title.as_str())))
    };
    format!("{app_json}{title}, pid {}, window {}", w.pid, w.window_id)
}

fn text_result(
    payload: Object,
    details: ComputerUseResultDetails,
    image: Option<ComputerUseImage>,
) -> ComputerUseToolResult {
    let mut content = vec![ToolContentBlock::Text { text: aiden_json::to_string(&Value::Object(payload)) }];
    if let Some(img) = image {
        content.push(ToolContentBlock::Image { data: img.data, mime_type: img.mime_type });
    }
    ComputerUseToolResult { content, details }
}

fn with_capture_note(result: &mut ComputerUseToolResult, note: &str) {
    if let Some(ToolContentBlock::Text { text }) = result.content.first_mut()
        && let Ok(Value::Object(mut obj)) = aiden_json::parse(text)
    {
        obj.insert("note", Value::from(note));
        *text = aiden_json::to_string(&Value::Object(obj));
    }
}

async fn wait_for(duration: Duration, signal: &CancellationToken) -> Result<(), ComputerUseSafetyError> {
    if signal.is_cancelled() {
        return Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled."));
    }
    tokio::select! {
        _ = signal.cancelled() => Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled.")),
        _ = tokio::time::sleep(duration) => Ok(()),
    }
}

fn driver_predicate(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    if let Some(win) = obj.get("window") {
        let mut out = Object::new();
        out.insert("window", win.clone());
        return Value::Object(out);
    }
    let mut selector = Object::new();
    let mut el_out = Object::new();
    if let Some(el) = obj.get("element").and_then(Value::as_object) {
        if let Some(role) = el.get("role") {
            selector.insert("role", role.clone());
        }
        if let Some(label) = el.get("label_contains") {
            selector.insert("label_contains", label.clone());
        }
        el_out.insert("selector", Value::Object(selector));
        el_out.insert("exists", Value::Bool(true));
        for (k, v) in el.iter() {
            if k != "role" && k != "label_contains" {
                el_out.insert(k.as_str(), v.clone());
            }
        }
    }
    let mut out = Object::new();
    out.insert("element", Value::Object(el_out));
    Value::Object(out)
}

fn parse_verification(structured: Option<&Object>) -> Result<(String, Object), InternalDriverActionError> {
    let bad = || InternalDriverActionError {
        message: "Computer Use returned a verification result outside the pinned contract.".to_owned(),
        poisons_session: true,
        code: None,
        execution_unknown: false,
        effect: None,
        reason: None,
    };
    let s = structured.ok_or_else(bad)?;
    let status = enum_str(s.get("status"), &VERIFY_STATUSES).ok_or_else(bad)?;
    let preds_raw = s.get("predicates").and_then(Value::as_array).ok_or_else(bad)?;
    let mut out = Object::new();
    out.insert("status", Value::from(status));
    out.insert("stable", Value::Bool(s.get("stable") == Some(&Value::Bool(true))));
    if let Some(samples) = safe_u64(s.get("samples"), 0) {
        out.insert("samples", Value::from(samples as f64));
    }
    if let Some(elapsed) = safe_u64(s.get("elapsed_ms"), 0) {
        out.insert("elapsed_ms", Value::from(elapsed as f64));
    }
    let mut preds = Vec::new();
    for item in preds_raw.iter().take(8) {
        let Some(p) = item.as_object() else {
            continue;
        };
        let Some(idx) = safe_u64(p.get("index"), 0) else {
            continue;
        };
        let Some(ps) = enum_str(p.get("status"), &VERIFY_STATUSES) else {
            continue;
        };
        let mut po = Object::new();
        po.insert("index", Value::from(idx as f64));
        po.insert("status", Value::from(ps));
        if let Some(reason) = enum_str(p.get("unknown_reason"), &UNKNOWN_REASONS) {
            po.insert("unknown_reason", Value::from(reason));
        }
        if let Some(obs) = safe_string(p.get("observed_json"), 1_000)
            && !obs.is_empty()
        {
            po.insert("observed", Value::from(obs));
        }
        preds.push(Value::Object(po));
    }
    out.insert("predicates", Value::Array(preds));
    Ok((status.to_owned(), out))
}

fn assert_schema_accepts(
    tool: Option<&CuaDriverToolInfo>,
    name: &str,
    args: &Object,
) -> Result<(), ComputerUseSafetyError> {
    let props = tool
        .and_then(|t| t.input_schema.as_ref())
        .and_then(Value::as_object)
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object);
    for (key, _) in args.iter() {
        if props.is_none_or(|p| !p.contains_key(key.as_str())) {
            return Err(ComputerUseSafetyError::new(
                "unsupported_arguments",
                format!("The pinned cua-driver {name} schema does not accept {key}."),
            ));
        }
    }
    Ok(())
}

fn read_coord(value: Option<&Value>) -> Option<[f64; 2]> {
    let arr = value?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?])
}

fn require_captured_element(target: &ActiveTarget, index: u64) -> Result<&ElementRecord, ComputerUseSafetyError> {
    target.elements.get(&index).ok_or_else(|| {
        ComputerUseSafetyError::new(
            "stale_element",
            format!("Element {index} is not present in the latest capture. Capture again before acting."),
        )
    })
}

fn element_args(
    catalog: Option<&BTreeMap<String, CuaDriverToolInfo>>,
    tool: &str,
    target: &ActiveTarget,
    index: u64,
) -> Result<Object, ComputerUseSafetyError> {
    let element = require_captured_element(target, index)?;
    if let Some(cat) = catalog
        && !cat.get(tool).is_some_and(|t| t.capabilities.contains("accessibility.element_tokens"))
    {
        return Err(ComputerUseSafetyError::new(
            "element_unsupported",
            format!("The pinned cua-driver {tool} tool does not accept element tokens. Use pixel coordinates instead."),
        ));
    }
    let Some(token) = &element.token else {
        return Err(ComputerUseSafetyError::new(
            "stale_element",
            format!(
                "Element {index} has no element token in the latest capture. Capture the window again before acting on it."
            ),
        ));
    };
    let mut out = Object::new();
    out.insert("element_token", Value::from(token.as_str()));
    Ok(out)
}

fn point_args(target: &ActiveTarget, coord: [f64; 2]) -> Result<(f64, f64), ComputerUseSafetyError> {
    let (Some(w), Some(h)) = (target.screenshot_width, target.screenshot_height) else {
        return Err(ComputerUseSafetyError::new(
            "snapshot_required",
            "Pixel coordinates require a fresh screenshot of this exact window.",
        ));
    };
    if coord[0] >= f64::from(w) || coord[1] >= f64::from(h) {
        return Err(ComputerUseSafetyError::new(
            "coordinate_out_of_bounds",
            "The coordinate falls outside the latest captured window.",
        ));
    }
    Ok((coord[0], coord[1]))
}

fn element_screenshot_center(target: &ActiveTarget, index: u64) -> Result<[f64; 2], ComputerUseSafetyError> {
    let el = require_captured_element(target, index)?;
    let (Some(frame), Some(w), Some(h)) = (el.screenshot_frame, target.screenshot_width, target.screenshot_height)
    else {
        return Err(ComputerUseSafetyError::new(
            "drag_frame_unavailable",
            format!(
                "Element {index} has no screenshot frame in the latest capture. Capture with a screenshot, or drag by pixel coordinates."
            ),
        ));
    };
    let cx = frame.x + frame.width / 2.0;
    let cy = frame.y + frame.height / 2.0;
    if cx < 0.0 || cy < 0.0 || cx >= f64::from(w) || cy >= f64::from(h) {
        return Err(ComputerUseSafetyError::new(
            "drag_frame_unavailable",
            format!(
                "Element {index} lies outside the captured window. Scroll it into view and capture again, or drag by pixel coordinates."
            ),
        ));
    }
    Ok([cx, cy])
}

fn build_driver_call(
    args: &Object,
    target: &ActiveTarget,
    catalog: Option<&BTreeMap<String, CuaDriverToolInfo>>,
) -> Result<DriverCall, ComputerUseSafetyError> {
    let window_args = |name: &str| -> Object {
        let mut obj = Object::new();
        if CUA_DRIVER_TYPED_TARGET_TOOLS.contains(&name) {
            let mut t = Object::new();
            t.insert("kind", Value::from("window"));
            t.insert("pid", Value::from(target.window.pid as f64));
            t.insert("window_id", Value::from(target.window.window_id as f64));
            obj.insert("target", Value::Object(t));
        } else {
            obj.insert("pid", Value::from(target.window.pid as f64));
            obj.insert("window_id", Value::from(target.window.window_id as f64));
        }
        obj
    };
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    let (tool, mut driver_args) = match action {
        "click" | "double_click" | "right_click" | "middle_click" => {
            let tool = match action {
                "double_click" => "double_click",
                "right_click" => "right_click",
                _ => "click",
            };
            let mut d = window_args(tool);
            if let Some(idx) = args.get("element").and_then(Value::as_f64).map(|n| n as u64) {
                for (k, v) in element_args(catalog, tool, target, idx)?.iter() {
                    d.insert(k.as_str(), v.clone());
                }
            } else if let Some(coord) = read_coord(args.get("coordinate")) {
                let (x, y) = point_args(target, coord)?;
                d.insert("x", Value::from(x));
                d.insert("y", Value::from(y));
            }
            if tool == "click" {
                let btn = args.get("button").and_then(Value::as_str).unwrap_or("left");
                d.insert("button", Value::from(btn));
            }
            if let Some(mods) = args.get("modifiers").and_then(Value::as_array)
                && !mods.is_empty()
            {
                d.insert("modifier", Value::Array(mods.clone()));
            }
            (tool, d)
        }
        "drag" => {
            let tool = "drag";
            let from = if let Some(idx) = args.get("from_element").and_then(Value::as_f64).map(|n| n as u64) {
                Some(element_screenshot_center(target, idx)?)
            } else {
                read_coord(args.get("from_coordinate"))
            };
            let to = if let Some(idx) = args.get("to_element").and_then(Value::as_f64).map(|n| n as u64) {
                Some(element_screenshot_center(target, idx)?)
            } else {
                read_coord(args.get("to_coordinate"))
            };
            let (Some(from), Some(to)) = (from, to) else {
                return Err(ComputerUseSafetyError::new("invalid_drag", "drag requires a source and a target."));
            };
            let (fx, fy) = point_args(target, from)?;
            let (tx, ty) = point_args(target, to)?;
            let mut d = window_args(tool);
            d.insert("from_x", Value::from(fx));
            d.insert("from_y", Value::from(fy));
            d.insert("to_x", Value::from(tx));
            d.insert("to_y", Value::from(ty));
            d.insert("button", Value::from(args.get("button").and_then(Value::as_str).unwrap_or("left")));
            if let Some(mods) = args.get("modifiers").and_then(Value::as_array)
                && !mods.is_empty()
            {
                d.insert("modifier", Value::Array(mods.clone()));
            }
            (tool, d)
        }
        "scroll" => {
            let tool = "scroll";
            let mut d = window_args(tool);
            if let Some(dir) = args.get("direction") {
                d.insert("direction", dir.clone());
            }
            d.insert("amount", args.get("amount").cloned().unwrap_or_else(|| Value::from(3)));
            if let Some(idx) = args.get("element").and_then(Value::as_f64).map(|n| n as u64) {
                for (k, v) in element_args(catalog, tool, target, idx)?.iter() {
                    d.insert(k.as_str(), v.clone());
                }
            } else if let Some(coord) = read_coord(args.get("coordinate")) {
                let (x, y) = point_args(target, coord)?;
                d.insert("x", Value::from(x));
                d.insert("y", Value::from(y));
            }
            (tool, d)
        }
        "type" => {
            let tool = "type_text";
            let mut d = window_args(tool);
            if let Some(text) = args.get("text") {
                d.insert("text", text.clone());
            }
            (tool, d)
        }
        "key" => {
            let chord = parse_computer_use_key_chord(args.get("keys"))?;
            let tool = if chord.modifiers.is_empty() { "press_key" } else { "hotkey" };
            let mut d = window_args(tool);
            if tool == "hotkey" {
                let mut keys: Vec<Value> = chord.modifiers.into_iter().map(Value::from).collect();
                keys.push(Value::from(chord.key));
                d.insert("keys", Value::Array(keys));
            } else {
                d.insert("key", Value::from(chord.key));
            }
            (tool, d)
        }
        "set_value" => {
            let tool = "set_value";
            let mut d = window_args(tool);
            let idx = args.get("element").and_then(Value::as_f64).map(|n| n as u64).unwrap_or(0);
            for (k, v) in element_args(catalog, tool, target, idx)?.iter() {
                d.insert(k.as_str(), v.clone());
            }
            if let Some(v) = args.get("value") {
                d.insert("value", v.clone());
            }
            (tool, d)
        }
        "menu" => {
            let tool = "invoke_menu";
            let mut d = window_args(tool);
            d.insert("path", args.get("menu_path").cloned().unwrap_or_else(|| Value::Array(Vec::new())));
            (tool, d)
        }
        "set_window_frame" => {
            let tool = "set_window_frame";
            let mut d = window_args(tool);
            for key in ["x", "y", "width", "height"] {
                if let Some(v) = args.get(key) {
                    d.insert(key, v.clone());
                }
            }
            (tool, d)
        }
        other => {
            return Err(ComputerUseSafetyError::new("invalid_action", format!("Unsupported mutation {other}.")));
        }
    };
    if args.get("delivery_mode").and_then(Value::as_str) == Some("foreground") && tool != "invoke_menu" {
        driver_args.insert("delivery_mode", Value::from("foreground"));
    }
    if let Some(cat) = catalog {
        assert_schema_accepts(cat.get(tool), tool, &driver_args)?;
    }
    Ok(DriverCall { tool: tool.to_owned(), args: driver_args })
}
