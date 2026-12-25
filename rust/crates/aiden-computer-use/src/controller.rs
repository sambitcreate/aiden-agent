//! Generation-owned Computer Use controller (`main/services/computer-use/controller.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use crate::contract::{CuaDriverError, FORM_FILL_UNAVAILABLE_MESSAGE};
use crate::driver::{CuaDriverCallOptions, CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use crate::safety::{
    ComputerUseBoundTarget, ComputerUseGrantLedger, ComputerUseGrantPrepared, ComputerUseSafetyError,
    computer_use_needs_approval, normalize_computer_use_args, summarize_computer_use_approval,
};
use crate::state_machine::{ElementRecord, TargetSnapshot, WindowRecord};

mod actions;
mod capture;
mod driver_call;
mod driver_result;
mod refusals;
mod results;

use driver_call::{acted_element, assert_schema_accepts, build_driver_call, driver_predicate};
use driver_result::{
    AppRecord, ParsedDriverResult, normalize_apps, normalize_windows, parse_driver_result, parse_verification,
};
use results::{approval_target_summary, public_app, public_window, target_details, text_result};

/// Timeout for action driver calls (30s).
pub const ACTION_TIMEOUT_MS: u64 = 30_000;
/// Timeout for window/app discovery calls (120s).
pub const COMPUTER_USE_DISCOVERY_TIMEOUT_MS: u64 = 120_000;
/// Timeout for capture calls (60s).
pub const CAPTURE_TIMEOUT_MS: u64 = 60_000;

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
    /// End-of-edit verdict of a text action (`committed`, `not_committed` or `unproven`).
    pub committed: Option<String>,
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

#[derive(Debug, Clone)]
struct WindowFacts {
    pid: u64,
    window_id: u64,
    focused: Option<ComputerUseApprovalElement>,
    secure_field: bool,
}

/// Which windows to ask the driver for.
#[derive(Debug, Default)]
struct WindowFilter<'a> {
    app: Option<&'a str>,
    pid: Option<i64>,
    on_screen_only: bool,
}

struct ControllerState {
    lifecycle_state: ControllerLifecycleState,
    host: Option<Arc<dyn CuaDriverHostLike>>,
    session: Option<Arc<dyn CuaDriverSessionLike>>,
    close_failed: bool,
    target: Option<TargetSnapshot>,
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
        let (signal, _link) = self.signal_for(caller_cancel);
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
            let target = s.target.clone().ok_or_else(target_required)?;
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
        let (signal, _link) = self.signal_for(caller_cancel);
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        let result = match action {
            "capture" => self.capture(&args, &signal).await,
            "wait" => {
                let seconds = args.get("seconds").and_then(Value::as_f64).unwrap_or(1.0);
                // No `?` here: a cancelled wait stops the controller below, like any other action.
                wait_for(Duration::from_secs_f64(seconds), &signal).await.map_err(ControllerError::from).map(|()| {
                    let mut payload = Object::new();
                    payload.insert("ok", Value::Bool(true));
                    payload.insert("action", Value::from("wait"));
                    payload.insert("seconds", Value::from(seconds));
                    let details = ComputerUseResultDetails { action: "wait".to_owned(), ..Default::default() };
                    text_result(payload, details, None)
                })
            }
            "list_apps" => self.list_apps_result(&args, &signal).await,
            "list_windows" => self.list_windows_result(&args, &signal).await,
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

    /// One token that fires when the caller stops the call or this controller closes
    /// (`AbortSignal.any`), and the task that carries the close over to it. Keep the handle for as
    /// long as the operation runs: dropping it ends the task.
    ///
    /// The token is a child of the caller's, so Stop is seen at once. A close that has not reached
    /// it yet is still refused by `assert_usable` before every driver call.
    fn signal_for(&self, caller: Option<CancellationToken>) -> (CancellationToken, Option<AbortOnDropHandle<()>>) {
        let Some(caller) = caller else { return (self.lifecycle.child_token(), None) };
        let combined = caller.child_token();
        if self.lifecycle.is_cancelled() {
            combined.cancel();
            return (combined, None);
        }
        let (lifecycle, linked) = (self.lifecycle.clone(), combined.clone());
        let link = tokio::spawn(async move {
            lifecycle.cancelled().await;
            linked.cancel();
        });
        (combined, Some(AbortOnDropHandle::new(link)))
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

    /// The active window, as the last transition left it.
    fn target(&self) -> Option<TargetSnapshot> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).target.clone()
    }

    /// Every transition moves the revision, so an approval given for the earlier state is void.
    fn set_target(&self, next: TargetSnapshot) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.revision.fetch_add(1, Ordering::SeqCst);
        if s.window_facts.as_ref().is_some_and(|f| f.pid != next.window.pid || f.window_id != next.window.window_id) {
            s.window_facts = None;
        }
        s.target = Some(next);
    }

    fn invalidate_active_target_snapshot(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(target) = s.target.as_mut() {
            target.invalidate();
            self.revision.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// `app`, `pid` and `on_screen_only` filter in the driver.
    async fn load_windows(
        &self,
        signal: &CancellationToken,
        filter: WindowFilter<'_>,
    ) -> Result<Vec<WindowRecord>, ControllerError> {
        let mut args = Object::new();
        if let Some(app) = filter.app {
            args.insert("app", Value::from(app));
        }
        if let Some(pid) = filter.pid {
            args.insert("pid", Value::from(pid));
        }
        if filter.on_screen_only {
            args.insert("on_screen_only", Value::Bool(true));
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
        let windows = {
            let app = if exact_window { None } else { app.map(str::trim) };
            self.load_windows(signal, WindowFilter { app, ..WindowFilter::default() }).await?
        };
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
        let windows = self.load_windows(signal, WindowFilter::default()).await?;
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

    async fn list_apps_result(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let running_only = args.get("running_only") == Some(&Value::Bool(true));
        let mut apps = self.load_apps(signal).await?;
        apps.retain(|app| !running_only || app.running != Some(false));
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("list_apps"));
        if running_only {
            payload.insert("running_only", Value::Bool(true));
        }
        payload.insert("count", Value::from(apps.len() as f64));
        payload.insert("apps", Value::Array(apps.iter().map(public_app).collect()));
        Ok(text_result(
            payload,
            ComputerUseResultDetails { action: "list_apps".to_owned(), ..Default::default() },
            None,
        ))
    }

    async fn list_windows_result(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let filter = WindowFilter {
            app: args.get("app").and_then(Value::as_str),
            pid: args.get("pid").and_then(Value::as_i64),
            on_screen_only: args.get("on_screen_only") == Some(&Value::Bool(true)),
        };
        let on_screen_only = filter.on_screen_only;
        let windows = self.load_windows(signal, filter).await?;
        let mut payload = Object::new();
        payload.insert("ok", Value::Bool(true));
        payload.insert("action", Value::from("list_windows"));
        if on_screen_only {
            payload.insert("on_screen_only", Value::Bool(true));
        }
        payload.insert("count", Value::from(windows.len() as f64));
        payload.insert("windows", Value::Array(windows.iter().map(public_window).collect()));
        Ok(text_result(
            payload,
            ComputerUseResultDetails { action: "list_windows".to_owned(), ..Default::default() },
            None,
        ))
    }

    async fn verify(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let target = self.target().ok_or_else(target_required)?;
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
}

fn target_required() -> ComputerUseSafetyError {
    ComputerUseSafetyError::new("target_required", "No active window. Capture or focus an app before this action.")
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

async fn wait_for(duration: Duration, signal: &CancellationToken) -> Result<(), ComputerUseSafetyError> {
    if signal.is_cancelled() {
        return Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled."));
    }
    tokio::select! {
        _ = signal.cancelled() => Err(ComputerUseSafetyError::new("cancelled", "Computer Use was cancelled.")),
        _ = tokio::time::sleep(duration) => Ok(()),
    }
}
