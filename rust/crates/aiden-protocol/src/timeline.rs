//! `renderer/shared/generation-timeline.ts`: the v3 generation timeline shapes and constants.
//! The parser and fold helpers port with `aiden-generation-core`.

use serde::{Deserialize, Serialize};

use crate::{Extra, JsString, Value};

/// `GENERATION_TIMELINE_VERSION`.
pub const GENERATION_TIMELINE_VERSION: u8 = 3;

/// `MAX_GENERATION_TIMELINE_STEPS`: every reader rejects a longer timeline.
pub const MAX_GENERATION_TIMELINE_STEPS: usize = 200;

/// `GENERATION_CANCELLATION_ORIGINS`, in TS order.
pub const GENERATION_CANCELLATION_ORIGINS: [&str; 6] = [
    "user_stop",
    "chat_deletion",
    "workspace_authority_change",
    "computer_use_disabled",
    "scheduled_task_cancel",
    "application_shutdown",
];

/// `AgentStepStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStepStatus {
    /// Not started.
    Pending,
    /// Waiting for the person.
    AwaitingApproval,
    /// In progress.
    Running,
    /// Done.
    Completed,
    /// Failed.
    Failed,
    /// Blocked by policy.
    Blocked,
    /// Cancelled.
    Cancelled,
}

impl AgentStepStatus {
    /// `isTerminalAgentStep`.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Blocked | Self::Cancelled)
    }
}

/// `GenerationTimelineStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GenerationTimelineStatus {
    /// In progress.
    Running,
    /// Finished.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
}

/// `GenerationCancellationOrigin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationCancellationOrigin {
    /// The person pressed Stop.
    UserStop,
    /// The chat was deleted.
    ChatDeletion,
    /// The workspace's authority changed.
    WorkspaceAuthorityChange,
    /// Computer use was turned off.
    ComputerUseDisabled,
    /// A scheduled task was cancelled.
    ScheduledTaskCancel,
    /// The app quit.
    ApplicationShutdown,
}

/// `lineChanges`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LineChanges {
    /// Lines added.
    pub additions: f64,
    /// Lines removed.
    pub deletions: f64,
}

/// `AgentToolStep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolStep {
    /// Step id.
    pub id: String,
    /// Position in the timeline.
    pub order: f64,
    /// Provider tool call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Activity label.
    pub label: JsString,
    /// Status.
    pub status: AgentStepStatus,
    /// Epoch milliseconds.
    pub started_at: f64,
    /// Epoch milliseconds.
    pub updated_at: f64,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    /// UTF-16 offset into the visible assistant text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_offset: Option<f64>,
    /// Line totals of a completed file mutation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_changes: Option<LineChanges>,
    /// Workspace-relative file or directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<JsString>,
    /// Single-line object of the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<JsString>,
    /// Set only when the person pressed Stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by_user: Option<bool>,
    /// `producedFile`, `questionnaire`, `extraction`, `recording` and unknown keys.
    #[serde(flatten)]
    pub extra: Extra,
}

/// `AgentThinkingStep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentThinkingStep {
    /// Step id.
    pub id: String,
    /// Position in the timeline.
    pub order: f64,
    /// Epoch milliseconds.
    pub started_at: f64,
    /// Epoch milliseconds.
    pub updated_at: f64,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    /// UTF-16 offset into the visible assistant text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_offset: Option<f64>,
    /// UTF-16 offset into the reasoning text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_start_offset: Option<f64>,
    /// UTF-16 offset into the reasoning text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_end_offset: Option<f64>,
    /// Host-measured reasoning time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    /// Keys this build does not model.
    #[serde(flatten)]
    pub extra: Extra,
}

/// `AgentStep`, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AgentStep {
    /// `kind: "tool"`.
    Tool(AgentToolStep),
    /// `kind: "thinking"`.
    Thinking(AgentThinkingStep),
}

impl AgentStep {
    /// Step id.
    pub fn id(&self) -> &str {
        match self {
            Self::Tool(step) => &step.id,
            Self::Thinking(step) => &step.id,
        }
    }
}

/// `GenerationClaimCheck`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationClaimCheck {
    /// Always `"unverified_success"` today.
    pub kind: String,
    /// Steps whose outcomes conflict with the response.
    pub step_ids: Vec<String>,
}

/// `GenerationTimeline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationTimeline {
    /// 1, 2 or 3; legacy versions are kept on replay.
    pub version: u8,
    /// Generation id.
    pub generation_id: String,
    /// Status.
    pub status: GenerationTimelineStatus,
    /// Epoch milliseconds.
    pub started_at: f64,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    /// Steps in order.
    pub steps: Vec<AgentStep>,
    /// First-writer-wins cancellation provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancellation_origin: Option<GenerationCancellationOrigin>,
    /// Post-turn outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_check: Option<GenerationClaimCheck>,
    /// Keys this build does not model.
    #[serde(flatten)]
    pub extra: Extra,
}

impl GenerationTimeline {
    /// The raw JSON shape (for callers that still hold untyped data).
    pub fn to_value(&self) -> Result<Value, aiden_json::Error> {
        aiden_json::to_value(self)
    }
}
