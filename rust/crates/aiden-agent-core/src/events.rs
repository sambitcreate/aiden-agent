//! `AgentEvent`.

use aiden_json::Value;
use aiden_pi_ai::AssistantMessageEvent;

use crate::message::{AgentMessage, AgentToolResultMessage};
use crate::tool::AgentToolResult;

/// `AgentEvent`.
#[allow(clippy::large_enum_variant, reason = "events are moved whole, as in pi")]
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// `agent_start`.
    AgentStart,
    /// `agent_end`.
    AgentEnd {
        /// The run's new messages.
        messages: Vec<AgentMessage>,
    },
    /// `turn_start`.
    TurnStart,
    /// `turn_end`.
    TurnEnd {
        /// The assistant message of the turn.
        message: AgentMessage,
        /// Its tool results.
        tool_results: Vec<AgentToolResultMessage>,
    },
    /// `message_start`.
    MessageStart {
        /// The message.
        message: AgentMessage,
    },
    /// `message_update`.
    MessageUpdate {
        /// The provider event.
        assistant_message_event: AssistantMessageEvent,
        /// The partial message.
        message: AgentMessage,
    },
    /// `message_end`.
    MessageEnd {
        /// The message.
        message: AgentMessage,
    },
    /// `tool_execution_start`.
    ToolExecutionStart {
        /// Call id.
        tool_call_id: String,
        /// Tool name.
        tool_name: String,
        /// Raw arguments.
        args: Value,
    },
    /// `tool_execution_update`.
    ToolExecutionUpdate {
        /// Call id.
        tool_call_id: String,
        /// Tool name.
        tool_name: String,
        /// Raw arguments.
        args: Value,
        /// The partial result.
        partial_result: AgentToolResult,
    },
    /// `tool_execution_end`.
    ToolExecutionEnd {
        /// Call id.
        tool_call_id: String,
        /// Tool name.
        tool_name: String,
        /// The result.
        result: AgentToolResult,
        /// Error flag.
        is_error: bool,
        /// Execution wall time.
        duration_ms: Option<f64>,
    },
}

impl AgentEvent {
    /// The `type` string.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AgentStart => "agent_start",
            Self::AgentEnd { .. } => "agent_end",
            Self::TurnStart => "turn_start",
            Self::TurnEnd { .. } => "turn_end",
            Self::MessageStart { .. } => "message_start",
            Self::MessageUpdate { .. } => "message_update",
            Self::MessageEnd { .. } => "message_end",
            Self::ToolExecutionStart { .. } => "tool_execution_start",
            Self::ToolExecutionUpdate { .. } => "tool_execution_update",
            Self::ToolExecutionEnd { .. } => "tool_execution_end",
        }
    }
}
