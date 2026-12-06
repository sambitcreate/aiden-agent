//! `main/services/generation-initialization-terminal.ts` and
//! `main/services/chat-model-selection-meta.ts`: once-only, authority-gated terminal persistence
//! when a generation fails or is cancelled during initialization before the managed loop runs.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{Object, Value};
use aiden_protocol::GenerationCancellationOrigin;

/// `generationModelMeta(run, keepChatModel)`: the `providerId`/`model` append fields for a
/// generation's chat writes. An in-chat scheduled task run keeps the chat's stored model untouched.
pub fn generation_model_meta<'a>(
    provider_id: &'a str,
    model: &'a str,
    keep_chat_model: Option<bool>,
) -> (Option<&'a str>, Option<&'a str>) {
    if keep_chat_model == Some(true) { (None, None) } else { (Some(provider_id), Some(model)) }
}

/// `GenerationInitializationTerminalState`: ensures terminal persistence is attempted at most once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GenerationInitializationTerminalState {
    /// Whether persistence has already been attempted.
    pub attempted: bool,
}

/// `GenerationInitializationTerminalMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationInitializationTerminalMessage {
    /// Always `"assistant"`.
    pub role: String,
    /// Always `""`.
    pub content: String,
    /// Model id for the run.
    pub model: String,
    /// Finalized timeline snapshot.
    pub timeline: Value,
}

impl GenerationInitializationTerminalMessage {
    /// Converts to the JSON object stored in `chats/<id>.json`.
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("role", Value::from(self.role.as_str()));
        obj.insert("content", Value::from(self.content.as_str()));
        obj.insert("model", Value::from(self.model.as_str()));
        obj.insert("timeline", self.timeline.clone());
        Value::Object(obj)
    }
}

/// `GenerationInitializationTerminalMeta`.
pub struct GenerationInitializationTerminalMeta {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Expected workspace id for the chat.
    pub expected_workspace_id: String,
    /// Ownership predicate checked at append time.
    pub is_current: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// Terminal status of an initialization-stage exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitializationTerminalStatus {
    /// `"failed"`.
    Failed,
    /// `"cancelled"`.
    Cancelled,
}

impl InitializationTerminalStatus {
    /// Wire status string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Result of [`persist_generation_initialization_terminal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitializationTerminalOutcome {
    /// Written to the store.
    Persisted,
    /// Gated out (already attempted, missing authoritative chat/workspace, or lost ownership).
    Skipped,
    /// Append failed with an unknown durable outcome; will not retry.
    Unknown,
}

/// Metadata passed to [`InitializationTerminalChatStore::append_message`].
pub struct ChatStoreTerminalAppendMeta {
    /// Expected workspace id.
    pub expected_workspace_id: String,
    /// Ownership check at commit time.
    pub is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Optional provider id to record on the chat.
    pub provider_id: Option<String>,
    /// Optional model id to record on the chat.
    pub model: Option<String>,
}

/// Narrow store port matching `ChatStore.appendMessage` for initialization terminal persistence.
pub trait InitializationTerminalChatStore: Send + Sync {
    /// Appends the terminal assistant message to `chat_id`.
    fn append_message(
        &self,
        chat_id: &str,
        message: GenerationInitializationTerminalMessage,
        meta: ChatStoreTerminalAppendMeta,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
}

/// `GenerationInitializationTerminalAppend` future.
pub type InitializationTerminalAppendFn<'a> = Box<
    dyn FnMut(
            GenerationInitializationTerminalMessage,
            GenerationInitializationTerminalMeta,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
        + Send
        + 'a,
>;

/// `chatStoreInitializationTerminalAppend(chatStore, chatId, keepChatModel)`.
pub fn chat_store_initialization_terminal_append<'a>(
    chat_store: Arc<dyn InitializationTerminalChatStore>,
    chat_id: impl Into<String>,
    keep_chat_model: Option<bool>,
) -> InitializationTerminalAppendFn<'a> {
    let chat_id = chat_id.into();
    Box::new(move |message, meta| {
        let store = Arc::clone(&chat_store);
        let chat_id = chat_id.clone();
        let (provider_id, model) = generation_model_meta(&meta.provider_id, &meta.model, keep_chat_model);
        let append_meta = ChatStoreTerminalAppendMeta {
            expected_workspace_id: meta.expected_workspace_id,
            is_current: meta.is_current,
            provider_id: provider_id.map(str::to_owned),
            model: model.map(str::to_owned),
        };
        Box::pin(async move { store.append_message(&chat_id, message, append_meta).await })
    })
}

/// Options for [`persist_generation_initialization_terminal`].
pub struct PersistInitializationTerminalOptions<'a> {
    /// Mutable attempt guard (`{ attempted: false }`).
    pub state: &'a mut GenerationInitializationTerminalState,
    /// Whether the chat is backed by an authoritative store entry.
    pub has_authoritative_chat: bool,
    /// Workspace id, if any.
    pub workspace_id: Option<String>,
    /// Stream id.
    pub stream_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// `"failed"` or `"cancelled"`.
    pub status: InitializationTerminalStatus,
    /// Optional cancellation origin.
    pub cancellation_origin: Option<GenerationCancellationOrigin>,
    /// Ownership predicate.
    pub is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Append callback.
    pub append: InitializationTerminalAppendFn<'a>,
    /// Unknown outcome error hook.
    pub on_unknown_outcome: Box<dyn FnMut(String) + Send + 'a>,
    /// Clock returning epoch milliseconds for timeline timestamps.
    pub now_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
}

/// `persistGenerationInitializationTerminal(options)`.
pub async fn persist_generation_initialization_terminal(
    mut options: PersistInitializationTerminalOptions<'_>,
) -> InitializationTerminalOutcome {
    if options.state.attempted
        || !options.has_authoritative_chat
        || options.workspace_id.is_none()
        || !(options.is_current)()
    {
        return InitializationTerminalOutcome::Skipped;
    }
    let Some(workspace_id) = options.workspace_id else {
        return InitializationTerminalOutcome::Skipped;
    };
    options.state.attempted = true;
    let origin_wire = options
        .cancellation_origin
        .and_then(|o| aiden_json::to_value(&o).ok())
        .and_then(|v| v.as_str().map(str::to_owned));
    let now = options.now_ms;
    let mut projector = GenerationTimelineProjector::new(options.stream_id, Box::new(|_| {}), Box::new(move || now()));
    let timeline = projector.finish(options.status.as_str(), origin_wire.as_deref());
    let message = GenerationInitializationTerminalMessage {
        role: "assistant".to_owned(),
        content: String::new(),
        model: options.model.clone(),
        timeline,
    };
    let meta = GenerationInitializationTerminalMeta {
        provider_id: options.provider_id,
        model: options.model,
        expected_workspace_id: workspace_id,
        is_current: options.is_current,
    };
    match (options.append)(message, meta).await {
        Ok(()) => InitializationTerminalOutcome::Persisted,
        Err(error) => {
            // A failed append has an unknown durable outcome. Never retry it and risk duplicating
            // the terminal assistant message.
            (options.on_unknown_outcome)(error);
            InitializationTerminalOutcome::Unknown
        }
    }
}

/// The chat store `llm-client`'s generation start hands `chatStoreInitializationTerminalAppend`:
/// the outcome goes into `chats/<id>.json` in the same write that checks the run still owns the
/// chat and that the chat is still in the expected workspace.
impl InitializationTerminalChatStore for aiden_chats::ChatStore {
    fn append_message(
        &self,
        chat_id: &str,
        message: GenerationInitializationTerminalMessage,
        meta: ChatStoreTerminalAppendMeta,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        let is_current = meta.is_current;
        let current = move || is_current();
        let result = aiden_chats::ChatStore::append_message(
            self,
            chat_id,
            &message.to_value(),
            aiden_chats::AppendMeta {
                provider_id: meta.provider_id,
                model: meta.model,
                expected_workspace_id: Some(meta.expected_workspace_id),
                is_current: Some(&current),
                ..aiden_chats::AppendMeta::default()
            },
        )
        .map(|_| ())
        .map_err(|error| error.to_string());
        Box::pin(std::future::ready(result))
    }
}
