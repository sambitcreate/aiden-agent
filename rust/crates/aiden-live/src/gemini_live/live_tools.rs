//! Ported from main/services/gemini-live/live-tools.test.ts (implementation: `main/services/gemini-live/live-tools.ts`)

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use tokio::sync::oneshot;

use crate::signal::{AbortController, AbortSignal};

/// Boxed future used by the tool provider seam.
pub type LiveToolFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A call from Live.
#[derive(Clone, Debug)]
pub struct LiveToolCall {
    /// Call id.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Arguments.
    pub args: Value,
}

/// A tool response object.
pub type LiveToolResponse = Value;

/// Context handed to a provider's handle.
#[derive(Clone)]
pub struct LiveToolContext {
    /// Session id.
    pub session_id: String,
    /// Aborted when the call is cancelled, interrupted, or the session ends.
    pub signal: AbortSignal,
}

/// One function declaration owned by a provider.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveToolDeclaration {
    /// Tool name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Parameter schema (JSON Schema object), when any.
    pub parameters: Option<Value>,
    /// Behavior (`NON_BLOCKING` by default).
    pub behavior: Option<String>,
}

/// A group of Live function tools.
pub trait LiveToolProvider: Send + Sync {
    /// Declarations this provider owns.
    fn declarations(&self) -> Vec<LiveToolDeclaration>;
    /// Extra system-instruction lines.
    fn instructions(&self) -> Vec<String> {
        Vec::new()
    }
    /// Handles one call.
    fn handle(&self, call: LiveToolCall, context: LiveToolContext) -> LiveToolFuture<Result<LiveToolResponse, String>>;
    /// The user's voice interrupted Live.
    fn interrupt(&self) {}
    /// Session ended.
    fn close(&self) {}
}

/// Prepare input passed to factories.
pub struct LiveToolPrepareInput {
    /// Session id.
    pub session_id: String,
    /// Session signal.
    pub signal: AbortSignal,
    /// Renderer-executed tool broker.
    pub renderer: LiveRendererToolBroker,
}

/// Fixed Live tool error codes.
pub(crate) mod codes {
    /// Unknown tool.
    pub const UNKNOWN: &str = "tool_unavailable";
    /// Failed tool.
    pub const FAILED: &str = "tool_failed";
    /// Cancelled.
    pub const CANCELLED: &str = "cancelled";
    /// Timeout.
    pub const TIMEOUT: &str = "timeout";
    /// Outcome unknown.
    pub const OUTCOME_UNKNOWN: &str = "outcome_unknown";
}

/// Builds a fixed tool error response.
pub fn live_tool_error(code: &str, message: &str) -> LiveToolResponse {
    Value::from(serde_json::json!({ "ok": false, "error": { "code": code, "message": message } }))
}

/// A mutating request reached the window but its result never came back.
pub fn live_tool_outcome_unknown() -> LiveToolResponse {
    Value::from(serde_json::json!({
        "ok": false,
        "error": {
            "code": codes::OUTCOME_UNKNOWN,
            "message": "Aiden couldn't confirm whether that went through. Check the chat before trying again; do not resend it."
        },
        "committed": true
    }))
}

/// Whether a result's action was (or may have been) carried out.
pub fn is_committed_live_tool_response(response: &LiveToolResponse) -> bool {
    response.get("committed").and_then(Value::as_bool) == Some(true)
}

fn valid_tool_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// Dispatches Live function calls to the provider that declared the name.
pub struct LiveToolRegistry {
    providers: Vec<Arc<dyn LiveToolProvider>>,
    by_name: HashMap<String, usize>,
    in_flight: Arc<Mutex<HashMap<String, Arc<AbortController>>>>,
    closed: AtomicBool,
    session_id: String,
}

impl LiveToolRegistry {
    /// Creates a registry, validating declarations.
    pub fn new(providers: Vec<Arc<dyn LiveToolProvider>>, session_id: &str) -> Result<Self, String> {
        let mut by_name = HashMap::new();
        for (index, provider) in providers.iter().enumerate() {
            for declaration in provider.declarations() {
                if !valid_tool_name(&declaration.name) {
                    return Err("Live tool names must be lower snake case.".to_owned());
                }
                if by_name.contains_key(&declaration.name) {
                    return Err(format!("Duplicate Live tool: {}", declaration.name));
                }
                by_name.insert(declaration.name.clone(), index);
            }
        }
        Ok(Self {
            providers,
            by_name,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            closed: AtomicBool::new(false),
            session_id: session_id.to_owned(),
        })
    }

    /// Whether a tool is registered.
    pub fn has(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    /// Declarations in provider order, defaulting behavior to NON_BLOCKING.
    pub fn function_declarations(&self) -> Vec<LiveToolDeclaration> {
        self.providers
            .iter()
            .flat_map(|provider| provider.declarations())
            .map(|declaration| LiveToolDeclaration {
                behavior: Some(declaration.behavior.unwrap_or_else(|| "NON_BLOCKING".to_owned())),
                ..declaration
            })
            .collect()
    }

    /// Instruction lines from all providers.
    pub fn instructions(&self) -> Vec<String> {
        self.providers.iter().flat_map(|provider| provider.instructions()).collect()
    }

    /// Runs one call; always resolves with a response object.
    pub fn dispatch(&self, call: LiveToolCall) -> LiveToolFuture<LiveToolResponse> {
        let index = self.by_name.get(&call.name).copied();
        let closed = self.closed.load(Ordering::SeqCst);
        if index.is_none() || closed {
            return Box::pin(async {
                live_tool_error(codes::UNKNOWN, "That tool is not available in this Live session.")
            });
        }
        let provider = Arc::clone(&self.providers[index.unwrap_or(0)]);
        let controller = Arc::new(AbortController::new());
        let session_id = self.session_id.clone();
        self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).insert(call.id.clone(), Arc::clone(&controller));
        // `close` may have drained the map between the check above and the insert.
        if self.closed.load(Ordering::SeqCst) {
            controller.abort();
        }
        let registry_in_flight = Arc::clone(&self.in_flight);
        let id = call.id.clone();
        Box::pin(async move {
            let signal = controller.signal();
            let context = LiveToolContext { session_id, signal: signal.clone() };
            let result = provider.handle(call, context).await;
            let response = match result {
                Ok(response) => {
                    if signal.is_aborted() && !is_committed_live_tool_response(&response) {
                        live_tool_error(codes::CANCELLED, "The request was cancelled.")
                    } else {
                        response
                    }
                }
                Err(_) => {
                    if signal.is_aborted() {
                        live_tool_error(codes::CANCELLED, "The request was cancelled.")
                    } else {
                        live_tool_error(codes::FAILED, "The tool could not finish.")
                    }
                }
            };
            {
                let mut in_flight = registry_in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if in_flight.get(&id).is_some_and(|current| Arc::ptr_eq(current, &controller)) {
                    in_flight.remove(&id);
                }
            }
            response
        })
    }

    /// Cancels a call by id.
    pub fn cancel(&self, id: &str) {
        let controller = self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned();
        if let Some(controller) = controller {
            controller.abort();
        }
    }

    /// Tells every provider the user interrupted.
    pub fn interrupt(&self) {
        for provider in &self.providers {
            provider.interrupt();
        }
    }

    /// Aborts in-flight calls and closes providers.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let controllers: Vec<Arc<AbortController>> =
            self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, c)| c).collect();
        for controller in controllers {
            controller.abort();
        }
        for provider in &self.providers {
            provider.close();
        }
    }
}

/// Renderer event asking the window to run one renderer-side tool.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveRendererToolOutgoing {
    /// Run one tool.
    ToolRequest {
        /// Session id.
        session_id: String,
        /// Request id.
        request_id: String,
        /// Tool name.
        name: String,
        /// Arguments.
        args: Object,
    },
    /// Withdraw one tool request.
    ToolCancel {
        /// Session id.
        session_id: String,
        /// Request id.
        request_id: String,
    },
}

/// Options for a renderer tool request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveRendererToolRequestOptions {
    /// The tool changes something.
    pub mutating: bool,
}

const DEFAULT_RENDERER_TOOL_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_RENDERER_CANCEL_GRACE_MS: u64 = 2_000;
const MAX_PENDING_RENDERER_TOOLS: usize = 8;

struct BrokerInner {
    session_id: String,
    send_to_renderer: Arc<dyn Fn(LiveRendererToolOutgoing) -> Result<(), String> + Send + Sync>,
    timeout_ms: u64,
    cancel_grace_ms: u64,
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    sequence: AtomicU64,
    closed: AtomicBool,
}

/// Correlates renderer-executed tool requests with their results.
#[derive(Clone)]
pub struct LiveRendererToolBroker {
    inner: Arc<BrokerInner>,
}

impl LiveRendererToolBroker {
    /// Creates a broker for one session.
    pub fn new(
        session_id: &str,
        send_to_renderer: impl Fn(LiveRendererToolOutgoing) -> Result<(), String> + Send + Sync + 'static,
        timeout_ms: u64,
        cancel_grace_ms: u64,
    ) -> Self {
        Self {
            inner: Arc::new(BrokerInner {
                session_id: session_id.to_owned(),
                send_to_renderer: Arc::new(send_to_renderer),
                timeout_ms,
                cancel_grace_ms,
                pending: Mutex::new(HashMap::new()),
                sequence: AtomicU64::new(0),
                closed: AtomicBool::new(false),
            }),
        }
    }

    /// Creates a broker with the production timeouts.
    pub fn with_defaults(
        session_id: &str,
        send_to_renderer: impl Fn(LiveRendererToolOutgoing) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self::new(session_id, send_to_renderer, DEFAULT_RENDERER_TOOL_TIMEOUT_MS, DEFAULT_RENDERER_CANCEL_GRACE_MS)
    }

    /// Sends one request to the window and awaits its result with timeout/cancel handling.
    pub fn request(
        &self,
        name: &str,
        args: Object,
        signal: Option<AbortSignal>,
        options: LiveRendererToolRequestOptions,
    ) -> LiveToolFuture<LiveToolResponse> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Box::pin(async { live_tool_error(codes::CANCELLED, "The Live session ended.") });
        }
        if self.inner.pending.lock().unwrap_or_else(|e| e.into_inner()).len() >= MAX_PENDING_RENDERER_TOOLS {
            return Box::pin(async { live_tool_error(codes::FAILED, "Too many requests are waiting.") });
        }
        let seq = self.inner.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        let request_id = format!("r{seq}");
        let (tx, rx) = oneshot::channel::<Value>();
        {
            let mut pending = self.inner.pending.lock().unwrap_or_else(|e| e.into_inner());
            // `close` sets the flag before it drains under this lock.
            if self.inner.closed.load(Ordering::SeqCst) {
                return Box::pin(async { live_tool_error(codes::CANCELLED, "The Live session ended.") });
            }
            pending.insert(request_id.clone(), tx);
        }
        let inner = Arc::clone(&self.inner);
        let name = name.to_owned();
        Box::pin(async move {
            let finish = |response: Value| {
                inner.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id);
                response
            };
            if signal.as_ref().is_some_and(AbortSignal::is_aborted) {
                return finish(live_tool_error(codes::CANCELLED, "The request was cancelled."));
            }
            let outgoing = LiveRendererToolOutgoing::ToolRequest {
                session_id: inner.session_id.clone(),
                request_id: request_id.clone(),
                name,
                args,
            };
            if (inner.send_to_renderer)(outgoing).is_err() {
                return finish(live_tool_error(codes::FAILED, "Aiden's window is not available."));
            }
            let cancel_sent = Arc::new(AtomicBool::new(false));
            let send_cancel = {
                let inner = Arc::clone(&inner);
                let request_id = request_id.clone();
                let cancel_sent = Arc::clone(&cancel_sent);
                Arc::new(move || {
                    // A signal that outlives the request must not cancel one already answered.
                    let pending = inner.pending.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&request_id);
                    if pending && !cancel_sent.swap(true, Ordering::SeqCst) {
                        drop((inner.send_to_renderer)(LiveRendererToolOutgoing::ToolCancel {
                            session_id: inner.session_id.clone(),
                            request_id: request_id.clone(),
                        }));
                    }
                })
            };
            if let Some(signal) = &signal {
                let send_cancel = Arc::clone(&send_cancel);
                signal.on_abort(move || send_cancel());
            }
            let timeout = tokio::time::sleep(Duration::from_millis(inner.timeout_ms));
            tokio::pin!(timeout);
            let mut rx = rx;
            let outcome: Result<Value, Value> = match &signal {
                Some(signal) => {
                    tokio::select! {
                        biased;
                        answer = &mut rx => Ok(answer.unwrap_or_else(|_| live_tool_error(codes::CANCELLED, "The Live session ended."))),
                        _ = timeout => Err(live_tool_error(codes::TIMEOUT, "Aiden's window did not answer in time.")),
                        _ = signal.cancelled() => Err(live_tool_error(codes::CANCELLED, "The request was cancelled.")),
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        answer = &mut rx => Ok(answer.unwrap_or_else(|_| live_tool_error(codes::CANCELLED, "The Live session ended."))),
                        _ = timeout => Err(live_tool_error(codes::TIMEOUT, "Aiden's window did not answer in time.")),
                    }
                }
            };
            match outcome {
                Ok(response) => finish(response),
                Err(fallback) => {
                    send_cancel();
                    if !options.mutating {
                        return finish(fallback);
                    }
                    match tokio::time::timeout(Duration::from_millis(inner.cancel_grace_ms), &mut rx).await {
                        Ok(Ok(response)) => {
                            let cancelled_there =
                                response.get("error").and_then(|error| error.get("code")).and_then(Value::as_str)
                                    == Some(codes::CANCELLED);
                            let response = if !cancelled_there {
                                let mut object = response.as_object().cloned().unwrap_or_default();
                                object.insert("committed", Value::from(true));
                                Value::Object(object)
                            } else {
                                response
                            };
                            finish(response)
                        }
                        Ok(Err(_)) | Err(_) => finish(live_tool_outcome_unknown()),
                    }
                }
            }
        })
    }

    /// Delivers the window's answer; false when the request is unknown or settled.
    pub fn resolve(&self, request_id: &str, response: &Value) -> bool {
        let sender = self.inner.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(request_id);
        let Some(sender) = sender else { return false };
        let response = if response.is_object() {
            response.clone()
        } else {
            live_tool_error(codes::FAILED, "Aiden's window sent an invalid result.")
        };
        drop(sender.send(response));
        true
    }

    /// Ends every pending request.
    pub fn close(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let senders: Vec<oneshot::Sender<Value>> =
            self.inner.pending.lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, s)| s).collect();
        for sender in senders {
            drop(sender.send(live_tool_error(codes::CANCELLED, "The Live session ended.")));
        }
    }
}
