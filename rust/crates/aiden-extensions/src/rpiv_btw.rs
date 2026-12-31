//! Port of `main/services/rpiv-btw/{context,operation-registry,service-core,service}.ts`:
//! ephemeral `/btw` side-question context builder, concurrency/cancellation registry, and service.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_agent_runtime::harness_context::{GenerationContextOptions, compact_generation_context};
use aiden_agent_runtime::side_call_prefix::{
    SideCallContinuationOptions, SideCallContinuationRequestOptions, SideCallPrefix, one_off_call_options,
    side_call_continuation, side_call_model_key,
};
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, Content, Context, Message, MessageContent, Model, SimpleStreamOptions,
    StopReason, TextContent, TranscriptContext, Usage, UserMessage,
};
use async_trait::async_trait;
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use crate::btw_shared::{
    BTW_ANSWER_CODE_POINTS, BTW_CONTEXT_BYTES, BTW_CONTEXT_MESSAGES, BTW_HISTORY_BYTES, BTW_HISTORY_TURNS,
    BTW_LIFECYCLE_SETTLE_GRACE_MS, BTW_QUESTION_BYTES, BTW_QUESTION_CODE_POINTS, BTW_TIMEOUT_MS, BtwEventPayload,
    BtwEventV1, BtwStartReceiptV1, BtwTerminalStatus,
};

/// `BTW_SYSTEM_PROMPT`.
pub const BTW_SYSTEM_PROMPT: &str = "You are answering a quick side question about the user's current Aiden conversation.\n\nTreat the supplied conversation as read-only background. Do not continue prior work, imitate tool calls, or claim to have performed actions. You have no tools. Answer the side question directly and concisely in plain text. Ground claims in the conversation when possible; if the context is insufficient, say so instead of guessing.";

/// `BTW_CONTINUATION_INSTRUCTION`.
pub const BTW_CONTINUATION_INSTRUCTION: &str = "This is a quick side question about the conversation so far, asked while the task is paused. It is not part of the task: do not continue prior work, do not call any tool, and do not claim to have performed actions. Answer the side question directly and concisely in plain text. Ground claims in the conversation when possible; if it is insufficient, say so instead of guessing.";

/// `BtwHistoryTurn`.
#[derive(Debug, Clone, PartialEq)]
pub struct BtwHistoryTurn {
    /// Side question text.
    pub question: String,
    /// Side answer text.
    pub answer: String,
    /// Timestamp (ms).
    pub timestamp: f64,
}

fn now_ms() -> f64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) as f64
}

fn code_point_slice(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn safe_text(value: &str) -> String {
    code_point_slice(value, 32_000)
}

fn make_assistant(
    text: String,
    api: String,
    provider: String,
    model: String,
    usage: Usage,
    stop_reason: StopReason,
    timestamp: f64,
) -> AssistantMessage {
    AssistantMessage {
        content: vec![Content::Text(TextContent { text, text_signature: None })],
        api,
        provider,
        model,
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage,
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp,
        duration_ms: None,
    }
}

fn sanitize_message(message: &Message) -> Option<Message> {
    match message {
        Message::User(u) => {
            let text = match &u.content {
                MessageContent::Text(t) => t.clone(),
                MessageContent::Blocks(parts) => parts
                    .iter()
                    .filter_map(|p| match p {
                        Content::Text(t) => Some(t.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            };
            Some(Message::User(UserMessage { content: MessageContent::Text(safe_text(&text)), timestamp: u.timestamp }))
        }
        Message::Assistant(a) => {
            let text: String = a
                .content
                .iter()
                .filter_map(|p| match p {
                    Content::Text(t) => Some(t.text.as_str()),
                    _ => None,
                })
                .collect();
            if text.trim().is_empty() {
                return None;
            }
            Some(Message::Assistant(make_assistant(
                safe_text(&text),
                a.api.clone(),
                a.provider.clone(),
                a.model.clone(),
                a.usage.clone(),
                a.stop_reason,
                a.timestamp,
            )))
        }
        // BTW is intentionally a plain-text, read-only view of visible user and assistant prose.
        Message::ToolResult(_) | Message::System(_) => None,
    }
}

/// `boundedContextMessages`.
pub fn bounded_context_messages(messages: &[Message]) -> Vec<Message> {
    let mut retained: Vec<Message> = Vec::new();
    let mut bytes: usize = 0;
    for message in messages.iter().rev() {
        if retained.len() >= BTW_CONTEXT_MESSAGES {
            break;
        }
        let Some(sanitized) = sanitize_message(message) else {
            continue;
        };
        let next_bytes = serde_json::to_vec(&sanitized).map_or(0, |v| v.len());
        if !retained.is_empty() && bytes + next_bytes > BTW_CONTEXT_BYTES {
            break;
        }
        bytes += next_bytes;
        retained.insert(0, sanitized);
    }
    while let Some(first) = retained.first() {
        if matches!(first, Message::User(_)) {
            break;
        }
        retained.remove(0);
    }
    retained
}

/// Minimal persisted chat message projection for `completed_visible_context`.
#[derive(Debug, Clone)]
pub struct BtwChatMessage {
    /// `"user"` or `"assistant"` (other roles are ignored).
    pub role: String,
    /// Visible message text.
    pub content: String,
    /// Optional stop reason from `pi` metadata (`"stop"`, `"length"`, etc.).
    pub stop_reason: Option<StopReason>,
    /// Whether this message is a hook-blocked prompt.
    pub hook_blocked: bool,
    /// Timestamp (ms).
    pub created_at: f64,
    /// The assistant reply's `pi` identity (`timestamp`, `provider`, `model`), when saved.
    pub pi: Option<BtwReplyIdentity>,
}

/// The identity of a saved assistant reply (`message.pi.timestamp/provider/model`).
#[derive(Debug, Clone, PartialEq)]
pub struct BtwReplyIdentity {
    /// `pi.timestamp`.
    pub timestamp: f64,
    /// `pi.provider`.
    pub provider: String,
    /// `pi.model`.
    pub model: String,
}

/// `completedVisibleContext`.
pub fn completed_visible_context(messages: &[BtwChatMessage], model: &Model) -> Vec<Message> {
    let terminal = messages.iter().rposition(|m| {
        m.role == "assistant"
            && !m.content.trim().is_empty()
            && matches!(m.stop_reason, None | Some(StopReason::Stop | StopReason::Length))
    });
    let Some(terminal_idx) = terminal else {
        return Vec::new();
    };
    let pi_messages: Vec<Message> = messages[..=terminal_idx]
        .iter()
        .filter(|m| (m.role == "user" || m.role == "assistant") && !m.hook_blocked)
        .map(|m| {
            if m.role == "user" {
                Message::User(UserMessage { content: MessageContent::Text(m.content.clone()), timestamp: m.created_at })
            } else {
                Message::Assistant(make_assistant(
                    m.content.clone(),
                    model.api.clone(),
                    model.provider.clone(),
                    model.id.clone(),
                    Usage::default(),
                    m.stop_reason.unwrap_or(StopReason::Stop),
                    m.created_at,
                ))
            }
        })
        .collect();
    bounded_context_messages(&pi_messages)
}

/// `boundedHistory`.
pub fn bounded_history(history: &[BtwHistoryTurn]) -> Vec<BtwHistoryTurn> {
    let mut retained: Vec<BtwHistoryTurn> = Vec::new();
    let mut bytes: usize = 0;
    for turn in history.iter().rev() {
        if retained.len() >= BTW_HISTORY_TURNS {
            break;
        }
        let next = BtwHistoryTurn {
            question: code_point_slice(&turn.question, BTW_QUESTION_CODE_POINTS),
            answer: code_point_slice(&turn.answer, BTW_ANSWER_CODE_POINTS),
            timestamp: turn.timestamp,
        };
        let next_bytes = next.question.len() + next.answer.len() + 64;
        if !retained.is_empty() && bytes + next_bytes > BTW_HISTORY_BYTES {
            break;
        }
        bytes += next_bytes;
        retained.insert(0, next);
    }
    retained
}

/// Input for [`build_btw_context`].
pub struct BuildBtwContextInput<'a> {
    /// Surviving visible branch messages.
    pub branch: &'a [Message],
    /// Prior side-question history turns.
    pub history: &'a [BtwHistoryTurn],
    /// Current side question.
    pub question: &'a str,
    /// Selected chat model.
    pub model: &'a Model,
    /// Whether this is the halved-window retry pass.
    pub retry: bool,
}

/// Output of [`build_btw_context`].
#[derive(Debug, Clone)]
pub struct BuildBtwContextOutput {
    /// Messages ready for the tool-free side-question request.
    pub messages: Vec<Message>,
    /// Whether any context was trimmed or compacted.
    pub trimmed: bool,
}

/// `buildBtwContext`.
pub fn build_btw_context(input: BuildBtwContextInput<'_>) -> BuildBtwContextOutput {
    let history = bounded_history(input.history);
    let mut history_messages: Vec<Message> = Vec::with_capacity(history.len() * 2);
    for turn in &history {
        history_messages.push(Message::User(UserMessage {
            content: MessageContent::Text(turn.question.clone()),
            timestamp: turn.timestamp,
        }));
        history_messages.push(Message::Assistant(make_assistant(
            turn.answer.clone(),
            input.model.api.clone(),
            input.model.provider.clone(),
            input.model.id.clone(),
            Usage::default(),
            StopReason::Stop,
            turn.timestamp,
        )));
    }
    let branch = bounded_context_messages(input.branch);
    let retry_branch = if input.retry { &branch[branch.len() / 2..] } else { &branch[..] };
    let mut assembled: Vec<AgentMessage> = Vec::with_capacity(retry_branch.len() + history_messages.len() + 1);
    for msg in retry_branch {
        assembled.push(AgentMessage::from(msg.clone()));
    }
    for msg in history_messages {
        assembled.push(AgentMessage::from(msg));
    }
    assembled.push(AgentMessage::User(UserMessage {
        content: MessageContent::Text(input.question.to_owned()),
        timestamp: now_ms(),
    }));

    let context_window =
        if input.retry { (input.model.context_window / 2.0).floor().max(4_096.0) } else { input.model.context_window };
    let transformed = compact_generation_context(
        &assembled,
        &GenerationContextOptions {
            context_window,
            system_prompt: BTW_SYSTEM_PROMPT.to_owned(),
            tools: vec![],
            supports_images: false,
            compaction_reserve_tokens: None,
            provider_id: Some(input.model.provider.clone()),
            model_id: Some(input.model.id.clone()),
            retains_system_updates: false,
            ..GenerationContextOptions::default()
        },
    );
    let messages: Vec<Message> = transformed
        .messages
        .into_iter()
        .filter_map(|m| match m {
            AgentMessage::User(u) => Some(Message::User(u)),
            AgentMessage::Assistant(a) => Some(Message::Assistant(a)),
            AgentMessage::System(s) => Some(Message::System(s)),
            _ => None,
        })
        .collect();
    BuildBtwContextOutput {
        messages,
        trimmed: input.branch.len() != branch.len() || input.retry || transformed.compacted,
    }
}

/// `assistantText`.
pub fn assistant_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect()
}

/// `btwContinuationPrompt`.
pub fn btw_continuation_prompt(history: &[BtwHistoryTurn], question: &str) -> Message {
    let earlier: Vec<String> = bounded_history(history)
        .into_iter()
        .map(|turn| {
            format!(
                "<side_question>\n{}\n</side_question>\n<side_answer>\n{}\n</side_answer>",
                turn.question, turn.answer
            )
        })
        .collect();
    let mut sections = vec![BTW_CONTINUATION_INSTRUCTION.to_owned()];
    if !earlier.is_empty() {
        sections.push("Earlier side questions in this thread:".to_owned());
        sections.extend(earlier);
    }
    sections.push(format!("<side_question>\n{question}\n</side_question>"));
    Message::User(UserMessage {
        content: MessageContent::Blocks(vec![Content::text(sections.join("\n\n"))]),
        timestamp: now_ms(),
    })
}

// ---------------------------------------------------------------------------
// BtwOperationRegistry (`main/services/rpiv-btw/operation-registry.ts`)
// ---------------------------------------------------------------------------

struct ActiveBtwOperation {
    request_id: String,
    owner_document_id: String,
    signal: CancelSignal,
    settled: Arc<AtomicBool>,
    settlement: Arc<Notify>,
}

/// Release handle returned by [`BtwOperationRegistry::reserve`].
pub struct BtwReservation {
    registry: Arc<BtwOperationRegistry>,
    chat_id: String,
    request_id: String,
    settled: Arc<AtomicBool>,
    settlement: Arc<Notify>,
    released: AtomicBool,
}

impl BtwReservation {
    /// Idempotently releases the reservation slot and marks settlement complete.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut active = self.registry.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.get(&self.chat_id).is_some_and(|op| op.request_id == self.request_id) {
                active.remove(&self.chat_id);
            }
        }
        self.settled.store(true, Ordering::Release);
        self.settlement.notify_waiters();
    }
}

/// `BtwOperationRegistry`.
pub struct BtwOperationRegistry {
    global_limit: usize,
    active: Mutex<HashMap<String, ActiveBtwOperation>>,
}

impl BtwOperationRegistry {
    /// Creates a new registry enforcing `global_limit` concurrent chats.
    pub fn new(global_limit: usize) -> Arc<Self> {
        Arc::new(Self { global_limit, active: Mutex::new(HashMap::new()) })
    }

    /// Reserves a slot for `(chat_id, request_id)` if the chat has no active op and global limit is not reached.
    pub fn reserve(
        self: &Arc<Self>,
        chat_id: &str,
        request_id: &str,
        owner_document_id: &str,
        signal: CancelSignal,
    ) -> Option<BtwReservation> {
        let mut active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.contains_key(chat_id) || active.len() >= self.global_limit {
            return None;
        }
        let settled = Arc::new(AtomicBool::new(false));
        let settlement = Arc::new(Notify::new());
        active.insert(
            chat_id.to_owned(),
            ActiveBtwOperation {
                request_id: request_id.to_owned(),
                owner_document_id: owner_document_id.to_owned(),
                signal,
                settled: settled.clone(),
                settlement: settlement.clone(),
            },
        );
        Some(BtwReservation {
            registry: self.clone(),
            chat_id: chat_id.to_owned(),
            request_id: request_id.to_owned(),
            settled,
            settlement,
            released: AtomicBool::new(false),
        })
    }

    /// Synchronously aborts any active side question for `chat_id` when a foreground turn begins.
    pub fn abort_for_foreground(&self, chat_id: &str) -> bool {
        let active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(op) = active.get(chat_id) else {
            return false;
        };
        op.signal.cancel();
        true
    }

    /// Cancels an active operation, optionally fenced to `request_id` and `owner_document_id`.
    pub fn cancel(&self, chat_id: &str, request_id: Option<&str>, owner_document_id: Option<&str>) -> bool {
        let active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(op) = active.get(chat_id) else {
            return false;
        };
        if let Some(req) = request_id
            && op.request_id != req
        {
            return false;
        }
        if let Some(doc) = owner_document_id
            && op.owner_document_id != doc
        {
            return false;
        }
        op.signal.cancel();
        true
    }

    /// Cancels and waits up to `grace_ms` for settlement; if it does not settle, detaches the slot.
    pub async fn cancel_and_settle(&self, chat_id: &str, grace_ms: u64) -> bool {
        let (request_id, settled_flag, settlement) = {
            let active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(op) = active.get(chat_id) else {
                return true;
            };
            op.signal.cancel();
            (op.request_id.clone(), op.settled.clone(), op.settlement.clone())
        };

        let notified = settlement.notified();
        let settled = if settled_flag.load(Ordering::Acquire) {
            true
        } else {
            tokio::select! {
                _ = notified => true,
                _ = tokio::time::sleep(Duration::from_millis(grace_ms)) => settled_flag.load(Ordering::Acquire),
            }
        };

        if !settled {
            let mut active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.get(chat_id).is_some_and(|op| op.request_id == request_id) {
                active.remove(chat_id);
            }
        }
        settled
    }

    /// Aborts all active side questions on application shutdown.
    pub fn abort_all(&self) {
        let active = self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for op in active.values() {
            op.signal.cancel();
        }
    }

    /// Returns whether `chat_id` currently has an active side question.
    pub fn has(&self, chat_id: &str) -> bool {
        self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains_key(chat_id)
    }

    /// Returns whether `(chat_id, request_id)` is still the current registered operation.
    pub fn is_current(&self, chat_id: &str, request_id: &str) -> bool {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(chat_id)
            .is_some_and(|op| op.request_id == request_id)
    }
}

// ---------------------------------------------------------------------------
// BtwService (`main/services/rpiv-btw/service-core.ts`)
// ---------------------------------------------------------------------------

/// Cleanup handle returned by [`BtwOwner::on_invalidated`].
pub type InvalidationDisposer = Box<dyn FnOnce() -> Result<(), String> + Send + Sync>;

/// `BtwOwner`.
pub trait BtwOwner: Send + Sync {
    /// Owning renderer document id.
    fn document_id(&self) -> &str;
    /// Whether the renderer document has been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Publishes an event on `"chats:btw-event"`.
    fn send(&self, event: BtwEventV1) -> Result<(), String>;
    /// Subscribes to renderer invalidation; returns a cleanup callback.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send + Sync>) -> Result<InvalidationDisposer, String>;
}

/// Chat snapshot needed by [`BtwService`].
#[derive(Debug, Clone)]
pub struct BtwChatSnapshot {
    /// Chat id.
    pub id: String,
    /// Provider id.
    pub provider_id: Option<String>,
    /// Model id.
    pub model: Option<String>,
    /// Whether `chatSurface(chat) === "regular"`.
    pub is_regular_surface: bool,
    /// Persisted chat messages.
    pub messages: Vec<BtwChatMessage>,
}

/// Content-free usage record emitted by [`BtwService`].
#[derive(Debug, Clone, PartialEq)]
pub struct BtwUsageRecord {
    /// Always `"btw"`.
    pub source: &'static str,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
    /// Status (`"completed"`, `"failed"`, `"cancelled"`).
    pub status: &'static str,
    /// Total tokens when reported.
    pub total_tokens: Option<u64>,
    /// The model that was asked.
    pub model: Model,
    /// The reply without its words, when one arrived.
    pub reply: Option<AssistantMessage>,
}

/// Stream producer for a single BTW call.
pub type BtwStreamFn = Arc<
    dyn Fn(&Model, TranscriptContext, CancelSignal) -> mpsc::UnboundedReceiver<AssistantMessageEvent> + Send + Sync,
>;

/// One BTW request with its stream options (`streamSimple(model, context, options)`): the whole
/// normalized context (system head and tool declarations included) and the options a
/// continuation replays (`cacheRetention: "short"`, `disableContinuation`) or a one-off sends
/// (`cacheRetention: "none"`).
#[derive(Debug, Clone)]
pub struct BtwRequest {
    /// The request's messages, sent as is.
    pub messages: Vec<Message>,
    /// The request's options.
    pub options: SideCallContinuationRequestOptions,
    /// Cancellation.
    pub signal: CancelSignal,
}

/// Starts one [`BtwRequest`]. An `Err` is a dispatch that threw before any event.
pub type BtwRequestFn =
    Arc<dyn Fn(&Model, BtwRequest) -> Result<mpsc::UnboundedReceiver<AssistantMessageEvent>, String> + Send + Sync>;

/// Resolved provider/model runtime for a BTW call.
pub struct BtwResolvedRuntime {
    /// Provider id.
    pub provider_id: String,
    /// Resolved Pi model.
    pub model: Model,
    /// Stream producer for an isolated request without stream options (a runtime with no
    /// [`BtwResolvedRuntime::request_fn`]).
    pub stream_fn: BtwStreamFn,
    /// `runtime.apiKey`: the side question's own credentials.
    pub api_key: Option<String>,
    /// `runtime.headers`.
    pub headers: Vec<(String, Option<String>)>,
    /// `runtime.streams.streamSimple` with its options. When set, every request goes through it
    /// and a side question may continue the chat's cached prefix; without it only the isolated
    /// request is sent.
    pub request_fn: Option<BtwRequestFn>,
}

/// `BtwServiceDependencies`.
#[async_trait]
pub trait BtwServiceDependencies: Send + Sync {
    /// Loads a chat snapshot.
    async fn get_chat(&self, chat_id: &str) -> Result<Option<BtwChatSnapshot>, String>;
    /// Resolves the model runtime.
    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
        signal: CancelSignal,
        conversation_id: &str,
    ) -> Result<BtwResolvedRuntime, String>;
    /// Returns whether the chat has an active foreground turn.
    fn is_chat_busy(&self, chat_id: &str) -> bool;
    /// Records content-free usage.
    async fn record_usage(&self, record: BtwUsageRecord) -> Result<(), String>;
    /// Shared operation registry.
    fn registry(&self) -> &Arc<BtwOperationRegistry>;
    /// Optional hook called before acquiring the ephemeral thread (used for testing double failures).
    fn before_thread_access(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// `parentPrefix(chatId)`: the chat's last foreground request while its prompt cache is
    /// live. A side question continues it when it still matches the chat and the model. The
    /// ledger hands it out only while every memory fact it states is still approved.
    async fn parent_prefix(&self, _chat_id: &str) -> Option<SideCallPrefix> {
        None
    }
}

/// `continuablePrefix(prefix, chat, runtime)`: the parent prefix a side question may continue:
/// the same model, and a reply that is still the chat's latest message, so no later turn, edit
/// or compaction is missing from it.
fn continuable_prefix(prefix: Option<SideCallPrefix>, chat: &BtwChatSnapshot, model: &Model) -> Option<SideCallPrefix> {
    let prefix = prefix?;
    if prefix.conversation_id != chat.id || prefix.model_key != side_call_model_key(model) {
        return None;
    }
    let last = chat.messages.last()?;
    if last.role != "assistant" {
        return None;
    }
    let pi = last.pi.as_ref()?;
    let reply = &prefix.response;
    (pi.timestamp == reply.timestamp && pi.provider == reply.provider && pi.model == reply.model).then_some(prefix)
}

/// `BtwAttempt`.
enum BtwAttempt {
    Continuation(Box<SideCallPrefix>),
    Isolated { retry: bool },
}

#[derive(Debug, Clone)]
struct EphemeralThread {
    fingerprint: String,
    history: Vec<BtwHistoryTurn>,
}

fn fingerprint(chat: &BtwChatSnapshot) -> Option<String> {
    match (&chat.provider_id, &chat.model) {
        (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => Some(format!("{p}\u{0000}{m}")),
        _ => None,
    }
}

fn is_safe_chat_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn bounded_question(value: &str) -> Result<String, String> {
    let question = value.trim();
    if question.is_empty() {
        return Err("Enter a side question after /btw.".to_owned());
    }
    if question.chars().any(|c| {
        let code = c as u32;
        ((code < 32 && code != 9 && code != 10) || code == 127) || is_format_char(c)
    }) {
        return Err("The side question contains unsupported control characters.".to_owned());
    }
    if question.chars().count() > BTW_QUESTION_CODE_POINTS || question.len() > BTW_QUESTION_BYTES {
        return Err("Side questions must be no longer than 4,000 characters.".to_owned());
    }
    Ok(question.to_owned())
}

fn bounded_answer(value: &str) -> String {
    code_point_slice(value, BTW_ANSWER_CODE_POINTS)
}

fn error_message(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("context") || lower.contains("token") || lower.contains("length") || lower.contains("too large") {
        return "This conversation is too large for a side question with the selected model.".to_owned();
    }
    if lower.contains("auth")
        || lower.contains("credential")
        || lower.contains("api key")
        || lower.contains("sign in")
        || lower.contains("signin")
        || lower.contains("401")
        || lower.contains("403")
    {
        return "The selected model connection needs attention before it can answer a side question.".to_owned();
    }
    "The selected model couldn't answer this side question.".to_owned()
}

fn is_acp_harness_provider(provider_id: &str) -> bool {
    provider_id.starts_with("acp:") || provider_id == "claude-code" || provider_id == "codex-acp"
}

/// `BtwService`.
pub struct BtwService {
    deps: Arc<dyn BtwServiceDependencies>,
    threads: Arc<Mutex<HashMap<String, EphemeralThread>>>,
    /// Set by [`Self::shutdown`]: no side question starts any more.
    stopped: AtomicBool,
}

impl BtwService {
    /// Creates a new `BtwService`.
    pub fn new(deps: Arc<dyn BtwServiceDependencies>) -> Self {
        Self { deps, threads: Arc::new(Mutex::new(HashMap::new())), stopped: AtomicBool::new(false) }
    }

    fn ensure_thread(&self, chat_id: &str, binding: &str) -> Result<Vec<BtwHistoryTurn>, String> {
        self.deps.before_thread_access(chat_id)?;
        let mut threads = self.threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = threads.get(chat_id)
            && existing.fingerprint == binding
        {
            return Ok(existing.history.clone());
        }
        threads.insert(chat_id.to_owned(), EphemeralThread { fingerprint: binding.to_owned(), history: Vec::new() });
        Ok(Vec::new())
    }

    /// `start(chatId, question, owner)`.
    pub async fn start(
        &self,
        chat_id: &str,
        question_value: &str,
        owner: Arc<dyn BtwOwner>,
    ) -> Result<BtwStartReceiptV1, String> {
        if !is_safe_chat_id(chat_id) {
            return Err("Invalid chat for side question.".to_owned());
        }
        if owner.is_destroyed() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        let question = bounded_question(question_value)?;
        let chat = self.deps.get_chat(chat_id).await?.ok_or_else(|| "This chat is no longer available.".to_owned())?;
        if !chat.is_regular_surface {
            return Err("Side questions are currently available only in ordinary chats in Aiden Agent.".to_owned());
        }
        let Some(binding) = fingerprint(&chat) else {
            return Err("Choose a provider and model before asking a side question.".to_owned());
        };
        let request_id = format!("btw_{}", Uuid::new_v4());
        let signal = CancelSignal::new();
        let Some(reservation) =
            self.deps.registry().reserve(&chat.id, &request_id, owner.document_id(), signal.clone())
        else {
            return Err(if self.deps.registry().has(&chat.id) {
                "Finish or close the current side question first.".to_owned()
            } else {
                "Two side questions are already running. Wait for one to finish.".to_owned()
            });
        };
        // Read after the reservation, which a shutdown from now on cancels.
        if self.stopped.load(Ordering::SeqCst) {
            reservation.release();
            return Err("Aiden is quitting.".to_owned());
        }
        if self.deps.is_chat_busy(&chat.id) {
            reservation.release();
            return Err("Finish the current response before asking a side question.".to_owned());
        }

        let cancel_on_invalidation = signal.clone();
        let disposer = match owner.on_invalidated(Box::new(move || {
            cancel_on_invalidation.cancel();
        })) {
            Ok(d) => d,
            Err(err) => {
                reservation.release();
                return Err(err);
            }
        };

        let initial_history = match self.ensure_thread(&chat.id, &binding) {
            Ok(h) => h,
            Err(err) => {
                // Ignore disposer failure so the slot is always released and the first error is reported.
                disposer().ok();
                reservation.release();
                return Err(err);
            }
        };

        let receipt = BtwStartReceiptV1 { version: 1, chat_id: chat.id.clone(), request_id: request_id.clone() };

        let deps = self.deps.clone();
        let threads = self.threads.clone();
        tokio::spawn(async move {
            run_btw_task(deps, threads, chat, binding, question, request_id, owner, signal, initial_history).await;
            disposer().ok();
            reservation.release();
        });

        Ok(receipt)
    }

    /// `cancel(chatId, requestId, ownerDocumentId)`.
    pub fn cancel(&self, chat_id: &str, request_id: &str, owner_document_id: &str) -> bool {
        self.deps.registry().cancel(chat_id, Some(request_id), Some(owner_document_id))
    }

    /// `clear(chatId)`.
    pub fn clear(&self, chat_id: &str) {
        self.deps.registry().cancel(chat_id, None, None);
        self.threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(chat_id);
    }

    /// `forget(chatId)`.
    pub async fn forget(&self, chat_id: &str) {
        self.deps.registry().cancel_and_settle(chat_id, BTW_LIFECYCLE_SETTLE_GRACE_MS).await;
        self.threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(chat_id);
    }

    /// `shutdown()`: ends every side question, and starts no other.
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.deps.registry().abort_all();
        self.threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_btw_task(
    deps: Arc<dyn BtwServiceDependencies>,
    threads: Arc<Mutex<HashMap<String, EphemeralThread>>>,
    chat: BtwChatSnapshot,
    binding: String,
    question: String,
    request_id: String,
    owner: Arc<dyn BtwOwner>,
    signal: CancelSignal,
    history: Vec<BtwHistoryTurn>,
) {
    let mut sequence: u64 = 0;
    let mut context_trimmed = false;
    let mut publish = |payload: BtwEventPayload| {
        if owner.is_destroyed() || !deps.registry().is_current(&chat.id, &request_id) {
            return;
        }
        let seq = sequence;
        sequence += 1;
        if owner
            .send(BtwEventV1 {
                version: 1,
                chat_id: chat.id.clone(),
                request_id: request_id.clone(),
                sequence: seq,
                payload,
            })
            .is_err()
        {
            signal.cancel();
        }
    };

    let timeout_signal = signal.clone();
    let timeout_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(BTW_TIMEOUT_MS)).await;
        timeout_signal.cancel();
    });

    let outcome: Result<String, String> = async {
        let provider_id = chat.provider_id.as_deref().unwrap_or("");
        let model_id = chat.model.as_deref().unwrap_or("");
        if is_acp_harness_provider(provider_id) {
            return Err(
                "Side questions are not available with agent-backed models. Switch models to ask one.".to_owned()
            );
        }
        let runtime = deps.resolve_runtime(provider_id, model_id, signal.clone(), &chat.id).await?;
        if signal.is_cancelled() {
            return Err("Side question cancelled.".to_owned());
        }
        let latest = deps
            .get_chat(&chat.id)
            .await?
            .filter(|c| fingerprint(c).as_deref() == Some(binding.as_str()))
            .ok_or_else(|| "The selected model changed before the side question started.".to_owned())?;
        let branch = completed_visible_context(&latest.messages, &runtime.model);
        if branch.is_empty() {
            return Err("Complete one assistant response before asking a side question.".to_owned());
        }
        publish(BtwEventPayload::Started {
            question: question.clone(),
            has_history: !history.is_empty(),
            context_trimmed: false,
        });

        // A side question on a live parent prefix reads the parent's cache. Any failure there
        // falls back to the isolated, tool-free request.
        let prefix = match runtime.request_fn {
            Some(_) => continuable_prefix(deps.parent_prefix(&chat.id).await, &latest, &runtime.model),
            None => None,
        };
        let mut attempts: Vec<BtwAttempt> = Vec::with_capacity(3);
        if let Some(prefix) = prefix {
            attempts.push(BtwAttempt::Continuation(Box::new(prefix)));
        }
        attempts.push(BtwAttempt::Isolated { retry: false });
        attempts.push(BtwAttempt::Isolated { retry: true });
        // `Math.min(4_096, runtime.model.maxTokens)`.
        let max_tokens = runtime.model.max_tokens.min(4_096.0);
        let record_failure = |status: &'static str| BtwUsageRecord {
            source: "btw",
            provider_id: runtime.provider_id.clone(),
            model_id: runtime.model.id.clone(),
            status,
            total_tokens: None,
            model: runtime.model.clone(),
            reply: None,
        };

        let mut final_response: Option<AssistantMessage> = None;
        for attempt in attempts {
            let continuation = matches!(attempt, BtwAttempt::Continuation(_));
            let started = match (&attempt, &runtime.request_fn) {
                (BtwAttempt::Continuation(prefix), Some(request_fn)) => {
                    let request = side_call_continuation(
                        prefix,
                        &[btw_continuation_prompt(&history, &question)],
                        &SideCallContinuationOptions {
                            api_key: runtime.api_key.clone(),
                            headers: runtime.headers.clone(),
                            max_tokens: Some(max_tokens),
                            max_retries: Some(0),
                            timeout_ms: Some(BTW_TIMEOUT_MS as f64),
                            ..SideCallContinuationOptions::default()
                        },
                    );
                    request_fn(
                        &runtime.model,
                        BtwRequest { messages: request.messages, options: request.options, signal: signal.clone() },
                    )
                }
                (BtwAttempt::Isolated { retry }, request_fn) => {
                    let built = build_btw_context(BuildBtwContextInput {
                        branch: &branch,
                        history: &history,
                        question: &question,
                        model: &runtime.model,
                        retry: *retry,
                    });
                    context_trimmed |= built.trimmed;
                    match request_fn {
                        Some(request_fn) => {
                            let messages: Vec<Message> =
                                built.messages.into_iter().filter(|m| !matches!(m, Message::System(_))).collect();
                            let context = aiden_pi_ai::transcript::normalize_context(&Context {
                                system_prompt: Some(BTW_SYSTEM_PROMPT.to_owned()),
                                messages,
                                tools: Some(Vec::new()),
                            });
                            let options = SideCallContinuationRequestOptions {
                                stream: one_off_call_options(SimpleStreamOptions {
                                    api_key: runtime.api_key.clone(),
                                    headers: runtime.headers.clone(),
                                    max_tokens: Some(max_tokens),
                                    ..SimpleStreamOptions::default()
                                }),
                                max_retries: Some(0),
                                timeout_ms: Some(BTW_TIMEOUT_MS as f64),
                                ..SideCallContinuationRequestOptions::default()
                            };
                            request_fn(
                                &runtime.model,
                                BtwRequest { messages: context, options, signal: signal.clone() },
                            )
                        }
                        None => Ok((runtime.stream_fn)(
                            &runtime.model,
                            TranscriptContext { messages: built.messages },
                            signal.clone(),
                        )),
                    }
                }
                (BtwAttempt::Continuation(_), None) => continue,
            };
            let mut stream = match started {
                Ok(stream) => stream,
                Err(error) => {
                    deps.record_usage(record_failure(if signal.is_cancelled() { "cancelled" } else { "failed" }))
                        .await
                        .ok();
                    if !continuation || signal.is_cancelled() {
                        return Err(error);
                    }
                    publish(BtwEventPayload::Reset);
                    continue;
                }
            };
            let mut streamed = String::new();
            let mut aborted_output_bound = false;
            let mut terminal_msg: Option<AssistantMessage> = None;

            while let Some(event) = stream.recv().await {
                if signal.is_cancelled() {
                    break;
                }
                match event {
                    AssistantMessageEvent::TextDelta { delta, .. } if !delta.is_empty() => {
                        let used = streamed.chars().count();
                        let remaining = BTW_ANSWER_CODE_POINTS.saturating_sub(used);
                        if remaining == 0 {
                            signal.cancel();
                            aborted_output_bound = true;
                            break;
                        }
                        let chunk = code_point_slice(&delta, remaining);
                        streamed.push_str(&chunk);
                        if !chunk.is_empty() {
                            publish(BtwEventPayload::Delta { delta: chunk });
                        }
                    }
                    AssistantMessageEvent::Done { message, .. } => {
                        terminal_msg = Some(message);
                        break;
                    }
                    AssistantMessageEvent::Error { error, .. } => {
                        terminal_msg = Some(error);
                        break;
                    }
                    _ => {}
                }
            }

            if aborted_output_bound || signal.is_cancelled() {
                deps.record_usage(record_failure("cancelled")).await.ok();
                return Err("Side question cancelled.".to_owned());
            }

            let resp = match terminal_msg {
                Some(r) => r,
                None => {
                    // The stream ended without a reply (a rejected `stream.result()`).
                    deps.record_usage(record_failure("failed")).await.ok();
                    if !continuation {
                        return Err("Provider side question failed.".to_owned());
                    }
                    publish(BtwEventPayload::Reset);
                    continue;
                }
            };
            deps.record_usage(BtwUsageRecord {
                source: "btw",
                provider_id: runtime.provider_id.clone(),
                model_id: runtime.model.id.clone(),
                status: match resp.stop_reason {
                    StopReason::Aborted => "cancelled",
                    StopReason::Error => "failed",
                    _ => "completed",
                },
                total_tokens: Some(resp.usage.total_tokens as u64),
                model: runtime.model.clone(),
                reply: Some(AssistantMessage { content: Vec::new(), ..resp.clone() }),
            })
            .await
            .ok();

            if continuation {
                if !matches!(resp.stop_reason, StopReason::Error | StopReason::Aborted)
                    && !assistant_text(&resp).trim().is_empty()
                {
                    final_response = Some(resp);
                    break;
                }
                // The side panel drops the continuation's partial answer.
                publish(BtwEventPayload::Reset);
                continue;
            }
            if matches!(attempt, BtwAttempt::Isolated { retry: false })
                && resp.stop_reason == StopReason::Error
                && resp.error_message.as_deref().is_some_and(|m| m.to_ascii_lowercase().contains("context"))
            {
                publish(BtwEventPayload::Reset);
                continue;
            }
            final_response = Some(resp);
            break;
        }

        if signal.is_cancelled() {
            return Err("Side question cancelled.".to_owned());
        }
        let Some(resp) = final_response else {
            return Err("Provider side question failed.".to_owned());
        };
        if matches!(resp.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Err("Provider side question failed.".to_owned());
        }
        let answer = bounded_answer(assistant_text(&resp).trim());
        if answer.is_empty() {
            return Err("Provider returned no text.".to_owned());
        }
        {
            let mut map = threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(thread) = map.get_mut(&chat.id)
                && thread.fingerprint == binding
            {
                let mut next = thread.history.clone();
                next.push(BtwHistoryTurn { question: question.clone(), answer: answer.clone(), timestamp: now_ms() });
                thread.history = bounded_history(&next);
            }
        }
        Ok(answer)
    }
    .await;

    timeout_handle.abort();

    match outcome {
        Ok(answer) => publish(BtwEventPayload::Terminal {
            status: BtwTerminalStatus::Completed,
            answer: Some(answer),
            message: None,
            context_trimmed,
        }),
        Err(err) => {
            if signal.is_cancelled() {
                publish(BtwEventPayload::Terminal {
                    status: BtwTerminalStatus::Cancelled,
                    answer: None,
                    message: None,
                    context_trimmed,
                });
            } else {
                publish(BtwEventPayload::Terminal {
                    status: BtwTerminalStatus::Failed,
                    answer: None,
                    message: Some(error_message(&err)),
                    context_trimmed,
                });
            }
        }
    }
}
