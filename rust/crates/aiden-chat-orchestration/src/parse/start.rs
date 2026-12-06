//! `main/handlers/chat-params.ts`: the `chat:start` generation envelope.
//!
//! Only the attended Assistant mode is accepted: main alone may grant an unattended prompt or a
//! project-scoped automation capability. Generation history is main-owned, so a `messages` field is
//! refused before any selector is read. An unknown key ends the parse at once with a constant-size
//! error; the key count is bounded as the walk proceeds and no key list is ever materialized.

use aiden_json::Value;
use aiden_protocol::chat_message_contract::{
    MAX_CHAT_ID_BYTES, MAX_CHAT_ID_CHARS, MAX_MODEL_ID_BYTES, MAX_MODEL_ID_CHARS, MAX_PROVIDER_ID_BYTES,
    MAX_PROVIDER_ID_CHARS, MAX_WORKSPACE_ID_BYTES, MAX_WORKSPACE_ID_CHARS,
};

use super::{ParseError, bounded_string, js_len, keys_within};

/// `ALLOWED_CHAT_START_KEYS`.
const ALLOWED_CHAT_START_KEYS: [&str; 9] = [
    "chatId",
    "model",
    "mode",
    "providerId",
    "thinkingLevel",
    "workspaceId",
    "visualize",
    "inlineVisuals",
    "designView",
];

/// `GENERATION_THINKING_LEVELS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingLevel {
    /// `off`.
    Off,
    /// `low`.
    Low,
    /// `medium`.
    Medium,
    /// `high`.
    High,
    /// `xhigh`.
    Xhigh,
    /// `max`.
    Max,
}

impl ThinkingLevel {
    /// `isGenerationThinkingLevel`'s accepted wire values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// `ChatStartParams["mode"]`: only the attended Assistant mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatStartMode {
    /// `assistant`.
    Assistant,
}

/// `InlineVisualsMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineVisualsMode {
    /// `automatic`.
    Automatic,
    /// `on_request`.
    OnRequest,
    /// `off`.
    Off,
}

impl InlineVisualsMode {
    /// `isInlineVisualsMode`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "automatic" => Some(Self::Automatic),
            "on_request" => Some(Self::OnRequest),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::OnRequest => "on_request",
            Self::Off => "off",
        }
    }
}

/// `DesignViewState["viewSize"]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesignViewSize {
    /// Whole pixels, 1..=16,384.
    pub w: f64,
    /// Whole pixels, 1..=16,384.
    pub h: f64,
}

/// `DesignViewState`: the canvas view a message carried.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DesignViewState {
    /// Selected frame ids, repeats dropped.
    pub selection: Vec<String>,
    /// Viewport size, when the message named one.
    pub view_size: Option<DesignViewSize>,
    /// Canvas page id, when the message named one.
    pub page_id: Option<String>,
}

/// `DESIGN_CANVAS_LIMITS.framesPerPage`.
const MAX_SELECTED: usize = 400;
/// `MAX_FRAME_ID_CHARS`.
const MAX_FRAME_ID_CHARS: usize = 128;
/// `MAX_VIEW_PIXELS`.
const MAX_VIEW_PIXELS: f64 = 16_384.0;

fn optional_frame_id(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|id| !id.is_empty() && js_len(id) <= MAX_FRAME_ID_CHARS).map(str::to_owned)
}

/// `parseDesignViewState`: a view that does not parse is `None`, so a stale or odd view never
/// stops the person's message.
pub fn parse_design_view_state(value: &Value) -> Option<DesignViewState> {
    let raw = value.as_object()?;
    if !keys_within(raw, &["selection", "viewSize", "pageId"]) {
        return None;
    }
    let selection = raw.get("selection")?.as_array()?;
    if selection.len() > MAX_SELECTED {
        return None;
    }
    let mut selected: Vec<String> = Vec::new();
    for id in selection {
        let id = optional_frame_id(Some(id))?;
        if !selected.contains(&id) {
            selected.push(id);
        }
    }
    let page_id = match raw.get("pageId") {
        None => None,
        Some(value) => Some(optional_frame_id(Some(value))?),
    };
    let view_size = match raw.get("viewSize") {
        None => None,
        Some(value) => {
            let size = value.as_object()?;
            if !keys_within(size, &["w", "h"]) {
                return None;
            }
            let side = |n: Option<&Value>| {
                let n = n?.as_f64()?;
                (n.is_finite() && (1.0..=MAX_VIEW_PIXELS).contains(&n)).then(|| n.round())
            };
            Some(DesignViewSize { w: side(size.get("w"))?, h: side(size.get("h"))? })
        }
    };
    Some(DesignViewState { selection: selected, view_size, page_id })
}

/// `ChatStartParams`, projected from an untrusted value. `messages` is always empty: generation
/// history is main-owned.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedChatStart {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id, when the chat has one.
    pub workspace_id: Option<String>,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Reasoning effort, when named.
    pub thinking_level: Option<ThinkingLevel>,
    /// Attended Assistant mode, when named.
    pub mode: Option<ChatStartMode>,
    /// `visualize: true`, when set.
    pub visualize: bool,
    /// Inline visuals preference, when named.
    pub inline_visuals: Option<InlineVisualsMode>,
    /// Canvas view hint, when it parsed.
    pub design_view: Option<DesignViewState>,
    /// Always empty; kept so callers see the same shape as TS.
    pub messages: Vec<aiden_protocol::ChatMessage>,
}

impl ParsedChatStart {
    /// `thinkingLevel` as its wire value.
    pub fn thinking_level_str(&self) -> Option<&'static str> {
        self.thinking_level.map(ThinkingLevel::as_str)
    }

    /// `inlineVisuals` as its wire value.
    pub fn inline_visuals_str(&self) -> Option<&'static str> {
        self.inline_visuals.map(InlineVisualsMode::as_str)
    }
}

/// `parseParams`.
pub fn parse_chat_start(value: &Value) -> Result<ParsedChatStart, ParseError> {
    // `typeof value === "object"` lets an array through as a record of index keys.
    let no_keys = aiden_json::Object::new();
    let record = match value {
        Value::Object(record) => record,
        Value::Array(items) if items.is_empty() => &no_keys,
        Value::Array(_) => return Err(ParseError::new("Invalid generation fields.")),
        _ => return Err(ParseError::new("Invalid generation params.")),
    };
    if record.contains_key("messages") {
        return Err(ParseError::new("Generation history is main-owned and cannot be supplied by the renderer."));
    }
    if !keys_within(record, &ALLOWED_CHAT_START_KEYS) {
        return Err(ParseError::new("Invalid generation fields."));
    }
    let chat_id = bounded_string(record.get("chatId"), "chat id", MAX_CHAT_ID_CHARS, MAX_CHAT_ID_BYTES, false)?;
    let workspace_id = bounded_string(
        record.get("workspaceId"),
        "workspace id",
        MAX_WORKSPACE_ID_CHARS,
        MAX_WORKSPACE_ID_BYTES,
        true,
    )?;
    let provider_id =
        bounded_string(record.get("providerId"), "provider id", MAX_PROVIDER_ID_CHARS, MAX_PROVIDER_ID_BYTES, false)?;
    let model = bounded_string(record.get("model"), "model id", MAX_MODEL_ID_CHARS, MAX_MODEL_ID_BYTES, false)?;
    let thinking_level = match record.get("thinkingLevel") {
        None => None,
        Some(value) => Some(
            value.as_str().and_then(ThinkingLevel::parse).ok_or_else(|| ParseError::new("Invalid thinking level."))?,
        ),
    };
    // Background Assistant modes are deliberately not accepted here: only main may grant an
    // unattended prompt or project-scoped automation capabilities.
    let mode = match record.get("mode") {
        None => None,
        Some(value) if value.as_str() == Some("assistant") => Some(ChatStartMode::Assistant),
        Some(_) => return Err(ParseError::new("Invalid chat mode.")),
    };
    let visualize = match record.get("visualize") {
        None => false,
        Some(value) if value.as_bool() == Some(true) => true,
        Some(_) => return Err(ParseError::new("Invalid generation fields.")),
    };
    let inline_visuals = match record.get("inlineVisuals") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .and_then(InlineVisualsMode::parse)
                .ok_or_else(|| ParseError::new("Invalid generation fields."))?,
        ),
    };
    // The canvas view is only a hint for Aiden; one that does not parse is dropped.
    let design_view = record.get("designView").filter(|value| !value.is_null()).and_then(parse_design_view_state);
    Ok(ParsedChatStart {
        chat_id: chat_id.unwrap_or_default(),
        workspace_id,
        provider_id: provider_id.unwrap_or_default(),
        model: model.unwrap_or_default(),
        thinking_level,
        mode,
        visualize,
        inline_visuals,
        design_view,
        messages: Vec::new(),
    })
}
