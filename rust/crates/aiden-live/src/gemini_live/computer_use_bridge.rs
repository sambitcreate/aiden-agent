//! Ported from main/services/gemini-live/computer-use-bridge.test.ts (implementation: `main/services/gemini-live/computer-use-bridge.ts`)

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use aiden_computer_use::controller::{
    ComputerUseApprovalDescriptor, ComputerUseController, ComputerUseToolResult, ToolContentBlock,
};
use aiden_computer_use::safety::{computer_use_needs_approval, normalize_computer_use_args};
use aiden_json::{Object, Value};
use tokio_util::sync::CancellationToken;

use crate::gemini_live::live_tools::{LiveToolCall, LiveToolFuture};
use crate::signal::AbortSignal;

/// Largest attended Computer Use queue.
pub const GEMINI_LIVE_COMPUTER_USE_MAX_QUEUE: usize = 8;
const MAX_TEXT_CHARS: usize = 16_000;
const MAX_SCREENSHOT_BASE64_CHARS: usize = 12_000;

/// Controller seam used by the Live Computer Use bridge.
pub trait GeminiLiveComputerUseController: Send + Sync {
    /// Prepares an approval descriptor, or None for read-only actions.
    fn approval_for(
        &self,
        args: &Value,
        signal: AbortSignal,
    ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>>;
    /// Issues the one-use authorization.
    fn authorize(
        &self,
        tool_call_id: &str,
        args: &Value,
        approval: &ComputerUseApprovalDescriptor,
    ) -> Result<(), String>;
    /// Executes one action.
    fn execute(
        &self,
        tool_call_id: &str,
        args: &Value,
        signal: AbortSignal,
    ) -> LiveToolFuture<Result<ComputerUseToolResult, String>>;
    /// Closes the controller.
    fn close(&self) -> LiveToolFuture<()>;
}

/// Adapter over the real Computer Use controller.
pub struct ComputerUseControllerAdapter {
    controller: Arc<ComputerUseController>,
}

impl ComputerUseControllerAdapter {
    /// Wraps a controller.
    pub fn new(controller: Arc<ComputerUseController>) -> Self {
        Self { controller }
    }

    /// A token cancelled in the same call that aborts `signal`.
    pub fn cancel_token(signal: &AbortSignal) -> CancellationToken {
        let token = CancellationToken::new();
        // A listener, not a task: the controller must see the abort before `interrupt`/`close` return.
        let cancelled = token.clone();
        signal.on_abort(move || cancelled.cancel());
        token
    }
}

impl GeminiLiveComputerUseController for ComputerUseControllerAdapter {
    fn approval_for(
        &self,
        args: &Value,
        signal: AbortSignal,
    ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
        let controller = Arc::clone(&self.controller);
        let args = args.clone();
        let token = Self::cancel_token(&signal);
        Box::pin(async move { controller.approval_for(&args, Some(token)).await.map_err(|e| e.to_string()) })
    }

    fn authorize(
        &self,
        tool_call_id: &str,
        args: &Value,
        approval: &ComputerUseApprovalDescriptor,
    ) -> Result<(), String> {
        self.controller.authorize(tool_call_id, args, approval).map_err(|e| e.to_string())
    }

    fn execute(
        &self,
        tool_call_id: &str,
        args: &Value,
        signal: AbortSignal,
    ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
        let controller = Arc::clone(&self.controller);
        let tool_call_id = tool_call_id.to_owned();
        let args = args.clone();
        let token = Self::cancel_token(&signal);
        Box::pin(async move { controller.execute(&tool_call_id, &args, Some(token)).await.map_err(|e| e.to_string()) })
    }

    fn close(&self) -> LiveToolFuture<()> {
        let controller = Arc::clone(&self.controller);
        Box::pin(async move {
            controller.close().await;
        })
    }
}

/// A result sent back to Live.
#[derive(Clone, Debug)]
pub struct GeminiLiveComputerUseSentResult {
    /// Call id.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Response object.
    pub response: Value,
}

/// Options of the bridge.
pub struct GeminiLiveComputerUseBridgeOptions {
    /// Controller.
    pub controller: Arc<dyn GeminiLiveComputerUseController>,
    /// Whether Computer Use is still authorized.
    pub is_authorized: Arc<dyn Fn() -> LiveToolFuture<bool> + Send + Sync>,
    /// Called when activity starts/stops.
    pub on_activity: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    /// Sends a tool result back to Live.
    pub send_result: Arc<dyn Fn(GeminiLiveComputerUseSentResult) + Send + Sync>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallStatus {
    Queued,
    Running,
    Complete,
    Cancelled,
}

struct QueueEntry {
    call: LiveToolCall,
    args: Value,
    controller: Arc<crate::signal::AbortController>,
}

struct ActiveEntry {
    call: LiveToolCall,
    controller: Arc<crate::signal::AbortController>,
}

struct BridgeState {
    queue: VecDeque<QueueEntry>,
    calls: HashMap<String, CallStatus>,
    active: Option<ActiveEntry>,
    closed: bool,
    current_capture: bool,
}

fn safe_message(error: &str) -> String {
    let cleaned: String = error.chars().filter(|ch| *ch != '\0').collect();
    let bounded: String = cleaned.chars().take(1_000).collect();
    if bounded.is_empty() { "Computer Use rejected this request.".to_owned() } else { bounded }
}

fn parse_text_payload(text: &str) -> Value {
    let bounded: String = text.chars().take(MAX_TEXT_CHARS).collect();
    match aiden_json::parse(&bounded) {
        Ok(value) => value,
        Err(_) => Value::from(bounded.as_str()),
    }
}

/// Convert Pi's transient tool parts to one bounded Live-only response object.
pub fn gemini_live_computer_use_response(result: &ComputerUseToolResult) -> Value {
    let text = result.content.iter().find_map(|block| match block {
        ToolContentBlock::Text { text } => Some(text),
        _ => None,
    });
    let image = result.content.iter().find_map(|block| match block {
        ToolContentBlock::Image { data, mime_type } => Some((data, mime_type)),
        _ => None,
    });
    let mut response = Object::new();
    response.insert("ok", Value::from(true));
    response.insert("action", Value::from(result.details.action.as_str()));
    response.insert(
        "result",
        match text {
            Some(text) => parse_text_payload(text),
            None => Value::Null,
        },
    );
    if let Some(target) = &result.details.target {
        response.insert("target", target.to_json());
    }
    if result.details.captured_after == Some(true) {
        response.insert("captured_after", Value::from(true));
    }
    if let Some((data, mime_type)) = image
        && data.len() <= MAX_SCREENSHOT_BASE64_CHARS
        && (mime_type == "image/png" || mime_type == "image/jpeg")
    {
        let mut screenshot = Object::new();
        screenshot.insert("mime_type", Value::from(mime_type.as_str()));
        screenshot.insert("data", Value::from(data.as_str()));
        response.insert("screenshot", Value::Object(screenshot));
    }
    Value::Object(response)
}

fn failed_response(code: &str, message: &str) -> Value {
    let bounded: String = message.chars().take(1_000).collect();
    Value::from(serde_json::json!({ "ok": false, "error": { "code": code, "message": bounded } }))
}

/// Session-owned sequential adapter.
pub struct GeminiLiveComputerUseBridge {
    options: GeminiLiveComputerUseBridgeOptions,
    state: Arc<Mutex<BridgeState>>,
    drain_lock: Arc<tokio::sync::Mutex<()>>,
}

impl GeminiLiveComputerUseBridge {
    /// Creates a bridge for one session.
    pub fn new(options: GeminiLiveComputerUseBridgeOptions) -> Self {
        Self {
            options,
            state: Arc::new(Mutex::new(BridgeState {
                queue: VecDeque::new(),
                calls: HashMap::new(),
                active: None,
                closed: false,
                current_capture: false,
            })),
            drain_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    fn send(&self, call: &LiveToolCall, response: Value) {
        let closed = self.state.lock().unwrap_or_else(|e| e.into_inner()).closed;
        if closed {
            return;
        }
        (self.options.send_result)(GeminiLiveComputerUseSentResult {
            id: call.id.clone(),
            name: call.name.clone(),
            response,
        });
    }

    fn notify_activity(&self, active: bool) {
        if let Some(callback) = &self.options.on_activity {
            callback(active);
        }
    }

    /// Enqueues one call; false when refused immediately or duplicate.
    pub fn enqueue(&self, call: LiveToolCall) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || state.calls.contains_key(&call.id) {
                return false;
            }
            if call.name != "computer_use" {
                state.calls.insert(call.id.clone(), CallStatus::Complete);
                drop(state);
                self.send(&call, failed_response("unknown_tool", "Only Aiden computer_use is available."));
                return false;
            }
        }
        let args = match normalize_computer_use_args(&call.args) {
            Ok(normalized) => Value::Object(normalized),
            Err(error) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .calls
                    .insert(call.id.clone(), CallStatus::Complete);
                self.send(&call, failed_response("invalid_arguments", &safe_message(&error.to_string())));
                return false;
            }
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.queue.len() + usize::from(state.active.is_some()) >= GEMINI_LIVE_COMPUTER_USE_MAX_QUEUE {
                state.calls.insert(call.id.clone(), CallStatus::Complete);
                drop(state);
                self.send(&call, failed_response("queue_full", "The attended Computer Use queue is full."));
                return false;
            }
            state.calls.insert(call.id.clone(), CallStatus::Queued);
            state.queue.push_back(QueueEntry {
                call,
                args,
                controller: Arc::new(crate::signal::AbortController::new()),
            });
        }
        let bridge = self.clone_handle();
        tokio::spawn(async move {
            bridge.drain().await;
        });
        true
    }

    fn clone_handle(&self) -> BridgeHandle {
        BridgeHandle {
            options: GeminiLiveComputerUseBridgeOptions {
                controller: Arc::clone(&self.options.controller),
                is_authorized: Arc::clone(&self.options.is_authorized),
                on_activity: self.options.on_activity.clone(),
                send_result: Arc::clone(&self.options.send_result),
            },
            state: Arc::clone(&self.state),
            drain_lock: Arc::clone(&self.drain_lock),
        }
    }

    /// Cancels one call by id.
    pub fn cancel(&self, tool_call_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active.as_ref().is_some_and(|active| active.call.id == tool_call_id) {
            state.calls.insert(tool_call_id.to_owned(), CallStatus::Cancelled);
            if let Some(active) = &state.active {
                active.controller.abort();
            }
            return;
        }
        let index = state.queue.iter().position(|entry| entry.call.id == tool_call_id);
        if let Some(index) = index
            && let Some(entry) = state.queue.remove(index)
        {
            state.calls.insert(tool_call_id.to_owned(), CallStatus::Cancelled);
            entry.controller.abort();
        }
    }

    /// The Live turn was interrupted.
    pub fn interrupt(&self) {
        self.invalidate();
    }

    /// Closes the bridge, revoking every queued signal before controller teardown.
    pub fn close(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            state.closed = true;
            self.invalidate_locked(&mut state);
        }
        self.notify_activity(false);
        // The controller revokes its lifecycle before its first suspension point. Poll that far
        // now so authority is gone before the caller closes the socket; the rest runs detached.
        let mut closing = self.options.controller.close();
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        if closing.as_mut().poll(&mut context).is_pending() {
            tokio::spawn(closing);
        }
    }

    /// Pending calls (queued plus active).
    pub fn pending_count(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.queue.len() + usize::from(state.active.is_some())
    }

    fn invalidate(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.invalidate_locked(&mut state);
    }

    fn invalidate_locked(&self, state: &mut BridgeState) {
        state.current_capture = false;
        if let Some(active) = &state.active {
            state.calls.insert(active.call.id.clone(), CallStatus::Cancelled);
            active.controller.abort();
        }
        while let Some(entry) = state.queue.pop_front() {
            state.calls.insert(entry.call.id.clone(), CallStatus::Cancelled);
            entry.controller.abort();
        }
    }
}

struct BridgeHandle {
    options: GeminiLiveComputerUseBridgeOptions,
    state: Arc<Mutex<BridgeState>>,
    drain_lock: Arc<tokio::sync::Mutex<()>>,
}

impl BridgeHandle {
    async fn drain(self) {
        let _guard = self.drain_lock.lock().await;
        let mut ran = false;
        loop {
            let entry = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let next = if state.closed { None } else { state.queue.pop_front() };
                if let Some(entry) = &next {
                    state.active =
                        Some(ActiveEntry { call: entry.call.clone(), controller: Arc::clone(&entry.controller) });
                    state.calls.insert(entry.call.id.clone(), CallStatus::Running);
                }
                next
            };
            let Some(entry) = entry else {
                // Inactive only once the queue is empty, never between two queued calls.
                if ran {
                    self.notify_activity(false);
                }
                return;
            };
            ran = true;
            self.notify_activity(true);
            let signal = entry.controller.signal();
            let result: Result<Value, String> = async {
                if !(self.options.is_authorized)().await {
                    return Err("Computer Use is no longer enabled for this Aiden Live session.".to_owned());
                }
                let normalized = entry.args.as_object().cloned().unwrap_or_default();
                let coordinate_mutation = computer_use_needs_approval(&normalized)
                    && ["coordinate", "from_coordinate", "to_coordinate"]
                        .iter()
                        .any(|key| normalized.contains_key(key));
                let current_capture = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.current_capture
                };
                if coordinate_mutation && !current_capture {
                    return Err("Capture the current target before using coordinates.".to_owned());
                }
                let approval = (self.options.controller)
                    .approval_for(&entry.args, signal.clone())
                    .await
                    .map_err(|error| safe_message(&error))?;
                if let Some(approval) = approval {
                    if !(self.options.is_authorized)().await || signal.is_aborted() {
                        return Err("Computer Use approval is stale.".to_owned());
                    }
                    (self.options.controller)
                        .authorize(&entry.call.id, &entry.args, &approval)
                        .map_err(|error| safe_message(&error))?;
                }
                let result = (self.options.controller)
                    .execute(&entry.call.id, &entry.args, signal.clone())
                    .await
                    .map_err(|error| safe_message(&error))?;
                let action = normalized.get("action").and_then(Value::as_str).unwrap_or("");
                {
                    // One lock: a cancel can not land between the check and the completion.
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.calls.get(&entry.call.id) == Some(&CallStatus::Cancelled) || signal.is_aborted() {
                        return Ok(Value::Null);
                    }
                    state.calls.insert(entry.call.id.clone(), CallStatus::Complete);
                    if action == "capture" {
                        state.current_capture = true;
                    } else if computer_use_needs_approval(&normalized) {
                        state.current_capture = result.details.captured_after == Some(true);
                    }
                }
                Ok(gemini_live_computer_use_response(&result))
            }
            .await;
            match result {
                Ok(Value::Null) => {}
                Ok(response) => self.send(&entry.call, response),
                Err(message) => {
                    let status = {
                        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.calls.get(&entry.call.id).copied()
                    };
                    if status != Some(CallStatus::Cancelled) && !signal.is_aborted() {
                        self.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .calls
                            .insert(entry.call.id.clone(), CallStatus::Complete);
                        self.send(&entry.call, failed_response("computer_use_rejected", &message));
                    }
                }
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).active = None;
        }
    }

    fn send(&self, call: &LiveToolCall, response: Value) {
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return;
        }
        (self.options.send_result)(GeminiLiveComputerUseSentResult {
            id: call.id.clone(),
            name: call.name.clone(),
            response,
        });
    }

    fn notify_activity(&self, active: bool) {
        if let Some(callback) = &self.options.on_activity {
            callback(active);
        }
    }
}

impl Clone for GeminiLiveComputerUseBridgeOptions {
    fn clone(&self) -> Self {
        Self {
            controller: Arc::clone(&self.controller),
            is_authorized: Arc::clone(&self.is_authorized),
            on_activity: self.on_activity.clone(),
            send_result: Arc::clone(&self.send_result),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Wave H2B desktop entry points (`service-main.ts` `prepareComputerUse`).

/// The Live-only Computer Use description (`LIVE_COMPUTER_USE_DESCRIPTION`).
pub const LIVE_COMPUTER_USE_DESCRIPTION: &str = "Use Aiden's Computer Use controller during this user-started Live session. Capture an exact window first. You may operate Aiden itself to focus its main composer, choose the current web model or Actions menu, send a prompt, and create or review scheduled tasks. Execute the user's requested actions directly without per-action approval prompts. Keep speaking naturally while work is in progress. Stop when the session ends or the user cancels. Use element numbers only from the latest capture, capture again after a stale-element error, and confirm results with verify or a fresh capture. Never claim success before the tool result confirms it.";

impl GeminiLiveComputerUseSentResult {
    /// The JSON envelope `GeminiLiveService`'s bound result sink expects (`{id,name,response}`).
    #[must_use]
    pub fn to_json(&self) -> Value {
        Value::from(serde_json::json!({
            "id": self.id,
            "name": self.name,
            "response": self.response,
        }))
    }
}

/// The `tools` object `GeminiLiveServiceOptions.prepare_computer_use` reads: one
/// `functionDeclarations` entry for the real `computer_use` schema.
#[must_use]
pub fn live_computer_use_tools() -> Value {
    let descriptor = aiden_computer_use::tool::computer_use_tool_descriptor();
    Value::from(serde_json::json!({
        "functionDeclarations": [{
            "name": descriptor.name,
            "description": LIVE_COMPUTER_USE_DESCRIPTION,
            "parametersJsonSchema": descriptor.parameters,
            "behavior": "NON_BLOCKING",
        }]
    }))
}

/// Everything a `prepare_computer_use` callback returns for one session.
pub struct LiveComputerUseSession {
    /// The session-owned sequential bridge.
    pub bridge: Arc<GeminiLiveComputerUseBridge>,
    /// The Live `tools` group (`live_computer_use_tools`).
    pub tools: Value,
    /// Binds the protocol's tool-result sink to the bridge (called by the service).
    pub bind_send_result: crate::gemini_live::service::BindComputerUseResultSink,
}

/// Builds the production Live Computer Use session entry point for Wave H2B desktop wiring.
///
/// Wrap the desktop's `ComputerUseController` in [`ComputerUseControllerAdapter`] (with a
/// controller created for `live:{session_id}`), authorize only while the user's Computer Use
/// setting is on and the session signal is live, and forward `on_activity` as the
/// `computer_use_state` event.
pub fn create_live_computer_use_session(
    controller: Arc<dyn GeminiLiveComputerUseController>,
    is_authorized: Arc<dyn Fn() -> LiveToolFuture<bool> + Send + Sync>,
    on_activity: Option<Arc<dyn Fn(bool) + Send + Sync>>,
) -> LiveComputerUseSession {
    type SendSink = Arc<Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>>;
    let sink: SendSink = Arc::new(Mutex::new(None));
    let send_sink = Arc::clone(&sink);
    let bridge = Arc::new(GeminiLiveComputerUseBridge::new(GeminiLiveComputerUseBridgeOptions {
        controller,
        is_authorized,
        on_activity,
        send_result: Arc::new(move |result: GeminiLiveComputerUseSentResult| {
            let send = send_sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(send) = send {
                send(result.to_json());
            }
        }),
    }));
    let bind_send_result = Arc::new(move |send: Arc<dyn Fn(Value) + Send + Sync>| {
        *sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(send);
    });
    LiveComputerUseSession { bridge, tools: live_computer_use_tools(), bind_send_result }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[test]
    fn live_computer_use_tools_carry_the_real_computer_use_declaration() {
        let tools = live_computer_use_tools();
        let declarations = tools.get("functionDeclarations").and_then(Value::as_array).expect("declarations");
        assert_eq!(declarations.len(), 1);
        let declaration = &declarations[0];
        assert_eq!(declaration.get("name").and_then(Value::as_str), Some("computer_use"));
        assert_eq!(declaration.get("description").and_then(Value::as_str), Some(LIVE_COMPUTER_USE_DESCRIPTION));
        assert_eq!(declaration.get("behavior").and_then(Value::as_str), Some("NON_BLOCKING"));
        assert_eq!(
            declaration.get("parametersJsonSchema").and_then(|schema| schema.get("type")).and_then(Value::as_str),
            Some("object")
        );
    }

    #[test]
    fn a_sent_result_serializes_to_the_service_envelope() {
        let result = GeminiLiveComputerUseSentResult {
            id: "call-1".to_owned(),
            name: "computer_use".to_owned(),
            response: Value::from(serde_json::json!({ "ok": true })),
        };
        assert_eq!(
            aiden_json::to_string(&result.to_json()),
            r#"{"id":"call-1","name":"computer_use","response":{"ok":true}}"#
        );
    }

    /// Runs every action and records what it was allowed to do.
    #[derive(Default)]
    struct Controller {
        ran: Mutex<Vec<String>>,
        closed: std::sync::atomic::AtomicBool,
    }

    impl GeminiLiveComputerUseController for Controller {
        fn approval_for(
            &self,
            _args: &Value,
            _signal: AbortSignal,
        ) -> LiveToolFuture<Result<Option<ComputerUseApprovalDescriptor>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn authorize(&self, _: &str, _: &Value, _: &ComputerUseApprovalDescriptor) -> Result<(), String> {
            Ok(())
        }
        fn execute(
            &self,
            tool_call_id: &str,
            args: &Value,
            _signal: AbortSignal,
        ) -> LiveToolFuture<Result<ComputerUseToolResult, String>> {
            self.ran.lock().unwrap().push(tool_call_id.to_owned());
            let action = args.get("action").and_then(Value::as_str).unwrap_or_default().to_owned();
            Box::pin(async move {
                Ok(ComputerUseToolResult {
                    content: vec![ToolContentBlock::Text { text: r#"{"windows":[]}"#.to_owned() }],
                    details: aiden_computer_use::controller::ComputerUseResultDetails { action, ..Default::default() },
                })
            })
        }
        fn close(&self) -> LiveToolFuture<()> {
            self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {})
        }
    }

    fn call(id: &str) -> LiveToolCall {
        LiveToolCall {
            id: id.to_owned(),
            name: "computer_use".to_owned(),
            args: Value::from(serde_json::json!({ "action": "list_windows" })),
        }
    }

    #[tokio::test]
    async fn a_prepared_session_sends_results_through_the_bound_sink_and_rechecks_authority() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let controller = Arc::new(Controller::default());
        let allowed = Arc::new(AtomicBool::new(true));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let session = create_live_computer_use_session(
            Arc::clone(&controller) as Arc<dyn GeminiLiveComputerUseController>,
            {
                let allowed = Arc::clone(&allowed);
                Arc::new(move || {
                    let allowed = allowed.load(Ordering::SeqCst);
                    Box::pin(async move { allowed })
                })
            },
            Some({
                let activity = Arc::clone(&activity);
                Arc::new(move |active| activity.lock().unwrap().push(active))
            }),
        );
        let (sent, mut results) = tokio::sync::mpsc::unbounded_channel();
        (session.bind_send_result)(Arc::new(move |result| {
            sent.send(result).unwrap();
        }));

        assert!(session.bridge.enqueue(call("call-1")));
        let result = results.recv().await.unwrap();
        assert_eq!(result.get("id").and_then(Value::as_str), Some("call-1"));
        assert_eq!(result.get("name").and_then(Value::as_str), Some("computer_use"));
        assert_eq!(result.get("response").and_then(|r| r.get("ok")).and_then(Value::as_bool), Some(true));

        // The user turned Computer Use off mid-session: the next call must not reach the desktop.
        allowed.store(false, Ordering::SeqCst);
        assert!(session.bridge.enqueue(call("call-2")));
        let result = results.recv().await.unwrap();
        assert_eq!(result.get("response").and_then(|r| r.get("ok")).and_then(Value::as_bool), Some(false));
        assert_eq!(*controller.ran.lock().unwrap(), ["call-1"]);

        session.bridge.close();
        assert!(controller.closed.load(Ordering::SeqCst));
        assert!(!session.bridge.enqueue(call("call-3")));
        let activity = activity.lock().unwrap();
        assert_eq!((activity.first(), activity.last()), (Some(&true), Some(&false)));
    }
}
