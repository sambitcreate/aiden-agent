//! Ported from renderer/lib/live-session-bus.test.ts (implementation: `renderer/lib/live-session-bus.ts`)

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};

use crate::signal::AbortSignal;

/// A renderer tool result (object).
pub type LiveRendererToolResult = Value;

/// Boxed future used by the transport seam.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Options for a note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveNoteOptions {
    /// Resolve only once main has handed this note to Live.
    pub await_delivery: bool,
}

/// The renderer-to-main transport seam.
pub trait LiveSessionTransport: Send + Sync {
    /// Sends one tool result for a session.
    fn tool_result(&self, session_id: String, request_id: String, response: LiveRendererToolResult) -> BoxFuture<bool>;
    /// Sends a spoken-update note for a session.
    fn note(&self, session_id: String, text: String, options: LiveNoteOptions) -> BoxFuture<bool>;
}

/// The context handed to a renderer-side tool handler.
#[derive(Clone)]
pub struct LiveRendererToolContext {
    /// Session id.
    pub session_id: String,
    /// Aborted when main cancels the request or the session changes.
    pub signal: AbortSignal,
    hooks: bool,
    inner: Arc<Mutex<ContextInner>>,
}

impl LiveRendererToolContext {
    /// A direct context, as tests or non-bus callers build (no delivery hooks).
    pub fn direct(session_id: &str, signal: AbortSignal) -> Self {
        Self {
            session_id: session_id.to_owned(),
            signal,
            hooks: false,
            inner: Arc::new(Mutex::new(ContextInner::default())),
        }
    }
}

#[derive(Default)]
struct ContextInner {
    controller: crate::signal::AbortController,
    committed: bool,
    reported: bool,
    after_report: Vec<Arc<dyn Fn() + Send + Sync>>,
    after_settled: Vec<Arc<dyn Fn() + Send + Sync>>,
}

impl LiveRendererToolContext {
    /// The handler is about to carry the action out.
    pub fn commit(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).committed = true;
    }

    /// Whether [`Self::commit`] was called.
    pub fn is_committed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).committed
    }

    /// Whether this context carries bus delivery hooks.
    pub fn has_hooks(&self) -> bool {
        self.hooks
    }

    /// Runs `listener` once the result has been handed to main.
    pub fn after_report(&self, listener: impl Fn() + Send + Sync + 'static) {
        if self.hooks {
            self.inner.lock().unwrap_or_else(|e| e.into_inner()).after_report.push(Arc::new(listener));
        }
    }

    /// Runs `listener` once the bus is done with this result.
    pub fn after_settled(&self, listener: impl Fn() + Send + Sync + 'static) {
        if self.hooks {
            self.inner.lock().unwrap_or_else(|e| e.into_inner()).after_settled.push(Arc::new(listener));
        }
    }
}

/// Handler for one renderer-side Live tool.
pub type LiveRendererToolHandler =
    Arc<dyn Fn(Object, LiveRendererToolContext) -> BoxFuture<Result<LiveRendererToolResult, String>> + Send + Sync>;

/// One finalized utterance from the user's microphone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveVoiceInput {
    /// Monotonic id.
    pub id: u64,
    /// Start mark taken when the utterance's first fragment arrived.
    pub started_at: u64,
    /// Transcribed text.
    pub text: String,
}

/// One tool request from main.
#[derive(Clone, Debug)]
pub struct LiveToolRequest {
    /// Session id.
    pub session_id: String,
    /// Request id.
    pub request_id: String,
    /// Tool name.
    pub name: String,
    /// Arguments.
    pub args: Object,
}

type VoiceListener = Arc<dyn Fn(LiveVoiceInput) + Send + Sync>;
type SessionListener = Arc<dyn Fn(Option<String>) + Send + Sync>;
type FenceListener = Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Default)]
struct BusState {
    session_id: Option<String>,
    transport: Option<Arc<dyn LiveSessionTransport>>,
    session_listeners: Vec<(u64, SessionListener)>,
    voice_listeners: Vec<(u64, VoiceListener)>,
    fence_listeners: Vec<(u64, FenceListener)>,
    tools: HashMap<String, LiveRendererToolHandler>,
    in_flight: HashMap<String, Arc<Mutex<ContextInner>>>,
    next_listener: u64,
    last_voice_input_id: u64,
    last_voice_start: u64,
}

/// Renderer seam for Aiden Live sessions, tools, and voice inputs.
#[derive(Clone, Default)]
pub struct LiveSessionBus {
    state: Arc<Mutex<BusState>>,
}

fn tool_error(code: &str, message: &str) -> LiveRendererToolResult {
    Value::from(serde_json::json!({
        "ok": false,
        "error": { "code": code, "message": message }
    }))
}

impl LiveSessionBus {
    /// Creates an empty bus.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current session id.
    pub fn current_session_id(&self) -> Option<String> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).session_id.clone()
    }

    /// Called by the Live hook whenever its session starts or ends.
    pub fn set_session(&self, session_id: Option<String>, transport: Option<Arc<dyn LiveSessionTransport>>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next_transport = if session_id.is_some() { transport } else { None };
        let same_transport = match (&state.transport, &next_transport) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if state.session_id == session_id && same_transport {
            return;
        }
        // Abort listeners run inside `abort` and may use the bus, so they wait for the lock's release.
        let mut ended = Vec::new();
        if state.session_id != session_id {
            ended.extend(state.in_flight.drain().map(|(_, entry)| entry));
        }
        state.session_id = session_id.clone();
        state.transport = next_transport;
        let listeners: Vec<SessionListener> = state.session_listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
        drop(state);
        for entry in ended {
            let controller = entry.lock().unwrap_or_else(|e| e.into_inner()).controller.clone();
            controller.abort();
        }
        for listener in listeners {
            listener(session_id.clone());
        }
    }

    /// Subscribes to session changes.
    pub fn on_session(&self, listener: impl Fn(Option<String>) + Send + Sync + 'static) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_listener += 1;
        let id = state.next_listener;
        state.session_listeners.push((id, Arc::new(listener)));
        id
    }

    /// Subscribes to finalized voice inputs.
    pub fn on_voice_input(&self, listener: impl Fn(LiveVoiceInput) + Send + Sync + 'static) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_listener += 1;
        let id = state.next_listener;
        state.voice_listeners.push((id, Arc::new(listener)));
        id
    }

    /// Subscribes to fence marks.
    pub fn on_voice_input_fence(&self, listener: impl Fn(u64) + Send + Sync + 'static) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_listener += 1;
        let id = state.next_listener;
        state.fence_listeners.push((id, Arc::new(listener)));
        id
    }

    /// Removes a listener by id.
    pub fn remove_listener(&self, id: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.session_listeners.retain(|(i, _)| *i != id);
        state.voice_listeners.retain(|(i, _)| *i != id);
        state.fence_listeners.retain(|(i, _)| *i != id);
    }

    /// Lets go of every listener, tool handler and the session's transport. They hold the parts of
    /// Live that hold this bus, so a closing app calls it last.
    pub fn close(&self) {
        let closed = std::mem::take(&mut *self.state.lock().unwrap_or_else(|e| e.into_inner()));
        // Outside the lock: a dropped part may use the bus.
        drop(closed);
    }

    /// Latest voice input id seen so far.
    pub fn latest_voice_input_id(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last_voice_input_id
    }

    /// Called on an utterance's first fragment.
    pub fn begin_voice_input(&self) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_voice_start += 1;
        state.last_voice_start
    }

    /// Latest start mark; speech that begins after this has a larger `started_at`.
    pub fn voice_input_fence(&self) -> u64 {
        let (fence, listeners) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let fence = state.last_voice_start;
            let listeners: Vec<FenceListener> = state.fence_listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
            (fence, listeners)
        };
        for listener in listeners {
            listener(fence);
        }
        fence
    }

    /// Publishes a finished utterance; without a start mark it counts as starting now.
    pub fn publish_voice_input(&self, text: &str, started_at: Option<u64>) -> LiveVoiceInput {
        let (input, listeners) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.last_voice_input_id += 1;
            let started_at = match started_at {
                Some(value) => value,
                None => {
                    state.last_voice_start += 1;
                    state.last_voice_start
                }
            };
            let input = LiveVoiceInput { id: state.last_voice_input_id, started_at, text: text.to_owned() };
            let listeners: Vec<VoiceListener> = state.voice_listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
            (input, listeners)
        };
        for listener in listeners {
            listener(input.clone());
        }
        input
    }

    /// Sends a short spoken-update note to Live; false when no session or it was dropped.
    pub async fn note(&self, text: &str, options: Option<LiveNoteOptions>) -> bool {
        let (session_id, transport) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (state.session_id.clone(), state.transport.clone())
        };
        let (Some(session_id), Some(transport)) = (session_id, transport) else {
            return false;
        };
        transport.note(session_id, text.to_owned(), options.unwrap_or_default()).await
    }

    /// Registers the window-side handler for one Live tool; returns an unregister closure.
    pub fn register_tool(&self, name: &str, handler: LiveRendererToolHandler) -> Arc<dyn Fn() + Send + Sync> {
        let state = Arc::clone(&self.state);
        let name_owned = name.to_owned();
        state.lock().unwrap_or_else(|e| e.into_inner()).tools.insert(name_owned.clone(), Arc::clone(&handler));
        Arc::new(move || {
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = state.tools.get(&name_owned)
                && Arc::ptr_eq(existing, &handler)
            {
                state.tools.remove(&name_owned);
            }
        })
    }

    /// Whether a tool handler is registered.
    pub fn has_tool(&self, name: &str) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tools.contains_key(name)
    }

    /// Runs one tool request from main and reports its result exactly once.
    pub async fn run_tool_request(&self, request: LiveToolRequest) {
        self.start_tool_request(request).await;
    }

    /// [`Self::run_tool_request`] for a caller that spawns the work: the request counts as in
    /// flight from this call, so [`Self::cancel_tool_request`] reaches it even before the returned
    /// future first runs, and a request cancelled by then never reaches its handler.
    pub fn start_tool_request(&self, request: LiveToolRequest) -> BoxFuture<()> {
        let (transport, handler, entry) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(transport) = state.transport.clone() else { return Box::pin(async {}) };
            if state.session_id.as_deref() != Some(request.session_id.as_str()) {
                return Box::pin(async {});
            }
            let handler = state.tools.get(&request.name).cloned();
            let entry = Arc::new(Mutex::new(ContextInner::default()));
            state.in_flight.insert(request.request_id.clone(), Arc::clone(&entry));
            (transport, handler, entry)
        };
        let bus = self.clone();
        Box::pin(async move { bus.finish_tool_request(request, transport, handler, entry).await })
    }

    async fn finish_tool_request(
        &self,
        request: LiveToolRequest,
        transport: Arc<dyn LiveSessionTransport>,
        handler: Option<LiveRendererToolHandler>,
        entry: Arc<Mutex<ContextInner>>,
    ) {
        let context = LiveRendererToolContext {
            session_id: request.session_id.clone(),
            signal: entry.lock().unwrap_or_else(|e| e.into_inner()).controller.signal(),
            hooks: true,
            inner: entry.clone(),
        };
        if context.signal.is_aborted() {
            return;
        }
        let response = match handler {
            Some(handler) => match handler(request.args.clone(), context.clone()).await {
                Ok(response) => response,
                Err(_) => tool_error("tool_failed", "The action could not finish."),
            },
            None => tool_error("tool_unavailable", "That part of Aiden is not open right now."),
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let same = state.in_flight.get(&request.request_id).is_some_and(|e| Arc::ptr_eq(e, &entry));
            if same {
                state.in_flight.remove(&request.request_id);
            }
        }
        let (committed, reported, after_report, after_settled) = {
            let inner = context.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.committed, inner.reported, inner.after_report.clone(), inner.after_settled.clone())
        };
        let abort = entry.lock().unwrap_or_else(|e| e.into_inner()).controller.signal();
        if !reported
            && !(abort.is_aborted() && !committed)
            && Some(&request.session_id) == self.current_session_id().as_ref()
        {
            context.inner.lock().unwrap_or_else(|e| e.into_inner()).reported = true;
            let accepted =
                transport.tool_result(request.session_id.clone(), request.request_id.clone(), response).await;
            if accepted {
                for listener in after_report {
                    listener();
                }
            }
        }
        for listener in after_settled {
            listener();
        }
    }

    /// Main gave up on a request. A committed one keeps running and reports its real outcome.
    pub fn cancel_tool_request(&self, session_id: &str, request_id: &str) {
        let (controller, transport) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.session_id.as_deref() != Some(session_id) {
                return;
            }
            let Some(entry) = state.in_flight.get(request_id).cloned() else { return };
            let mut inner = entry.lock().unwrap_or_else(|e| e.into_inner());
            let controller = inner.controller.clone();
            if inner.committed || inner.reported {
                drop(inner);
                drop(state);
                controller.abort();
                return;
            }
            inner.reported = true;
            drop(inner);
            state.in_flight.remove(request_id);
            (controller, state.transport.clone())
        };
        controller.abort();
        if let Some(transport) = transport {
            let response = tool_error("cancelled", "The request was cancelled.");
            let session_id = session_id.to_owned();
            let request_id = request_id.to_owned();
            // Events can arrive on a thread with no runtime (a settings change ends Live there).
            crate::assistant_live_controller::tokio_spawn(Box::pin(async move {
                let _ = transport.tool_result(session_id, request_id, response).await;
            }));
        }
    }
}
