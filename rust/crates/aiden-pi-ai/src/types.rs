//! Port of pi-ai 1.10.0 `types.d.ts`: messages, content blocks, usage, `Model` and options.
//!
//! Serde field names stay camelCase so persisted Pi sessions round-trip. Strings are Rust
//! strings, so pi's `sanitizeSurrogates` (dropping lone UTF-16 surrogates) has nothing to do.

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

use crate::provider_env::ProviderEnv;

/// `KnownApi` values this crate streams.
pub const API_ANTHROPIC_MESSAGES: &str = "anthropic-messages";
pub const API_GOOGLE_GENERATIVE_AI: &str = "google-generative-ai";
pub const API_OPENAI_COMPLETIONS: &str = "openai-completions";
pub const API_OPENAI_RESPONSES: &str = "openai-responses";
pub const API_OPENAI_CODEX_RESPONSES: &str = "openai-codex-responses";
pub const API_PI_MESSAGES: &str = "pi-messages";
pub const API_AZURE_OPENAI_RESPONSES: &str = "azure-openai-responses";
pub const API_GOOGLE_VERTEX: &str = "google-vertex";
pub const API_BEDROCK_CONVERSE_STREAM: &str = "bedrock-converse-stream";
pub const API_MISTRAL_CONVERSATIONS: &str = "mistral-conversations";
pub const API_FAUX: &str = "faux";

/// `ThinkingLevel` / `ModelThinkingLevel` in pi's order.
pub const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// `TextContent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextContent {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_signature: Option<String>,
}

/// `ThinkingContent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingContent {
    pub thinking: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
}

/// `ImageContent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
    pub data: String,
    pub mime_type: String,
}

impl ImageContent {
    /// Whether this part is an attached PDF: a journal keeps one as an image part, as main does.
    pub fn is_pdf(&self) -> bool {
        self.mime_type == aiden_shared::attachment_contract::PDF_MIME_TYPE
    }
}

/// `ToolCall`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Object,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments_error: Option<String>,
}

/// A content block (`type` tagged).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Content {
    #[serde(rename = "text")]
    Text(TextContent),
    #[serde(rename = "thinking")]
    Thinking(ThinkingContent),
    #[serde(rename = "image")]
    Image(ImageContent),
    #[serde(rename = "toolCall")]
    ToolCall(ToolCall),
}

impl Content {
    /// A plain text block.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(TextContent { text: text.into(), text_signature: None })
    }
}

/// `string | (TextContent | ImageContent)[]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<Content>),
}

impl MessageContent {
    /// `contentText(content, separator)`.
    pub fn text(&self, separator: &str) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    Content::Text(t) => Some(t.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(separator),
        }
    }
}

/// `Tool` (declaration only; executors live elsewhere).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constrained_sampling: Option<Value>,
}

/// `ToolReference`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolReference {
    pub name: String,
}

/// `SystemMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMessage {
    pub content: MessageContent,
    /// Section name to text, or `null` to remove it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Object>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_added: Option<Vec<Tool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_removed: Option<Vec<ToolReference>>,
    pub timestamp: f64,
}

/// `UserMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub content: MessageContent,
    pub timestamp: f64,
}

/// `Usage.cost`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
    /// Whether `total` is the cost the provider billed rather than the catalog estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_from_provider: Option<bool>,
}

/// `Usage`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    #[serde(default, rename = "cacheWrite1h", skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<f64>,
    /// The part of `output` spent on images, when the provider splits it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_output: Option<f64>,
    pub total_tokens: f64,
    pub cost: UsageCost,
}

/// `StopReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    Pending,
    Stop,
    Length,
    ToolUse,
    Error,
    Aborted,
    Deferred,
}

impl StopReason {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ToolUse => "toolUse",
            Self::Error => "error",
            Self::Aborted => "aborted",
            Self::Deferred => "deferred",
        }
    }
}

/// `AssistantMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    pub content: Vec<Content>,
    pub api: String,
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Vec<Value>>,
    pub usage: Usage,
    pub stop_reason: StopReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_turn: Option<bool>,
    pub timestamp: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
}

impl AssistantMessage {
    /// The empty `output` every protocol starts from.
    pub fn pending(model: &Model, timestamp: f64) -> Self {
        Self {
            content: Vec::new(),
            api: model.api.clone(),
            provider: model.provider.clone(),
            model: model.id.clone(),
            response_model: None,
            response_id: None,
            provider_thinking_level: None,
            thinking_level: None,
            diagnostics: None,
            usage: Usage::default(),
            stop_reason: StopReason::Pending,
            deferred: None,
            error_message: None,
            raw_stop_reason: None,
            end_turn: None,
            timestamp,
            duration_ms: None,
        }
    }

    /// The message as pi's JSON.
    pub fn to_json(&self) -> Value {
        aiden_json::to_value(&Message::Assistant(self.clone())).unwrap_or(Value::Null)
    }
}

/// `ToolResultMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
    pub tool_call_id: String,
    pub tool_name: String,
    pub content: Vec<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    pub is_error: bool,
    pub timestamp: f64,
}

/// `Message` (`role` tagged).
#[allow(
    clippy::large_enum_variant,
    reason = "messages are moved whole; boxing would only add indirection to every match"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role")]
pub enum Message {
    #[serde(rename = "system")]
    System(SystemMessage),
    #[serde(rename = "user")]
    User(UserMessage),
    #[serde(rename = "assistant")]
    Assistant(AssistantMessage),
    #[serde(rename = "toolResult")]
    ToolResult(ToolResultMessage),
}

impl Message {
    /// `message.timestamp`.
    pub fn timestamp(&self) -> f64 {
        match self {
            Self::System(m) => m.timestamp,
            Self::User(m) => m.timestamp,
            Self::Assistant(m) => m.timestamp,
            Self::ToolResult(m) => m.timestamp,
        }
    }
}

/// `Context` (before [`crate::transcript::normalize_context`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
}

/// `TranscriptContext`: messages with the system prompt and tools folded in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TranscriptContext {
    pub messages: Vec<Message>,
}

/// One `ModelCost.tiers` entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCostTier {
    pub input_tokens_above: f64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// `ModelCost` (dollars per million tokens).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    /// The price of image tokens, for models that price them apart from text output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiers: Option<Vec<ModelCostTier>>,
}

/// `Model<Api>`. `compat` stays raw JSON; each protocol reads the fields it knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    pub api: String,
    pub provider: String,
    pub base_url: String,
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<Object>,
    pub input: Vec<String>,
    pub cost: ModelCost,
    pub context_window: f64,
    pub max_tokens: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<Object>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<Object>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_params: Option<Object>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_params_by_thinking_level: Option<Object>,
    /// `promptCache`: the provider's documented cache lifetimes in seconds (`{ short, long }`),
    /// read by [`crate::prompt_cache_lifetimes::prompt_cache_ttl_ms`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<crate::prompt_cache_lifetimes::PromptCacheConfig>,
    /// `inputLimits`: how large a request and its images may be. No request here reads it; the npm version
    /// does, from the lists that both keep in `models-store.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<Object>,
}

impl Model {
    /// `model.compat?.[key]`.
    pub fn compat(&self, key: &str) -> Option<&Value> {
        self.compat.as_ref()?.get(key).filter(|v| !v.is_null())
    }

    /// `model.compat?.[key]` as a bool.
    pub fn compat_bool(&self, key: &str) -> Option<bool> {
        self.compat(key).and_then(Value::as_bool)
    }

    /// `model.thinkingLevelMap?.[level]`: `None` when absent, `Some(Null)` when mapped to null.
    pub fn thinking_map(&self, level: &str) -> Option<&Value> {
        self.thinking_level_map.as_ref()?.get(level)
    }

    /// `model.input.includes("image")`.
    pub fn accepts_images(&self) -> bool {
        self.input.iter().any(|i| i == "image")
    }

    /// `runtimeSupportsPdf(model)`: the model and its API both take the PDF file itself. The file
    /// travels as an image part, so a model without images gets the text.
    pub fn accepts_pdfs(&self) -> bool {
        self.api_takes_pdfs() && self.accepts_images() && self.input.iter().any(|i| i == "pdf")
    }

    /// Whether its API has a form for a PDF file.
    pub fn api_takes_pdfs(&self) -> bool {
        NATIVE_PDF_APIS.contains(&self.api.as_str())
    }
}

/// `NATIVE_PDF_APIS`: the APIs that take a PDF file.
const NATIVE_PDF_APIS: [&str; 6] = [
    "anthropic-messages",
    "google-generative-ai",
    "google-vertex",
    "openai-responses",
    "openai-codex-responses",
    "azure-openai-responses",
];

/// `CacheRetention`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CacheRetention {
    None,
    #[default]
    Short,
    Long,
}

/// `ThinkingBudgets`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThinkingBudgets {
    pub minimal: Option<f64>,
    pub low: Option<f64>,
    pub medium: Option<f64>,
    pub high: Option<f64>,
}

/// `SimpleStreamOptions` minus the callbacks (which the transport owns). Its `Debug` never prints
/// the API key or header values (an `Authorization` header may carry a token).
#[derive(Clone, Default, PartialEq)]
pub struct SimpleStreamOptions {
    pub api_key: Option<String>,
    pub temperature: Option<f64>,
    pub sampling_params: Option<Object>,
    pub max_tokens: Option<f64>,
    pub cache_retention: Option<CacheRetention>,
    pub session_id: Option<String>,
    /// `headers`: `None` values delete a default header.
    pub headers: Vec<(String, Option<String>)>,
    pub metadata: Option<Object>,
    /// `toolChoice`: `auto` | `none`.
    pub tool_choice: Option<String>,
    /// `reasoning`: a [`THINKING_LEVELS`] entry.
    pub reasoning: Option<String>,
    pub thinking_budgets: Option<ThinkingBudgets>,
    /// The `User-Agent` product string; pi sends `pi/<version> (<platform>; <runtime>; <arch>)`.
    pub user_agent: Option<String>,
    /// `env`: the provider's other settings, from its credential and the environment.
    pub env: ProviderEnv,
}

impl std::fmt::Debug for SimpleStreamOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: Vec<(&str, Option<&str>)> =
            self.headers.iter().map(|(k, v)| (k.as_str(), v.as_ref().map(|_| "<redacted>"))).collect();
        f.debug_struct("SimpleStreamOptions")
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("temperature", &self.temperature)
            .field("sampling_params", &self.sampling_params)
            .field("max_tokens", &self.max_tokens)
            .field("cache_retention", &self.cache_retention)
            .field("session_id", &self.session_id)
            .field("headers", &headers)
            .field("metadata", &self.metadata)
            .field("tool_choice", &self.tool_choice)
            .field("reasoning", &self.reasoning)
            .field("thinking_budgets", &self.thinking_budgets)
            .field("user_agent", &self.user_agent)
            .field("env", &self.env)
            .finish()
    }
}
