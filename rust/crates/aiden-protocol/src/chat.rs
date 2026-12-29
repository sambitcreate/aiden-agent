//! `renderer/shared/ipc-chat-schedule-contracts.ts`: chat messages, attachments and chat metadata.

use serde::{Deserialize, Serialize};

use crate::{Extra, GenerationTimeline, JsString, Value};

/// `ChatRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    /// The person.
    User,
    /// The model.
    Assistant,
    /// A system note.
    System,
}

/// `AttachmentKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    /// An image (base64 `data`, a stored `sha256`, or both).
    Image,
    /// A text file with inlined `text`.
    Text,
    /// A PDF (a stored `sha256`, base64 `data`, or both).
    Document,
}

/// `Attachment`: a durable file attached to a chat message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// Attachment id.
    pub id: String,
    /// File name as shown.
    pub name: JsString,
    /// MIME type.
    pub mime_type: String,
    /// Image, text or PDF.
    pub kind: AttachmentKind,
    /// Size in bytes.
    pub size: f64,
    /// Base64 bytes (no `data:` prefix) for images and PDFs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// Lowercase hex SHA-256 of a stored image or PDF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Pixel width of a stored image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    /// Pixel height of a stored image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// Renderer-only private link to the bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// UTF-8 contents of a text attachment (truncated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<JsString>,
    /// Keys this build does not model.
    #[serde(flatten)]
    pub extra: Extra,
}

/// `HookBlockedPromptV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookBlockedPromptV1 {
    /// Why the hook stopped the message.
    pub reason: JsString,
    /// Keys this build does not model.
    #[serde(flatten)]
    pub extra: Extra,
}

/// `ChatMessage`: a renderer-safe visible chat message. Fields owned by later milestones (app
/// panels, HTML artifacts, visuals, grabbed elements, notices, subagents) are kept verbatim as
/// [`Value`] until their crates model them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    /// Message id.
    pub id: String,
    /// Who wrote it.
    pub role: ChatRole,
    /// Visible text.
    pub content: JsString,
    /// Epoch milliseconds.
    pub created_at: f64,
    /// Model that produced an assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Exposed provider reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<JsString>,
    /// `ProviderFailureV1`, parsed by `aiden_shared::provider_failure`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_failure: Option<Value>,
    /// Files presented with the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<Attachment>>,
    /// `SkillProvenanceV1`, parsed by `aiden_shared::slash_commands`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Value>,
    /// Set when a UserPromptSubmit hook blocked the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_blocked: Option<HookBlockedPromptV1>,
    /// Tool milestones of an assistant response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<GenerationTimeline>,
    /// `AssistantTurnStatsV1`, parsed by `aiden_shared::assistant_turn_stats`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_stats: Option<Value>,
    /// Keys this build does not model (appPanels, htmlArtifacts, uiVisuals, notice, ...).
    #[serde(flatten)]
    pub extra: Extra,
}

/// `ChatMeta`: one chat's index row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMeta {
    /// Chat id.
    pub id: String,
    /// Title as shown.
    pub title: JsString,
    /// Owning workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Bot identity (later milestone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Provider id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Model id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// This chat's own reasoning effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    /// createdAt of the newest assistant message with visible output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_at: Option<f64>,
    /// Sequence of that message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_sequence: Option<f64>,
    /// Id of that message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_message_id: Option<String>,
    /// That message ended its turn in failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_failed: Option<bool>,
    /// Temporary floating chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral: Option<bool>,
    /// Opens in design mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_mode: Option<bool>,
    /// Epoch milliseconds.
    pub created_at: f64,
    /// Epoch milliseconds.
    pub updated_at: f64,
    /// Keys this build does not model (forkedFrom, startedBy, owner, ...).
    #[serde(flatten)]
    pub extra: Extra,
}
