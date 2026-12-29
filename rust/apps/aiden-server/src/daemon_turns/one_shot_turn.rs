//! What a turn does differently for `aiden run`, whose chat and process end with it: the turn options
//! `unattended`, `oneShot`, `commandTimeoutMs` and `onSessionEvent` of
//! `packages/cli/src/daemon-chats.ts`, which that command always sets together.

use std::sync::Arc;
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::types::{ToolCall, Usage};
use aiden_shared::bots::routine_schedule::format_utc_iso_ms;
use aiden_tools::seam::ToolSpec;

use super::compaction::CompactionReason;

/// One thing that happened in the turn's session, in order.
#[derive(Debug, Clone)]
pub enum TurnEvent {
    /// The session's header, before everything else.
    Session {
        /// Session id.
        id: String,
        /// The folder the turn works in.
        cwd: String,
        /// Creation time, in milliseconds.
        created_at: f64,
    },
    /// A message is complete and part of the session. A reply that failed is reported too.
    MessageEnd(Box<AgentMessage>),
    /// A tool call starts.
    ToolStart(ToolCall),
    /// The history is about to be summarized.
    CompactionStart {
        /// Why.
        reason: CompactionReason,
    },
    /// The summary was written, or was not.
    CompactionEnd {
        /// Why it was needed.
        reason: CompactionReason,
        /// The request that did not fit is sent again.
        will_retry: bool,
        /// What was written, when something was.
        written: Option<Box<WrittenCompaction>>,
        /// The turn was stopped meanwhile.
        aborted: bool,
        /// Why it failed.
        error: Option<String>,
    },
    /// A request failed for a passing reason and is sent again after a wait.
    RetryStart {
        /// Which retry this is, from 1.
        attempt: u32,
        /// How many there may be.
        max_attempts: u32,
        /// How long it waits.
        delay_ms: f64,
        /// What the provider said.
        error: String,
    },
    /// The retries ended: with a reply, or with the last error.
    RetryEnd {
        /// How many it took.
        attempt: u32,
        /// The error that remained.
        error: Option<String>,
    },
}

/// What one compaction came to (Pi's `CompactionResult`).
#[derive(Debug, Clone)]
pub struct WrittenCompaction {
    /// The summary.
    pub summary: String,
    /// Context size before it.
    pub tokens_before: f64,
    /// Context size after it, by estimate.
    pub tokens_after: f64,
    /// What writing it used, when the provider said so.
    pub usage: Option<Usage>,
    /// The files the summarized part read and changed.
    pub details: Option<Value>,
}

impl WrittenCompaction {
    fn to_value(&self) -> Value {
        let mut result = Object::new();
        result.insert("summary", Value::from(self.summary.as_str()));
        result.insert("tokensBefore", Value::from(self.tokens_before));
        result.insert("estimatedTokensAfter", Value::from(self.tokens_after));
        if let Some(usage) = self.usage.as_ref().and_then(|usage| aiden_json::to_value(usage).ok()) {
            result.insert("usage", usage);
        }
        if let Some(details) = &self.details {
            result.insert("details", details.clone());
        }
        Value::Object(result)
    }
}

impl TurnEvent {
    /// The event as one `--json` record, in Pi's shape.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Session { id, cwd, created_at } => json!({
                "type": "session",
                "version": aiden_agent_runtime::journal::JSONL_FORMAT_VERSION,
                "id": id,
                "timestamp": format_utc_iso_ms(*created_at as i64),
                "cwd": cwd,
            }),
            Self::MessageEnd(message) => json!({
                "type": "message_end",
                "message": aiden_json::to_value(message).unwrap_or(Value::Null),
            }),
            Self::ToolStart(call) => json!({
                "type": "tool_execution_start",
                "toolCallId": call.id,
                "toolName": call.name,
                "args": Value::Object(call.arguments.clone()),
            }),
            Self::CompactionStart { reason } => json!({ "type": "compaction_start", "reason": reason.as_str() }),
            Self::RetryStart { attempt, max_attempts, delay_ms, error } => json!({
                "type": "auto_retry_start",
                "attempt": attempt,
                "maxAttempts": max_attempts,
                "delayMs": delay_ms,
                "errorMessage": error,
            }),
            Self::RetryEnd { attempt, error } => {
                let mut event = Object::new();
                event.insert("type", Value::from("auto_retry_end"));
                event.insert("success", Value::Bool(error.is_none()));
                event.insert("attempt", Value::from(*attempt));
                if let Some(error) = error {
                    event.insert("finalError", Value::from(error.as_str()));
                }
                Value::Object(event)
            }
            Self::CompactionEnd { reason, will_retry, written, aborted, error } => {
                let mut event = Object::new();
                event.insert("type", Value::from("compaction_end"));
                event.insert("reason", Value::from(reason.as_str()));
                if let Some(written) = written {
                    event.insert("result", written.to_value());
                }
                event.insert("aborted", Value::Bool(*aborted));
                event.insert("willRetry", Value::Bool(*will_retry));
                if let Some(error) = error {
                    event.insert("errorMessage", Value::from(error.as_str()));
                }
                Value::Object(event)
            }
        }
    }
}

/// Hears the events of a turn's session, in order.
pub type TurnEventListener = Arc<dyn Fn(&TurnEvent) + Send + Sync>;

/// Marks a turn as the only one of its chat and its process. Nobody can answer an approval, so the
/// folder must grant Full access and a hook's ask is refused; nobody sees a drawn visual, so those
/// tools are not offered; and a summary after the final answer is never read, so none is written.
#[derive(Clone)]
pub struct OneShotTurn {
    /// `run_command`'s limit. The model is told it, and the inactivity limit waits for the command.
    pub command_timeout: Duration,
    /// Hears every event of the session.
    pub on_event: TurnEventListener,
}

impl std::fmt::Debug for OneShotTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneShotTurn").field("command_timeout", &self.command_timeout).finish_non_exhaustive()
    }
}

impl OneShotTurn {
    pub(super) fn message(&self, message: impl Into<AgentMessage>) {
        (self.on_event)(&TurnEvent::MessageEnd(Box::new(message.into())));
    }

    /// Tells the model how long a command may run.
    pub(super) fn describe_limit(&self, tools: &mut [ToolSpec]) {
        let seconds = self.command_timeout.as_secs_f64();
        let plural = if seconds == 1.0 { "" } else { "s" };
        for tool in tools.iter_mut().filter(|tool| tool.name == "run_command") {
            tool.description.push_str(&format!(" A command is stopped after {seconds} second{plural}."));
        }
    }
}

/// Why a scheduled run got no answer. The provider's own words can repeat the key it refused, and this text is
/// stored and shown.
pub(super) fn scheduled_failure(error: Option<&str>) -> String {
    error.map_or_else(
        || "Scheduled inference failed.".to_owned(),
        |error| {
            format!("The model request failed ({}).", aiden_shared::provider_failure::provider_error_log_label(error))
        },
    )
}
