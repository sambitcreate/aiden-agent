//! Ported from renderer/main/live-chat-controller.test.ts (implementation: `renderer/main/live-chat-controller.ts`)

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::Value;
use tokio::sync::Notify;

use crate::live_chat_tools::{
    LIVE_CHAT_MAX_READ_MESSAGES, LiveChatReadMessage, LiveChatSendAction, LiveChatSendMode, LiveChatSendState,
    LiveChatTranscriptMessage, decide_live_chat_send, errors, live_chat_failure, live_chat_transcript,
};
use crate::live_session_bus::LiveRendererToolResult;
use crate::signal::AbortSignal;

/// Boxed async result used by pane callbacks.
pub type PaneFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The assistant workspace id.
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// What kind of chat a record is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatSurface {
    /// An ordinary user chat.
    Regular,
    /// The assistant chat.
    Assistant,
    /// A Bot chat.
    Bot,
    /// A feature-owned chat.
    Feature,
    /// An ephemeral chat.
    Ephemeral,
}

/// Input for classifying a chat record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatSurfaceInput {
    /// Workspace id.
    pub workspace_id: Option<String>,
    /// Bot id.
    pub bot_id: Option<String>,
    /// Any present owner marker.
    pub owner: bool,
    /// Ephemeral marker.
    pub ephemeral: bool,
}

/// Classifies a chat record.
pub fn chat_surface(chat: &ChatSurfaceInput) -> ChatSurface {
    if chat.owner {
        return ChatSurface::Feature;
    }
    if chat.bot_id.is_some() {
        return ChatSurface::Bot;
    }
    if chat.workspace_id.as_deref().is_some_and(|id| persisted_chat_workspace_id(Some(id)) == ASSISTANT_WORKSPACE_ID) {
        return ChatSurface::Assistant;
    }
    if chat.ephemeral {
        return ChatSurface::Ephemeral;
    }
    ChatSurface::Regular
}

fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> &str {
    workspace_id.unwrap_or("")
}

/// True for an ordinary user chat.
pub fn is_user_visible_chat(chat: &ChatSurfaceInput) -> bool {
    chat_surface(chat) == ChatSurface::Regular
}

/// Live may use this chat: its record has loaded and it is an ordinary user chat.
pub fn live_chat_reachable(chat: Option<&ChatSurfaceInput>) -> bool {
    chat.is_some_and(is_user_visible_chat)
}

/// The receipt of a steer or queue admission.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatRunInputAdmissionResult {
    /// Admitted into the run.
    pub admitted: bool,
    /// Saved to the transcript.
    pub committed: bool,
    /// Rejection reason (`invalid`, `capacity`, `cancelled`, `run_not_active`).
    pub reason: Option<String>,
    /// Message id.
    pub message_id: Option<String>,
}

/// The transcript entry shape a pane holds.
pub type PaneMessage = LiveChatTranscriptMessage;

/// Async steer callback for a chat pane.
pub type LiveChatSteerFn =
    Arc<dyn Fn(String) -> PaneFuture<Result<Option<ChatRunInputAdmissionResult>, String>> + Send + Sync>;

/// The open chat's state, plus its own send paths.
#[derive(Clone)]
pub struct LiveChatPaneState {
    /// Loaded regular chat.
    pub reachable: bool,
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: Option<String>,
    /// Draft whose first message has not been sent.
    pub is_draft: bool,
    /// Title.
    pub title: String,
    /// Messages.
    pub messages: Vec<PaneMessage>,
    /// A reply is starting or running.
    pub busy: bool,
    /// The running reply takes steering.
    pub steer_available: bool,
    /// The chat has a queue.
    pub queue_available: bool,
    /// Queued messages are waiting.
    pub has_queued: bool,
    /// Queue paused.
    pub queue_paused: bool,
    /// Composer could send.
    pub ready: bool,
    /// First message still saving.
    pub first_sending: bool,
    /// Waiting for approval.
    pub waiting_for_approval: bool,
    /// Composer Send with "By voice"; Err carries the message.
    pub send: Arc<dyn Fn(String) -> PaneFuture<Result<(), String>> + Send + Sync>,
    /// Composer Queue with "By voice".
    pub queue: Arc<dyn Fn(String) -> PaneFuture<Result<(), String>> + Send + Sync>,
    /// Composer Steer; None when no run can take it now.
    pub steer: LiveChatSteerFn,
    /// Composer Stop; false when nothing can stop yet.
    pub stop: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Shows a failure the way the composer would.
    pub show_error: Arc<dyn Fn(String) + Send + Sync>,
}

impl Default for LiveChatPaneState {
    fn default() -> Self {
        Self {
            reachable: false,
            chat_id: String::new(),
            workspace_id: None,
            is_draft: false,
            title: String::new(),
            messages: Vec::new(),
            busy: false,
            steer_available: false,
            queue_available: true,
            has_queued: false,
            queue_paused: false,
            ready: true,
            first_sending: false,
            waiting_for_approval: false,
            send: Arc::new(|_| Box::pin(async { Ok(()) })),
            queue: Arc::new(|_| Box::pin(async { Ok(()) })),
            steer: Arc::new(|_| Box::pin(async { Ok(None) })),
            stop: Arc::new(|| true),
            show_error: Arc::new(|_| {}),
        }
    }
}

impl LiveChatPaneState {
    fn send_state(&self) -> LiveChatSendState {
        LiveChatSendState {
            busy: self.busy,
            steer_available: self.steer_available,
            queue_available: self.queue_available,
            has_queued: self.has_queued,
            queue_paused: self.queue_paused,
        }
    }
}

/// The open chat's controls, as Live's chat tools use them.
pub trait LiveChatController: Send + Sync {
    /// Chat id.
    fn chat_id(&self) -> &str;
    /// Workspace id.
    fn workspace_id(&self) -> Option<&str>;
    /// Draft whose first message has not been sent.
    fn is_draft(&self) -> bool;
    /// Bounded transcript snapshot.
    fn read(&self, limit: Option<usize>) -> LiveChatReadSnapshot;
    /// Sends as the person, marked "By voice".
    fn send(&self, text: String, mode: LiveChatSendMode) -> PaneFuture<LiveRendererToolResult>;
    /// Same as pressing Stop.
    fn stop(&self) -> LiveRendererToolResult;
}

/// What `read` returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveChatReadSnapshot {
    /// Title.
    pub title: String,
    /// Busy.
    pub busy: bool,
    /// Waiting for approval.
    pub waiting_for_approval: bool,
    /// Messages.
    pub messages: Vec<LiveChatReadMessage>,
    /// Older messages left out.
    pub truncated: bool,
}

/// Live's Stop: the composer's Stop, pausing queued follow-ups only if it stopped something.
pub fn stop_for_live(stop: impl Fn() -> bool, mark_stop_requested: impl Fn(), pause_queue: impl Fn()) -> bool {
    let stopped = stop();
    if stopped {
        mark_stop_requested();
        pause_queue();
    }
    stopped
}

const APPEND_RECONCILIATION_REQUIRED_MESSAGE: &str =
    "AIDEN_APPEND_RECONCILIATION_REQUIRED: Message save status is unknown. Reload Aiden before sending again.";
const APPEND_RECONCILIATION_BLOCKED_MESSAGE: &str =
    "AIDEN_APPEND_RECONCILIATION_BLOCKED: Reload Aiden before creating or sending another message.";

/// Whether an error means the append outcome is unknown.
pub fn is_append_reconciliation_required(message: &str) -> bool {
    message.ends_with(APPEND_RECONCILIATION_REQUIRED_MESSAGE)
        || message.ends_with(APPEND_RECONCILIATION_BLOCKED_MESSAGE)
}

/// Composer copy for a steer rejection reason.
pub fn steer_rejection_message(reason: Option<&str>) -> &'static str {
    match reason {
        Some("cancelled") => "Aiden is stopping this response, so it can't take guidance.",
        Some("capacity") => "This response already has the maximum pending guidance. Queue it instead.",
        Some("invalid") => "Steer accepts plain text only.",
        _ => "The current response has ended. Send your message normally.",
    }
}

fn object_error(code: &str, message: &str) -> LiveRendererToolResult {
    Value::from(serde_json::json!({ "ok": false, "error": { "code": code, "message": message } }))
}

struct PaneController {
    read: Arc<dyn Fn() -> LiveChatPaneState + Send + Sync>,
}

impl LiveChatController for PaneController {
    fn chat_id(&self) -> &str {
        // The controller keeps the initial chat id; callers store it alongside.
        ""
    }

    fn workspace_id(&self) -> Option<&str> {
        None
    }

    fn is_draft(&self) -> bool {
        false
    }

    fn read(&self, limit: Option<usize>) -> LiveChatReadSnapshot {
        let state = (self.read)();
        let transcript = live_chat_transcript(&state.messages, limit);
        LiveChatReadSnapshot {
            title: state.title,
            busy: state.busy,
            waiting_for_approval: state.waiting_for_approval,
            messages: transcript.messages,
            truncated: transcript.truncated,
        }
    }

    fn send(&self, text: String, mode: LiveChatSendMode) -> PaneFuture<LiveRendererToolResult> {
        let read = Arc::clone(&self.read);
        Box::pin(async move {
            let state = read();
            if state.first_sending {
                return live_chat_failure(errors::FIRST_SENDING);
            }
            if !state.ready {
                return live_chat_failure(errors::NOT_READY);
            }
            let action = decide_live_chat_send(mode, state.send_state());
            match action {
                LiveChatSendAction::Refuse(error) => live_chat_failure(error),
                LiveChatSendAction::Steer => {
                    let receipt = match (state.steer)(text).await {
                        Ok(receipt) => receipt,
                        Err(_) => {
                            (state.show_error)(errors::STEER_OUTCOME_UNKNOWN.message.to_owned());
                            return live_chat_failure(errors::STEER_OUTCOME_UNKNOWN);
                        }
                    };
                    let Some(receipt) = receipt else {
                        return live_chat_failure(errors::CANNOT_STEER);
                    };
                    if receipt.admitted {
                        return Value::from(serde_json::json!({
                            "ok": true, "status": "steered", "title": state.title
                        }));
                    }
                    if receipt.committed && receipt.reason.as_deref() == Some("invalid") {
                        return live_chat_failure(errors::HOOK_BLOCKED);
                    }
                    if receipt.committed {
                        return Value::from(serde_json::json!({
                            "ok": true, "status": "saved_not_read", "title": state.title
                        }));
                    }
                    object_error("steer_rejected", steer_rejection_message(receipt.reason.as_deref()))
                }
                LiveChatSendAction::Send => match (state.send)(text).await {
                    Ok(()) => {
                        let title = (read)().title;
                        Value::from(serde_json::json!({ "ok": true, "status": "sent", "title": title }))
                    }
                    Err(message) => {
                        if is_append_reconciliation_required(&message) {
                            (state.show_error)(errors::SEND_OUTCOME_UNKNOWN.message.to_owned());
                            live_chat_failure(errors::SEND_OUTCOME_UNKNOWN)
                        } else {
                            let message =
                                if message.is_empty() { errors::SEND_FAILED.message.to_owned() } else { message };
                            (state.show_error)(message);
                            live_chat_failure(errors::SEND_FAILED)
                        }
                    }
                },
                LiveChatSendAction::Queue => match (state.queue)(text).await {
                    Ok(()) => Value::from(serde_json::json!({
                        "ok": true, "status": "queued", "title": state.title
                    })),
                    Err(message) => {
                        if is_append_reconciliation_required(&message) {
                            (state.show_error)(errors::SEND_OUTCOME_UNKNOWN.message.to_owned());
                            live_chat_failure(errors::SEND_OUTCOME_UNKNOWN)
                        } else {
                            let message =
                                if message.is_empty() { errors::SEND_FAILED.message.to_owned() } else { message };
                            (state.show_error)(message);
                            live_chat_failure(errors::SEND_FAILED)
                        }
                    }
                },
            }
        })
    }

    fn stop(&self) -> LiveRendererToolResult {
        let state = (self.read)();
        if !state.busy {
            return live_chat_failure(errors::NOTHING_RUNNING);
        }
        if !(state.stop)() {
            return live_chat_failure(errors::CANNOT_STOP);
        }
        if state.has_queued {
            Value::from(serde_json::json!({
                "ok": true, "status": "stopping", "title": state.title, "queuePaused": true
            }))
        } else {
            Value::from(serde_json::json!({
                "ok": true, "status": "stopping", "title": state.title
            }))
        }
    }
}

/// A controller plus its fixed initial identity.
struct WrappedController {
    initial_chat_id: String,
    initial_workspace_id: Option<String>,
    initial_is_draft: bool,
    inner: PaneController,
}

impl LiveChatController for WrappedController {
    fn chat_id(&self) -> &str {
        &self.initial_chat_id
    }

    fn workspace_id(&self) -> Option<&str> {
        self.initial_workspace_id.as_deref()
    }

    fn is_draft(&self) -> bool {
        self.initial_is_draft
    }

    fn read(&self, limit: Option<usize>) -> LiveChatReadSnapshot {
        self.inner.read(limit)
    }

    fn send(&self, text: String, mode: LiveChatSendMode) -> PaneFuture<LiveRendererToolResult> {
        self.inner.send(text, mode)
    }

    fn stop(&self) -> LiveRendererToolResult {
        self.inner.stop()
    }
}

/// Builds the controller Live's chat tools use from the pane's latest state.
pub fn create_live_chat_controller(
    read: impl Fn() -> LiveChatPaneState + Send + Sync + 'static,
) -> Arc<dyn LiveChatController> {
    let initial = read();
    let read = Arc::new(read);
    Arc::new(WrappedController {
        initial_chat_id: initial.chat_id,
        initial_workspace_id: initial.workspace_id,
        initial_is_draft: initial.is_draft,
        inner: PaneController { read },
    })
}

type Predicate = Arc<dyn Fn(&Arc<dyn LiveChatController>) -> bool + Send + Sync>;

struct RegistryState {
    entry: Option<(u64, Arc<dyn LiveChatController>)>,
    listeners: Vec<(u64, Arc<dyn Fn() + Send + Sync>)>,
    next_owner: u64,
    next_listener: u64,
    notify: Arc<Notify>,
}

impl Default for RegistryState {
    fn default() -> Self {
        Self { entry: None, listeners: Vec::new(), next_owner: 0, next_listener: 0, notify: Arc::new(Notify::new()) }
    }
}

/// The open chat's controller registry; only the last registration is current.
#[derive(Clone, Default)]
pub struct LiveChatControlRegistry {
    state: Arc<Mutex<RegistryState>>,
}

impl LiveChatControlRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a fresh owner token for a registration.
    pub fn owner(&self) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_owner += 1;
        state.next_owner
    }

    /// Registers a controller; returns an unregister closure.
    pub fn register(&self, owner: u64, controller: Arc<dyn LiveChatController>) -> Arc<dyn Fn() + Send + Sync> {
        let state = Arc::clone(&self.state);
        {
            let mut inner = state.lock().unwrap_or_else(|e| e.into_inner());
            inner.entry = Some((owner, controller));
            let listeners: Vec<Arc<dyn Fn() + Send + Sync>> =
                inner.listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
            let notify = Arc::clone(&inner.notify);
            drop(inner);
            for listener in listeners {
                listener();
            }
            notify.notify_waiters();
        }
        Arc::new(move || {
            let mut inner = state.lock().unwrap_or_else(|e| e.into_inner());
            if inner.entry.as_ref().is_some_and(|(current, _)| *current == owner) {
                inner.entry = None;
                let listeners: Vec<Arc<dyn Fn() + Send + Sync>> =
                    inner.listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
                let notify = Arc::clone(&inner.notify);
                drop(inner);
                for listener in listeners {
                    listener();
                }
                notify.notify_waiters();
            }
        })
    }

    /// The current controller.
    pub fn current(&self) -> Option<Arc<dyn LiveChatController>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).entry.as_ref().map(|(_, c)| Arc::clone(c))
    }

    /// Subscribes to changes.
    pub fn subscribe(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_listener += 1;
        let id = state.next_listener;
        state.listeners.push((id, Arc::new(listener)));
        id
    }

    /// Resolves with the first matching controller, or None on timeout or abort.
    pub async fn wait_for(
        &self,
        predicate: impl Fn(&Arc<dyn LiveChatController>) -> bool + Send + Sync + 'static,
        signal: AbortSignal,
        timeout_ms: u64,
    ) -> Option<Arc<dyn LiveChatController>> {
        self.wait_for_boxed(Arc::new(predicate), signal, timeout_ms).await
    }

    /// Same as [`Self::wait_for`] with a pre-boxed predicate.
    pub async fn wait_for_boxed(
        &self,
        predicate: Predicate,
        signal: AbortSignal,
        timeout_ms: u64,
    ) -> Option<Arc<dyn LiveChatController>> {
        if let Some(current) = self.current()
            && predicate(&current)
        {
            return Some(current);
        }
        let state = Arc::clone(&self.state);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let notify = {
                let inner = state.lock().unwrap_or_else(|e| e.into_inner());
                Arc::clone(&inner.notify)
            };
            let notified = notify.notified();
            if let Some(current) = self.current()
                && predicate(&current)
            {
                return Some(current);
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            tokio::select! {
                _ = notified => {}
                _ = signal.cancelled() => return None,
                _ = tokio::time::sleep(deadline - now) => return None,
            }
        }
    }
}

/// Keep the `LIVE_CHAT_MAX_READ_MESSAGES` limit referenced for readers.
pub const _READ_LIMIT: usize = LIVE_CHAT_MAX_READ_MESSAGES;
