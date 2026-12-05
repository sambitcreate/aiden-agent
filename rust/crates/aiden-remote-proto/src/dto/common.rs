//! Small shared vocabularies.

use serde::{Deserialize, Serialize};

/// A message author on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The person.
    User,
    /// Aiden.
    Assistant,
}

/// `GENERATION_THINKING_LEVELS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    /// `off`
    Off,
    /// `low`
    Low,
    /// `medium`
    Medium,
    /// `high`
    High,
    /// `xhigh`
    Xhigh,
    /// `max`
    Max,
}

/// `ToolApprovalScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalScope {
    /// This call only.
    Once,
    /// The same tool and target for this chat.
    Chat,
    /// The same tool and target for this workspace, until revoked on the desktop.
    Always,
}

/// The decision a device sends for an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalDecision {
    /// Allow.
    Allow,
    /// Deny.
    Deny,
}

/// `AIDEN_REMOTE_RUN_INPUT_MODES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunInputMode {
    /// Steer the running turn.
    Steer,
    /// Queue a follow-up.
    Queue,
}

impl RunInputMode {
    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }
}
