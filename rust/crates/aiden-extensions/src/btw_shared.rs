//! Port of `renderer/shared/btw.ts`: BTW side-question protocol constants and event parser.

use aiden_json::Value;
use aiden_shared::js::is_safe_integer;
use serde::{Deserialize, Serialize};

/// `BTW_LIMITS`.
pub const BTW_QUESTION_CODE_POINTS: usize = 4_000;
/// `BTW_LIMITS.questionBytes`.
pub const BTW_QUESTION_BYTES: usize = 16_000;
/// `BTW_LIMITS.answerCodePoints`.
pub const BTW_ANSWER_CODE_POINTS: usize = 24_000;
/// `BTW_LIMITS.historyTurns`.
pub const BTW_HISTORY_TURNS: usize = 8;
/// `BTW_LIMITS.historyBytes`.
pub const BTW_HISTORY_BYTES: usize = 192 * 1024;
/// `BTW_LIMITS.contextMessages`.
pub const BTW_CONTEXT_MESSAGES: usize = 128;
/// `BTW_LIMITS.contextBytes`.
pub const BTW_CONTEXT_BYTES: usize = 512 * 1024;
/// `BTW_LIMITS.concurrentChats`.
pub const BTW_CONCURRENT_CHATS: usize = 2;
/// `BTW_LIMITS.timeoutMs`.
pub const BTW_TIMEOUT_MS: u64 = 120_000;
/// `BTW_LIMITS.lifecycleSettleGraceMs`.
pub const BTW_LIFECYCLE_SETTLE_GRACE_MS: u64 = 1_500;

/// `BtwTerminalStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BtwTerminalStatus {
    /// Completed.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
}

/// `BtwEventV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum BtwEventPayload {
    /// `started`.
    #[serde(rename_all = "camelCase")]
    Started {
        /// Question text.
        question: String,
        /// Whether prior BTW history was included.
        has_history: bool,
        /// Whether context was trimmed.
        context_trimmed: bool,
    },
    /// `delta`.
    Delta {
        /// Streamed text chunk.
        delta: String,
    },
    /// `reset`.
    Reset,
    /// `terminal`.
    #[serde(rename_all = "camelCase")]
    Terminal {
        /// Terminal status.
        status: BtwTerminalStatus,
        /// Final answer text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
        /// Error or cancellation message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Whether context was trimmed.
        context_trimmed: bool,
    },
    /// `cleared`.
    Cleared,
}

/// Envelope for `BtwEventV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BtwEventV1 {
    /// Wire version (always 1).
    pub version: u32,
    /// Chat id.
    pub chat_id: String,
    /// Request id.
    pub request_id: String,
    /// Monotonic sequence number.
    pub sequence: u64,
    /// Event body.
    #[serde(flatten)]
    pub payload: BtwEventPayload,
}

/// `BtwStartReceiptV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BtwStartReceiptV1 {
    /// Wire version (always 1).
    pub version: u32,
    /// Chat id.
    pub chat_id: String,
    /// Request id.
    pub request_id: String,
}

fn safe_identity(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if s.is_empty() || s.len() > 200 {
        return None;
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')) {
        return None;
    }
    Some(s.to_owned())
}

/// `parseBtwEvent`.
pub fn parse_btw_event(value: &Value) -> Option<BtwEventV1> {
    let obj = value.as_object()?;
    if obj.get("version")?.as_f64()? != 1.0 {
        return None;
    }
    let chat_id = safe_identity(obj.get("chatId"))?;
    let request_id = safe_identity(obj.get("requestId"))?;
    let seq = obj.get("sequence")?.as_f64()?;
    if !is_safe_integer(seq) || seq < 0.0 {
        return None;
    }
    let sequence = seq as u64;
    let payload = match obj.get("type")?.as_str()? {
        "started" => BtwEventPayload::Started {
            question: obj.get("question")?.as_str()?.to_owned(),
            has_history: obj.get("hasHistory")?.as_bool()?,
            context_trimmed: obj.get("contextTrimmed")?.as_bool()?,
        },
        "delta" => BtwEventPayload::Delta { delta: obj.get("delta")?.as_str()?.to_owned() },
        "reset" => BtwEventPayload::Reset,
        "cleared" => BtwEventPayload::Cleared,
        "terminal" => {
            let status = match obj.get("status")?.as_str()? {
                "completed" => BtwTerminalStatus::Completed,
                "failed" => BtwTerminalStatus::Failed,
                "cancelled" => BtwTerminalStatus::Cancelled,
                _ => return None,
            };
            let answer = match obj.get("answer") {
                None => None,
                Some(v) => Some(v.as_str()?.to_owned()),
            };
            let message = match obj.get("message") {
                None => None,
                Some(v) => Some(v.as_str()?.to_owned()),
            };
            let context_trimmed = obj.get("contextTrimmed")?.as_bool()?;
            BtwEventPayload::Terminal { status, answer, message, context_trimmed }
        }
        _ => return None,
    };
    Some(BtwEventV1 { version: 1, chat_id, request_id, sequence, payload })
}
