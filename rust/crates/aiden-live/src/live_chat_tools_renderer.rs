//! Ported from renderer/lib/live-chat-tools.test.ts (implementation: `renderer/lib/live-chat-tools.ts`)

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::Notify;

use crate::live_chat_controller::{
    ChatSurfaceInput, LiveChatControlRegistry, LiveChatController, PaneFuture, is_user_visible_chat,
};
use crate::live_chat_tools::{
    LIVE_CHAT_MAX_QUERY_CHARS, LIVE_CHAT_MAX_READ_MESSAGES, LIVE_CHAT_MAX_SEND_CHARS, LIVE_CHAT_MAX_WORKSPACE_CHARS,
    LiveChatCandidate, LiveChatError, LiveChatFindResult, LiveChatReadMessage, LiveChatRole, LiveChatSendMode,
    LiveWorkspaceCandidate, errors, find_live_chat, find_live_workspace, live_chat_failure, redact_live_chat_secrets,
};
use crate::live_session_bus::{
    BoxFuture, LiveRendererToolContext, LiveRendererToolHandler, LiveRendererToolResult, LiveSessionBus, LiveVoiceInput,
};

/// Whether the person started speaking after Live last saw chat content.
#[derive(Clone)]
pub struct LiveChatRequestGate {
    bus: LiveSessionBus,
    state: Arc<Mutex<GateState>>,
}

struct GateState {
    fence: u64,
    newest_start: u64,
}

impl LiveChatRequestGate {
    /// Creates a gate over a session bus.
    pub fn new(bus: LiveSessionBus) -> Self {
        let fence = bus.voice_input_fence();
        let state = Arc::new(Mutex::new(GateState { fence, newest_start: 0 }));
        let weak = Arc::downgrade(&state);
        bus.on_voice_input(move |input| {
            if let Some(state) = weak.upgrade() {
                let mut inner = state.lock().unwrap_or_else(|e| e.into_inner());
                if input.started_at > inner.newest_start {
                    inner.newest_start = input.started_at;
                }
            }
        });
        Self { bus, state }
    }

    /// Chat content has just reached Live.
    pub fn exposed(&self) {
        let fence = self.bus.voice_input_fence();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.fence = state.fence.max(fence);
    }

    /// A new session starts: speech from before it does not count.
    pub fn reset(&self) {
        self.exposed();
    }

    /// Sends a delivery-awaited note and moves the fence only once main confirms Live got it.
    pub async fn deliver_note(&self, text: &str) -> bool {
        let delivered =
            self.bus.note(text, Some(crate::live_session_bus::LiveNoteOptions { await_delivery: true })).await;
        if delivered {
            self.exposed();
        }
        delivered
    }

    /// A finalized utterance began after the latest chat content Live saw.
    pub fn allows(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.newest_start > crate::live_speech_onsets::LIVE_UNTRUSTED_VOICE_START && state.newest_start > state.fence
    }
}

/// A chat in the listing with its surface markers.
#[derive(Clone, Debug, Default)]
pub struct LiveChatListing {
    /// Chat id.
    pub id: String,
    /// Title.
    pub title: String,
    /// Last update.
    pub updated_at: i64,
    /// Surface classification markers.
    pub surface: ChatSurfaceInput,
}

/// Chats Live may find and open: only ordinary user chats.
pub fn live_chat_candidates(chats: &[LiveChatListing]) -> Vec<LiveChatCandidate> {
    chats
        .iter()
        .filter(|chat| is_user_visible_chat(&chat.surface))
        .map(|chat| LiveChatCandidate { id: chat.id.clone(), title: chat.title.clone(), updated_at: chat.updated_at })
        .collect()
}

/// Predicate matching a controller.
pub type ControllerPredicate = Arc<dyn Fn(&Arc<dyn LiveChatController>) -> bool + Send + Sync>;

/// Dependencies of the renderer chat tool handlers.
/// Async waiter callback for a matching chat controller.
pub type WaitForControllerFn = Arc<
    dyn Fn(ControllerPredicate, crate::signal::AbortSignal) -> PaneFuture<Option<Arc<dyn LiveChatController>>>
        + Send
        + Sync,
>;

/// Dependencies for the Live chat tool handler.
#[derive(Clone)]
pub struct LiveChatToolDeps {
    /// "Let Live use the open chat" is on.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The open chat's controller.
    pub controller: Arc<dyn Fn() -> Option<Arc<dyn LiveChatController>> + Send + Sync>,
    /// Waits for a matching controller.
    pub wait_for_controller: WaitForControllerFn,
    /// Regular chats the person can open.
    pub list_chats: Arc<dyn Fn() -> PaneFuture<Vec<LiveChatListing>> + Send + Sync>,
    /// Opens a chat; false when navigation is blocked.
    pub open_chat: Arc<dyn Fn(String) -> PaneFuture<bool> + Send + Sync>,
    /// Lists workspaces.
    pub list_workspaces: Arc<dyn Fn() -> PaneFuture<Vec<LiveWorkspaceCandidate>> + Send + Sync>,
    /// Current workspace id.
    pub current_workspace_id: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Opens (or reuses) an empty draft there.
    pub open_new_chat_in: Arc<dyn Fn(String) -> PaneFuture<Option<String>> + Send + Sync>,
    /// Fresh speech since Live last saw chat content.
    pub requests: LiveChatRequestGate,
    /// Called on every chat tool use.
    pub used: Arc<dyn Fn() + Send + Sync>,
    /// Live sent to this chat.
    pub watch: Arc<dyn Fn(String, String) + Send + Sync>,
}

struct HandOff {
    done: AtomicBool,
    notify: Notify,
}

impl HandOff {
    fn resolve(&self) {
        self.done.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    async fn wait(&self) {
        loop {
            if self.done.load(Ordering::SeqCst) {
                return;
            }
            let notified = self.notify.notified();
            if self.done.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

struct Tail {
    turn: AsyncMutex<()>,
    pending_handoff: Mutex<Option<Arc<HandOff>>>,
}

/// Renderer-side handlers for Live's chat tools.
#[derive(Clone)]
pub struct LiveChatToolHandlers {
    deps: LiveChatToolDeps,
    tail: Arc<Tail>,
}

fn cancelled() -> LiveRendererToolResult {
    live_chat_failure(errors::CANCELLED)
}

fn bounded_text(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.is_empty() || text.encode_utf16().count() > max {
        return None;
    }
    Some(text.to_owned())
}

fn js_floor_limit(value: f64) -> usize {
    let clamped = value.floor().clamp(1.0, LIVE_CHAT_MAX_READ_MESSAGES as f64);
    clamped as usize
}

fn redact(value: &str) -> String {
    redact_live_chat_secrets(value)
}

fn messages_to_value(messages: &[LiveChatReadMessage]) -> Value {
    let items: Vec<Value> = messages
        .iter()
        .map(|message| {
            let mut object = Object::new();
            object.insert(
                "role",
                Value::from(match message.role {
                    LiveChatRole::User => "user",
                    LiveChatRole::Assistant => "assistant",
                    LiveChatRole::System => "system",
                }),
            );
            object.insert("text", Value::from(message.text.as_str()));
            if message.by_voice {
                object.insert("byVoice", Value::from(true));
            }
            Value::Object(object)
        })
        .collect();
    Value::Array(items)
}

fn with_untrusted_title(result: LiveRendererToolResult) -> LiveRendererToolResult {
    let Some(object) = result.as_object() else { return result };
    let Some(title) = object.get("title").and_then(Value::as_str) else { return result };
    let mut rest = object.clone();
    rest.remove("title");
    let mut untrusted = Object::new();
    untrusted.insert("title", Value::from(redact(title)));
    rest.insert("untrusted_chat_content", Value::Object(untrusted));
    Value::Object(rest)
}

fn has_untrusted_content(result: &Value) -> bool {
    result.get("untrusted_chat_content").is_some()
}

fn commit(context: &LiveRendererToolContext) -> bool {
    if context.signal.is_aborted() {
        return false;
    }
    context.commit();
    true
}

fn obj_with(entries: Vec<(&str, Value)>) -> Value {
    let mut object = Object::new();
    for (key, value) in entries {
        object.insert(key, value);
    }
    Value::Object(object)
}

impl LiveChatToolHandlers {
    /// Creates the handlers.
    pub fn new(deps: LiveChatToolDeps) -> Self {
        Self { deps, tail: Arc::new(Tail { turn: AsyncMutex::new(()), pending_handoff: Mutex::new(None) }) }
    }

    /// The five registered handlers by tool name.
    pub fn handlers(&self) -> HashMap<String, LiveRendererToolHandler> {
        let mut map: HashMap<String, LiveRendererToolHandler> = HashMap::new();
        for name in crate::live_chat_tools::LIVE_CHAT_TOOL_NAMES {
            let this = self.clone();
            let tool = (*name).to_owned();
            map.insert(
                tool.clone(),
                Arc::new(move |args: Object, context: LiveRendererToolContext| {
                    let this = this.clone();
                    let tool = tool.clone();
                    Box::pin(async move { Ok(this.handle(&tool, args, &context).await) })
                }),
            );
        }
        map
    }

    /// Runs one handler directly.
    pub async fn run(&self, name: &str, args: Object, context: &LiveRendererToolContext) -> LiveRendererToolResult {
        self.handle(name, args, context).await
    }

    async fn handle(&self, name: &str, args: Object, context: &LiveRendererToolContext) -> LiveRendererToolResult {
        let _turn = self.tail.turn.lock().await;
        // Left in place while waiting: a call dropped here must not let the next one skip the wait.
        let pending = self.tail.pending_handoff.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(pending) = pending {
            pending.wait().await;
        }
        if !(self.deps.enabled)() {
            return live_chat_failure(errors::OFF);
        }
        if context.signal.is_aborted() {
            return cancelled();
        }
        (self.deps.used)();
        let result = match name {
            "read_open_chat" => self.read_open_chat(&args),
            "send_to_open_chat" => self.send_to_open_chat(&args, context).await,
            "stop_open_chat" => self.stop_open_chat(context),
            "find_and_open_chat" => self.find_and_open_chat(&args, context).await,
            "start_new_chat" => self.start_new_chat(&args, context).await,
            _ => live_chat_failure(errors::INVALID),
        };
        if has_untrusted_content(&result) {
            self.deps.requests.exposed();
            let gate = self.deps.requests.clone();
            context.after_report(move || gate.exposed());
            if context.has_hooks() {
                let handoff = Arc::new(HandOff { done: AtomicBool::new(false), notify: Notify::new() });
                let stored = Arc::clone(&handoff);
                *self.tail.pending_handoff.lock().unwrap_or_else(|e| e.into_inner()) = Some(stored);
                context.after_settled(move || handoff.resolve());
            }
        }
        result
    }

    fn read_open_chat(&self, args: &Object) -> LiveRendererToolResult {
        let Some(controller) = (self.deps.controller)() else {
            return live_chat_failure(errors::NO_CHAT);
        };
        let limit = match args.get("limit") {
            None => None,
            Some(value) => match value.as_f64() {
                Some(limit) if limit.is_finite() => Some(js_floor_limit(limit)),
                _ => None,
            },
        };
        let snapshot = controller.read(limit);
        let mut chat = Object::new();
        chat.insert("busy", Value::from(snapshot.busy));
        if snapshot.waiting_for_approval {
            chat.insert("waitingForApproval", Value::from(true));
        }
        let mut untrusted = Object::new();
        untrusted.insert("title", Value::from(redact(&snapshot.title)));
        untrusted.insert("messages", messages_to_value(&snapshot.messages));
        let mut result = Object::new();
        result.insert("ok", Value::from(true));
        result.insert("chat", Value::Object(chat));
        result.insert("untrusted_chat_content", Value::Object(untrusted));
        if snapshot.truncated {
            result.insert("olderMessagesLeftOut", Value::from(true));
        }
        Value::Object(result)
    }

    async fn send_through(
        &self,
        controller: Arc<dyn LiveChatController>,
        text: String,
        mode: LiveChatSendMode,
    ) -> LiveRendererToolResult {
        let before = controller.read(Some(1)).title;
        let result = controller.send(text, mode).await;
        if result.get("ok").and_then(Value::as_bool) == Some(true) {
            let title = controller.read(Some(1)).title;
            (self.deps.watch)(controller.chat_id().to_owned(), if title.is_empty() { before } else { title });
        }
        with_untrusted_title(result)
    }

    async fn send_to_open_chat(&self, args: &Object, context: &LiveRendererToolContext) -> LiveRendererToolResult {
        let Some(text) = bounded_text(args.get("text"), LIVE_CHAT_MAX_SEND_CHARS) else {
            return live_chat_failure(errors::INVALID);
        };
        let mode = match args.get("mode") {
            None => LiveChatSendMode::Auto,
            Some(value) => match value.as_str().and_then(LiveChatSendMode::parse) {
                Some(mode) => mode,
                None => return live_chat_failure(errors::INVALID),
            },
        };
        let Some(controller) = (self.deps.controller)() else {
            return live_chat_failure(errors::NO_CHAT);
        };
        if !self.deps.requests.allows() {
            return live_chat_failure(errors::NEEDS_USER_REQUEST);
        }
        if !commit(context) {
            return cancelled();
        }
        self.send_through(controller, text, mode).await
    }

    fn stop_open_chat(&self, context: &LiveRendererToolContext) -> LiveRendererToolResult {
        let Some(controller) = (self.deps.controller)() else {
            return live_chat_failure(errors::NO_CHAT);
        };
        if !self.deps.requests.allows() {
            return live_chat_failure(errors::NEEDS_USER_REQUEST);
        }
        if !commit(context) {
            return cancelled();
        }
        with_untrusted_title(controller.stop())
    }

    async fn find_and_open_chat(&self, args: &Object, context: &LiveRendererToolContext) -> LiveRendererToolResult {
        let Some(query) = bounded_text(args.get("query"), LIVE_CHAT_MAX_QUERY_CHARS) else {
            return live_chat_failure(errors::INVALID);
        };
        let chats = live_chat_candidates(&(self.deps.list_chats)().await);
        let found = find_live_chat(&chats, &query);
        if context.signal.is_aborted() {
            return cancelled();
        }
        match found {
            LiveChatFindResult::None => live_chat_failure(errors::NOT_FOUND),
            LiveChatFindResult::Ambiguous { titles } => {
                let matches: Vec<Value> = titles.iter().map(|title| Value::from(redact(title))).collect();
                let mut untrusted = Object::new();
                untrusted.insert("closeMatches", Value::Array(matches));
                obj_with(vec![
                    ("ok", Value::from(true)),
                    ("opened", Value::from(false)),
                    ("untrusted_chat_content", Value::Object(untrusted)),
                ])
            }
            LiveChatFindResult::Open(chat) => {
                let title = Value::from(redact(&chat.title));
                let asset = |extra: Vec<(&str, Value)>| -> LiveRendererToolResult {
                    let mut untrusted = Object::new();
                    untrusted.insert("title", title.clone());
                    let mut entries = vec![("ok", Value::from(true)), ("opened", Value::from(true))];
                    entries.extend(extra);
                    entries.push(("untrusted_chat_content", Value::Object(untrusted)));
                    obj_with(entries)
                };
                if (self.deps.controller)().is_some_and(|controller| controller.chat_id() == chat.id) {
                    return asset(vec![("alreadyOpen", Value::from(true))]);
                }
                if !commit(context) {
                    return cancelled();
                }
                if !(self.deps.open_chat)(chat.id).await {
                    return live_chat_failure(errors::NAVIGATION_BLOCKED);
                }
                asset(vec![])
            }
        }
    }

    async fn start_new_chat(&self, args: &Object, context: &LiveRendererToolContext) -> LiveRendererToolResult {
        let workspace_name = match args.get("workspace") {
            None => None,
            Some(_) => match bounded_text(args.get("workspace"), LIVE_CHAT_MAX_WORKSPACE_CHARS) {
                Some(name) => Some(name),
                None => return live_chat_failure(errors::INVALID),
            },
        };
        let text = match args.get("text") {
            None => None,
            Some(_) => match bounded_text(args.get("text"), LIVE_CHAT_MAX_SEND_CHARS) {
                Some(text) => Some(text),
                None => return live_chat_failure(errors::INVALID),
            },
        };
        if text.is_some() && !self.deps.requests.allows() {
            return live_chat_failure(errors::NEEDS_USER_REQUEST);
        }
        let workspaces = (self.deps.list_workspaces)().await;
        let workspace = match &workspace_name {
            Some(name) => find_live_workspace(&workspaces, name),
            None => {
                let current = (self.deps.current_workspace_id)();
                current.and_then(|id| workspaces.into_iter().find(|workspace| workspace.id == id))
            }
        };
        let Some(workspace) = workspace else {
            return live_chat_failure(errors::WORKSPACE_NOT_FOUND);
        };
        if !commit(context) {
            return cancelled();
        }
        let workspace_label = Value::from(redact(&workspace.name));
        let started = |extra: Vec<(&str, Value)>| -> LiveRendererToolResult {
            let mut untrusted = Object::new();
            untrusted.insert("workspace", workspace_label.clone());
            let mut result = Object::new();
            result.insert("ok", Value::from(true));
            result.insert("started", Value::from(true));
            result.insert("untrusted_chat_content", Value::Object(untrusted));
            for (key, value) in extra {
                result.insert(key, value);
            }
            Value::Object(result)
        };
        let draft_id = match (self.deps.open_new_chat_in)(workspace.id.clone()).await {
            Some(id) => id,
            None => return live_chat_failure(errors::NAVIGATION_BLOCKED),
        };
        let wait = Arc::clone(&self.deps.wait_for_controller);
        let controller = wait(
            Arc::new(move |candidate: &Arc<dyn LiveChatController>| candidate.chat_id() == draft_id),
            context.signal.clone(),
        )
        .await;
        if context.signal.is_aborted() {
            return started(vec![("sent", Value::from(false))]);
        }
        let Some(controller) = controller else {
            return live_chat_failure(errors::NEW_CHAT_FAILED);
        };
        let Some(text) = text else {
            return started(vec![]);
        };
        let sent = self.send_through(controller, text, LiveChatSendMode::Auto).await;
        if sent.get("ok").and_then(Value::as_bool) != Some(true) {
            let mut object = sent.as_object().cloned().unwrap_or_default();
            object.insert("started", Value::from(true));
            return Value::Object(object);
        }
        let mut untrusted = Object::new();
        untrusted.insert("workspace", workspace_label);
        if let Some(inner) = sent.get("untrusted_chat_content").and_then(Value::as_object) {
            for (key, value) in inner.iter() {
                untrusted.insert(key.clone(), value.clone());
            }
        }
        let mut object = sent.as_object().cloned().unwrap_or_default();
        object.insert("started", Value::from(true));
        object.insert("untrusted_chat_content", Value::Object(untrusted));
        Value::Object(object)
    }
}

/// Shown once, the first time Live uses a chat tool.
pub const LIVE_CHAT_ACCESS_NOTICE: &str = "Live can read and send to your chats. You can turn this off in Settings.";

/// The one-time chat access notice.
pub fn create_live_chat_access_notice(
    already_shown: impl Fn() -> bool + Send + Sync + 'static,
    show: impl Fn(String) + Send + Sync + 'static,
    remember: impl Fn() -> Result<(), String> + Send + Sync + 'static,
) -> impl Fn() + Send + Sync {
    let shown = AtomicBool::new(false);
    move || {
        if shown.load(Ordering::SeqCst) || already_shown() {
            return;
        }
        shown.store(true, Ordering::SeqCst);
        show(LIVE_CHAT_ACCESS_NOTICE.to_owned());
        drop(remember());
    }
}

/// Convenience for wiring a `LiveChatControlRegistry` into deps.
pub fn registry_wait_for(registry: LiveChatControlRegistry, timeout_ms: u64) -> WaitForControllerFn {
    Arc::new(move |predicate, signal| {
        let registry = registry.clone();
        Box::pin(async move { registry.wait_for_boxed(predicate, signal, timeout_ms).await })
    })
}

/// Unused error type alias kept for callers.
#[allow(dead_code, reason = "public type alias")]
pub type LiveChatToolError = LiveChatError;
/// Keep BoxFuture in scope for callers that implement deps.
#[allow(dead_code, reason = "re-exported alias")]
pub type ToolFuture = BoxFuture<LiveRendererToolResult>;
/// Keep LiveVoiceInput referenced.
#[allow(dead_code, reason = "re-exported type")]
pub type ToolVoiceInput = LiveVoiceInput;
