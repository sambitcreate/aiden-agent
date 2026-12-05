//! `cut-off-reply.ts`: continuing a reply the output limit or a dropped stream cut off.

use aiden_pi_ai::{AssistantMessage, Content, StopReason};

use aiden_agent_core::AgentMessage;

/// `MAX_CUT_OFF_CONTINUATIONS`.
pub const MAX_CUT_OFF_CONTINUATIONS: u32 = 2;

/// `CUT_OFF_CONTINUATION_TEXT`.
pub const CUT_OFF_CONTINUATION_TEXT: &str = "[Aiden host guard] Your previous reply was cut off before it finished. Continue exactly where it stopped, without repeating anything already written and without any preamble.";

/// `CutOffReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CutOffReason {
    /// `output-limit`.
    OutputLimit,
    /// `dropped`.
    Dropped,
}

impl CutOffReason {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutputLimit => "output-limit",
            Self::Dropped => "dropped",
        }
    }
}

fn has_visible_text(content: &[Content]) -> bool {
    content.iter().any(|b| matches!(b, Content::Text(t) if !t.text.trim().is_empty()))
}

/// `keptCutOffReply(message, reason)`.
pub fn kept_cut_off_reply(message: &AssistantMessage, reason: CutOffReason) -> Option<AssistantMessage> {
    match reason {
        CutOffReason::OutputLimit => {
            if message.stop_reason != StopReason::Length
                || message.content.iter().any(|b| matches!(b, Content::ToolCall(_)))
                || !has_visible_text(&message.content)
            {
                return None;
            }
            Some(message.clone())
        }
        CutOffReason::Dropped => {
            if message.stop_reason != StopReason::Error {
                return None;
            }
            let text: Vec<Content> =
                message.content.iter().filter(|b| matches!(b, Content::Text(_))).cloned().collect();
            if !has_visible_text(&text) {
                return None;
            }
            Some(AssistantMessage {
                content: text,
                stop_reason: StopReason::Length,
                error_message: None,
                ..message.clone()
            })
        }
    }
}

/// `cutOffContinuationMessage(timestamp)`.
pub fn cut_off_continuation_message(timestamp: f64) -> AgentMessage {
    AgentMessage::user_text(CUT_OFF_CONTINUATION_TEXT, timestamp)
}
