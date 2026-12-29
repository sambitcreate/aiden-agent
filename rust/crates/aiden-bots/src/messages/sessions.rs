//! Bot session ports the message courier drives: the Rust seam for
//! `main/services/bot-runtime/bot-session-service.ts`.
//!
//! The TS courier awaits promises; the Rust courier registers completion callbacks and keeps a
//! synchronous event loop. `await_reply` returns a cancel handle, called when the last delivery
//! observing a submission stops caring (never when the session itself should stop).

use serde::{Deserialize, Serialize};

/// `BotSessionState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotSessionState {
    /// Nothing is running.
    Idle,
    /// A turn is running.
    Running {
        /// Its submission.
        submission_id: String,
    },
    /// A turn is waiting for Resume.
    Interrupted {
        /// Its submission.
        submission_id: String,
    },
    /// The Bot has no model.
    NeedsModel,
    /// The Bot's model cannot be used right now.
    ModelError {
        /// The person-facing message.
        message: String,
    },
    /// Another live process holds the profile.
    Unavailable {
        /// Why (always `held_by_live_process` in TS).
        reason: String,
    },
    /// The person paused the Bot.
    Paused {
        /// Since when.
        since: i64,
        /// Who paused it.
        by: String,
        /// The interrupted submission, when any.
        interrupted: Option<String>,
    },
}

impl BotSessionState {
    /// The TS `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running { .. } => "running",
            Self::Interrupted { .. } => "interrupted",
            Self::NeedsModel => "needs_model",
            Self::ModelError { .. } => "model_error",
            Self::Unavailable { .. } => "unavailable",
            Self::Paused { .. } => "paused",
        }
    }
}

/// `BotReplyOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotReplyOutcome {
    /// The turn produced an answer.
    Completed {
        /// The answer text.
        text: String,
    },
    /// The turn failed.
    Failed {
        /// The person-facing error.
        error: String,
    },
    /// No answer now.
    Interrupted {
        /// Whether the turn ended without one for good.
        settled: bool,
    },
}

/// `BotMessageInputMetadata["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageInputKind {
    /// The Bot is asked to answer a message.
    Request,
    /// The Bot is asked to consider a reply.
    Reply,
}

/// `BotMessageInputMetadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageInputMetadata {
    /// Request or reply.
    pub kind: BotMessageInputKind,
    /// The delivery.
    pub delivery_id: String,
    /// The other Bot.
    pub bot_id: String,
    /// The other Bot's name.
    pub bot_name: String,
    /// The message or reply text.
    pub text: String,
    /// The delivery deadline.
    pub deadline: i64,
}

/// The `BotSendInput` fields the courier sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSendInput {
    /// The framed turn input.
    pub text: String,
    /// The stable request id.
    pub request_id: String,
    /// Only start when the Bot is idle.
    pub if_idle: bool,
    /// Refuse a paused (interrupted) turn instead of dismissing it.
    pub if_not_interrupted: bool,
    /// The Bot message this turn serves.
    pub bot_message: Option<BotMessageInputMetadata>,
}

impl BotSendInput {
    /// A send the courier accepts.
    pub fn new(text: String, request_id: String) -> Self {
        Self { text, request_id, if_idle: true, if_not_interrupted: true, bot_message: None }
    }
}

/// The accepted send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSendResult {
    /// The submission.
    pub submission_id: String,
    /// Whether an identical request id was already accepted.
    pub deduped: bool,
}

/// `BotSessionError`: `reason` is Pi's code, `name` the error class.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BotSessionError {
    /// The person-facing message.
    pub message: String,
    /// Pi's reason code.
    pub reason: Option<String>,
    /// The error class name (`ConversationBusy`).
    pub name: Option<String>,
}

impl BotSessionError {
    /// A refusal with a reason code.
    pub fn reason(reason: &str, message: impl Into<String>) -> Self {
        Self { message: message.into(), reason: Some(reason.to_owned()), name: None }
    }

    /// The busy admission error (`ConversationBusy`).
    pub fn conversation_busy(message: impl Into<String>) -> Self {
        Self { message: message.into(), reason: None, name: Some("ConversationBusy".to_owned()) }
    }

    /// `reason(e)`: the reason code, or `bot_busy` for a busy error class.
    pub fn reason_code(&self) -> &str {
        match self.reason.as_deref() {
            Some(reason) => reason,
            None if self.name.as_deref() == Some("ConversationBusy") => "bot_busy",
            None => "",
        }
    }
}

/// Completion callback of one reply wait.
pub type BotReplyWait = Box<dyn FnOnce(BotReplyOutcome) + Send>;
/// Completion callback of one durable tool task.
pub type BotTaskWait = Box<dyn FnOnce(bool) + Send>;

/// The session service ports the courier uses.
pub trait BotMessageSessions: Send + Sync {
    /// Whether the Bots' sessions are open here. While another Aiden has them, every other answer of
    /// this trait says only that, and nothing about a delivery.
    fn ready(&self) -> bool;
    /// Accept one turn.
    fn send(&self, bot_id: &str, input: &BotSendInput) -> Result<BotSendResult, BotSessionError>;
    /// The Bot's current state.
    fn state(&self, bot_id: &str) -> BotSessionState;
    /// The submission a request id was accepted as, when it still exists.
    fn submission_for_request(&self, bot_id: &str, request_id: &str) -> Option<String>;
    /// Watch one submission. `done` runs once with its outcome; the returned handle stops the
    /// watch without stopping the turn.
    fn await_reply(&self, bot_id: &str, submission_id: &str, done: BotReplyWait) -> Box<dyn FnOnce() + Send>;
    /// Mark a silent completed turn.
    fn mark_silent(&self, bot_id: &str, submission_id: &str);
    /// Append a transcript entry.
    fn append_entry(&self, bot_id: &str, kind: &str, data: aiden_json::Value) -> Result<(), String>;
    /// Watch a durable tool task; `None` when the wiring has no durable tool tasks.
    fn await_message_task_settlement(
        &self,
        bot_id: &str,
        task_id: &str,
        done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>>;
}

/// The Rust `AbortSignal` a caller can hand to `post` and to approval requests.
pub use super::shared::BotMessageCancel as BotMessageSignal;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_errors_classify_busy_by_class_name() {
        let busy =
            BotSessionError { message: "busy".to_owned(), reason: None, name: Some("ConversationBusy".to_owned()) };
        assert_eq!(busy.reason_code(), "bot_busy");
        let paused = BotSessionError::reason("paused_by_person", "paused");
        assert_eq!(paused.reason_code(), "paused_by_person");
        assert_eq!(BotSessionError::reason("x", "y").reason_code(), "x");
    }

    #[test]
    fn cancelled_signal_runs_listeners_once() {
        let signal = crate::messages::shared::BotMessageCancel::new();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        signal.on_cancel(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        signal.cancel();
        signal.cancel();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(signal.is_cancelled());
    }
}
