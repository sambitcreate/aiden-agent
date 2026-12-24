//! What a turn does differently for `aiden run`, whose chat and process end with it: the turn options
//! `unattended`, `oneShot`, `commandTimeoutMs`, `thinkingLevel` and `onSessionEvent` of
//! `packages/cli/src/daemon-chats.ts`, which that command always sets together.

use std::sync::Arc;
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::types::ToolCall;
use aiden_shared::bots::routine_schedule::format_utc_iso_ms;
use aiden_tools::seam::ToolSpec;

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
    CompactionStart,
    /// The summary was written, or was not.
    CompactionEnd {
        /// The summary, when one was written.
        summary: Option<String>,
        /// Context size before it.
        tokens_before: f64,
        /// The turn was stopped meanwhile.
        aborted: bool,
        /// Why it failed.
        error: Option<String>,
    },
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
            Self::CompactionStart => json!({ "type": "compaction_start", "reason": "threshold" }),
            Self::CompactionEnd { summary, tokens_before, aborted, error } => {
                let mut event = Object::new();
                event.insert("type", Value::from("compaction_end"));
                event.insert("reason", Value::from("threshold"));
                if let Some(summary) = summary {
                    event.insert("result", json!({ "summary": summary, "tokensBefore": tokens_before }));
                }
                event.insert("aborted", Value::Bool(*aborted));
                event.insert("willRetry", Value::Bool(false));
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
    /// The thinking level to ask for. `None` asks for no thinking.
    pub thinking_level: Option<String>,
    /// Hears every event of the session.
    pub on_event: TurnEventListener,
}

impl std::fmt::Debug for OneShotTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneShotTurn")
            .field("command_timeout", &self.command_timeout)
            .field("thinking_level", &self.thinking_level)
            .finish_non_exhaustive()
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
