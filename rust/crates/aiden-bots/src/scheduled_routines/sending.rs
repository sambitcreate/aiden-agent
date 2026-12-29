//! What the Bot answers to a routine's prompt, and what a run ends with when it can't take it.

use super::ExecError;
use crate::routine_failure::{BotRoutineFailureInput, classify_bot_routine_failure};

/// What sending a routine's prompt gives.
pub type BotRoutineSent = Result<BotRoutineSendResult, BotRoutineSendError>;

/// Send refusal error with optional structured `BotSessionError` reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineSendError {
    /// Human-readable message.
    pub message: String,
    /// Optional `BotSessionError` reason (e.g. `"needs_model"`, `"bot_paused"`, `"paused_by_person"`).
    pub reason: Option<String>,
    /// Optional runtime authority refusal behind it (`BotRuntimeAuthorityError.classification`).
    pub authority: Option<String>,
}

impl BotRoutineSendError {
    /// Plain error message without a session reason.
    pub fn plain(msg: impl Into<String>) -> Self {
        Self { message: msg.into(), reason: None, authority: None }
    }

    /// Structured `BotSessionError`.
    pub fn session(reason: impl Into<String>, msg: impl Into<String>) -> Self {
        Self { message: msg.into(), reason: Some(reason.into()), authority: None }
    }
}

/// Send result (`{ submissionId, deduped }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineSendResult {
    /// Submission ID.
    pub submission_id: String,
    /// True if already admitted.
    pub deduped: bool,
}

/// What a run ends with when the Bot could not take its prompt.
pub(super) fn send_failure(error: BotRoutineSendError) -> ExecError {
    if error.reason.is_none() && error.authority.is_none() {
        return ExecError::Plain(error.message);
    }
    ExecError::Failure {
        failure: classify_bot_routine_failure(BotRoutineFailureInput {
            session_reason: error.reason.as_deref(),
            authority: error.authority.as_deref(),
            detail: Some(&error.message),
            reason: None,
        }),
        message: error.message,
    }
}
