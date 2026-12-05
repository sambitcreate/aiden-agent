//! `AgentMessage`: the LLM messages plus the custom roles Aiden's session journal carries
//! (`compactionSummary`, `branchSummary`, `custom`), and the legacy `convertToLlm`.

use aiden_json::Value;
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, SystemMessage, ToolResultMessage, Usage, UserMessage,
};
use serde::{Deserialize, Serialize};

/// `COMPACTION_SUMMARY_PREFIX`.
pub const COMPACTION_SUMMARY_PREFIX: &str =
    "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
/// `COMPACTION_SUMMARY_SUFFIX`.
pub const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";
/// `BRANCH_SUMMARY_PREFIX`.
pub const BRANCH_SUMMARY_PREFIX: &str =
    "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
/// `BRANCH_SUMMARY_SUFFIX`.
pub const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

/// A tool result as the agent loop records it: pi-ai's message plus the loop's `usage`,
/// `durationMs` and `structuredContent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolResultMessage {
    /// Call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Result content.
    pub content: Vec<Content>,
    /// Host-only details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Usage a tool reported (sub-agents).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Error flag.
    pub is_error: bool,
    /// Wall time of the execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    /// Epoch milliseconds.
    pub timestamp: f64,
}

impl AgentToolResultMessage {
    /// The pi-ai message the model sees.
    pub fn to_llm(&self) -> ToolResultMessage {
        ToolResultMessage {
            tool_call_id: self.tool_call_id.clone(),
            tool_name: self.tool_name.clone(),
            content: self.content.clone(),
            details: self.details.clone(),
            is_error: self.is_error,
            timestamp: self.timestamp,
        }
    }
}

impl From<ToolResultMessage> for AgentToolResultMessage {
    fn from(m: ToolResultMessage) -> Self {
        Self {
            tool_call_id: m.tool_call_id,
            tool_name: m.tool_name,
            content: m.content,
            details: m.details,
            usage: None,
            is_error: m.is_error,
            duration_ms: None,
            timestamp: m.timestamp,
        }
    }
}

/// `CompactionSummaryMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummaryMessage {
    /// The summary.
    pub summary: String,
    /// Context tokens before the compaction.
    pub tokens_before: f64,
    /// Epoch milliseconds.
    pub timestamp: f64,
}

/// `BranchSummaryMessage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummaryMessage {
    /// The summary.
    pub summary: String,
    /// The entry the branch left from.
    pub from_id: String,
    /// Epoch milliseconds.
    pub timestamp: f64,
}

/// `CustomMessage`: an extension message (`custom_message` entries).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessage {
    /// Extension message type.
    pub custom_type: String,
    /// Content the model sees.
    pub content: MessageContent,
    /// Shown in the transcript.
    pub display: bool,
    /// Host-only details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Epoch milliseconds.
    pub timestamp: f64,
}

/// `AgentMessage` (`role` tagged).
#[allow(clippy::large_enum_variant, reason = "messages are moved whole, as in pi")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role")]
pub enum AgentMessage {
    /// `system`.
    #[serde(rename = "system")]
    System(SystemMessage),
    /// `user`.
    #[serde(rename = "user")]
    User(UserMessage),
    /// `assistant`.
    #[serde(rename = "assistant")]
    Assistant(AssistantMessage),
    /// `toolResult`.
    #[serde(rename = "toolResult")]
    ToolResult(AgentToolResultMessage),
    /// `compactionSummary`.
    #[serde(rename = "compactionSummary")]
    CompactionSummary(CompactionSummaryMessage),
    /// `branchSummary`.
    #[serde(rename = "branchSummary")]
    BranchSummary(BranchSummaryMessage),
    /// `custom`.
    #[serde(rename = "custom")]
    Custom(CustomMessage),
}

impl AgentMessage {
    /// The `role` string.
    pub fn role(&self) -> &'static str {
        match self {
            Self::System(_) => "system",
            Self::User(_) => "user",
            Self::Assistant(_) => "assistant",
            Self::ToolResult(_) => "toolResult",
            Self::CompactionSummary(_) => "compactionSummary",
            Self::BranchSummary(_) => "branchSummary",
            Self::Custom(_) => "custom",
        }
    }

    /// `message.timestamp`.
    pub fn timestamp(&self) -> f64 {
        match self {
            Self::System(m) => m.timestamp,
            Self::User(m) => m.timestamp,
            Self::Assistant(m) => m.timestamp,
            Self::ToolResult(m) => m.timestamp,
            Self::CompactionSummary(m) => m.timestamp,
            Self::BranchSummary(m) => m.timestamp,
            Self::Custom(m) => m.timestamp,
        }
    }

    /// A user text message.
    pub fn user_text(text: impl Into<String>, timestamp: f64) -> Self {
        Self::User(UserMessage { content: MessageContent::Blocks(vec![Content::text(text)]), timestamp })
    }

    /// The assistant message, when this is one.
    pub fn as_assistant(&self) -> Option<&AssistantMessage> {
        match self {
            Self::Assistant(m) => Some(m),
            _ => None,
        }
    }

    /// The message as JSON (pi's shape).
    pub fn to_json(&self) -> Value {
        aiden_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Parse pi's JSON shape.
    pub fn from_json(value: &Value) -> Option<Self> {
        aiden_json::from_value_ref(value).ok()
    }

    /// The four LLM roles as a pi-ai message (`defaultConvertToLlm` keeps only these).
    pub fn to_llm(&self) -> Option<Message> {
        match self {
            Self::System(m) => Some(Message::System(m.clone())),
            Self::User(m) => Some(Message::User(m.clone())),
            Self::Assistant(m) => Some(Message::Assistant(m.clone())),
            Self::ToolResult(m) => Some(Message::ToolResult(m.to_llm())),
            _ => None,
        }
    }
}

impl From<Message> for AgentMessage {
    fn from(message: Message) -> Self {
        match message {
            Message::System(m) => Self::System(m),
            Message::User(m) => Self::User(m),
            Message::Assistant(m) => Self::Assistant(m),
            Message::ToolResult(m) => Self::ToolResult(m.into()),
        }
    }
}

impl From<AssistantMessage> for AgentMessage {
    fn from(message: AssistantMessage) -> Self {
        Self::Assistant(message)
    }
}

/// pi-agent-core's `defaultConvertToLlm`: keep the four LLM roles.
pub fn default_convert_to_llm(messages: &[AgentMessage]) -> Vec<Message> {
    messages.iter().filter_map(AgentMessage::to_llm).collect()
}

/// The legacy harness `convertToLlm`: summaries and custom messages become user messages.
pub fn convert_to_llm(messages: &[AgentMessage]) -> Vec<Message> {
    messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::CompactionSummary(m) => Some(Message::User(UserMessage {
                content: MessageContent::Blocks(vec![Content::text(format!(
                    "{COMPACTION_SUMMARY_PREFIX}{}{COMPACTION_SUMMARY_SUFFIX}",
                    m.summary
                ))]),
                timestamp: m.timestamp,
            })),
            AgentMessage::BranchSummary(m) => Some(Message::User(UserMessage {
                content: MessageContent::Blocks(vec![Content::text(format!(
                    "{BRANCH_SUMMARY_PREFIX}{}{BRANCH_SUMMARY_SUFFIX}",
                    m.summary
                ))]),
                timestamp: m.timestamp,
            })),
            AgentMessage::Custom(m) => {
                let content = match &m.content {
                    MessageContent::Text(text) => MessageContent::Blocks(vec![Content::text(text.clone())]),
                    blocks @ MessageContent::Blocks(_) => blocks.clone(),
                };
                Some(Message::User(UserMessage { content, timestamp: m.timestamp }))
            }
            other => other.to_llm(),
        })
        .collect()
}

/// The text blocks of an assistant message joined with `separator`.
pub fn assistant_text(message: &AssistantMessage, separator: &str) -> String {
    message
        .content
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(separator)
}

/// The user-visible text of a user message.
pub fn user_text(message: &UserMessage) -> String {
    message.content.text("")
}
