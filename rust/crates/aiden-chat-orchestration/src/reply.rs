//! The assistant message a settled run saves, shared by the desktop and `aiden serve`.
//!
//! Ports the save half of `persistAssistant` (main/services/llm-client.ts): the reply keeps its
//! model, the run's timeline whenever it has steps or did not complete, the closed
//! `providerFailure`, `turnStats { version: 1, startedAt, finishedAt }`, and the turn's Git
//! checkpoint when one was recorded. A run with nothing to show (no text, reasoning, steps or
//! failure, and not a cancelled turn) saves nothing, and so does a run whose Stop gives the prompt
//! back.

use aiden_generation_core::contracts::{GenerationEnd, GenerationEventBody};
use aiden_json::{Object, Value};

/// `ASSISTANT_TURN_STATS_VERSION`.
pub const ASSISTANT_TURN_STATS_VERSION: u32 = 1;

fn timeline_steps(end: &GenerationEnd) -> usize {
    end.timeline.as_ref().and_then(|t| t.get("steps")).and_then(Value::as_array).map_or(0, Vec::len)
}

fn timeline_status(end: &GenerationEnd) -> Option<&str> {
    end.timeline.as_ref().and_then(|t| t.get("status")).and_then(Value::as_str)
}

/// `persistAssistant`'s skip rule: whether the settled run leaves a reply to save.
pub fn should_save_reply(end: &GenerationEnd) -> bool {
    let content = end.content.as_ref().map(ToString::to_string).unwrap_or_default();
    let reasoning = end.reasoning.as_ref().map(ToString::to_string).unwrap_or_default();
    // A Stop that takes its prompt back leaves no empty cancelled reply (`suppressEmptyStop`).
    !end.empty_output
        && (!content.trim().is_empty()
            || !reasoning.trim().is_empty()
            || timeline_steps(end) > 0
            || timeline_status(end) == Some("cancelled")
            || end.provider_failure.is_some())
}

/// `persisted.error`: all a person reads about why a write failed. The cause goes to the log.
const SAVE_ERROR: &str = "local storage failed";
const RUNTIME_FAILED: &str = "The local agent runtime failed.";

/// What a turn says when its reply could not be saved: `error` is the run's own failure, if it had
/// one, and `cancelled` whether it was stopped (`llm-client.ts`'s `chat:error` messages).
pub fn unsaved_reply_message(error: Option<&str>, cancelled: bool) -> String {
    match error {
        Some(crate::service::EMPTY_RESPONSE) => {
            format!("The model returned an empty response, and its steps could not be saved: {SAVE_ERROR}")
        }
        Some(RUNTIME_FAILED) => {
            format!("The local agent runtime failed, and the partial response could not be saved: {SAVE_ERROR}")
        }
        Some(error) => format!("{error} The partial response could not be saved: {SAVE_ERROR}"),
        None if cancelled => {
            format!("Generation stopped, and the partial response could not be saved: {SAVE_ERROR}")
        }
        None => format!("The response completed but could not be saved: {SAVE_ERROR}"),
    }
}

/// Turns the end of a run whose reply could not be saved into the error it reports: a reply that
/// was not saved is never sent as `done`. A stopped run keeps its `cancelled`.
pub fn report_unsaved_reply(body: &mut GenerationEventBody) {
    match body {
        GenerationEventBody::Done(end) => {
            let message = unsaved_reply_message(None, end.cancelled);
            *body = GenerationEventBody::Error { message, end: std::mem::take(end) };
        }
        GenerationEventBody::Error { message, end } => {
            *message = unsaved_reply_message(Some(message), end.cancelled);
        }
        _ => {}
    }
}

/// `turnStats` from the run's timeline (`startedAt`, and `finishedAt` no earlier than it).
pub fn turn_stats(end: &GenerationEnd, now_ms: f64) -> Option<Value> {
    let timeline = end.timeline_snapshot.as_ref().or(end.timeline.as_ref())?;
    let started = timeline.get("startedAt").and_then(Value::as_f64)?;
    let finished = timeline.get("finishedAt").and_then(Value::as_f64).unwrap_or(now_ms).max(started);
    let mut stats = Object::new();
    stats.insert("version", Value::from(f64::from(ASSISTANT_TURN_STATS_VERSION)));
    stats.insert("startedAt", Value::from(started));
    stats.insert("finishedAt", Value::from(finished));
    Some(Value::Object(stats))
}

/// The assistant message to append for a settled run.
pub fn assistant_reply(id: &str, end: &GenerationEnd, model: Option<&str>, created_at_ms: f64) -> Value {
    let mut message = Object::new();
    message.insert("id", Value::from(id));
    message.insert("role", Value::from("assistant"));
    message.insert("content", Value::String(end.content.clone().unwrap_or_default()));
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        message.insert("model", Value::from(model));
    }
    if let Some(reasoning) = end.reasoning.as_ref().filter(|r| !r.to_string().trim().is_empty()) {
        message.insert("reasoning", Value::String(reasoning.clone()));
    }
    if let Some(failure) = &end.provider_failure {
        message.insert("providerFailure", failure.clone());
    }
    if let Some(timeline) = &end.timeline {
        message.insert("timeline", timeline.clone());
    }
    if let Some(stats) = turn_stats(end, created_at_ms) {
        message.insert("turnStats", stats);
    }
    if let Some(checkpoint) = &end.turn_checkpoint {
        message.insert("turnCheckpoint", checkpoint.clone());
    }
    message.insert("createdAt", Value::from(created_at_ms));
    Value::Object(message)
}
