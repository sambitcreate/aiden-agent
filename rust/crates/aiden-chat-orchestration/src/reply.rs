//! The assistant message a settled run saves, shared by the desktop and `aiden serve`.
//!
//! Ports the save half of `persistAssistant` (main/services/llm-client.ts): the reply keeps its
//! model, the run's timeline whenever it has steps or did not complete, the closed
//! `providerFailure`, and `turnStats { version: 1, startedAt, finishedAt }`. A run with nothing to
//! show (no text, reasoning, steps or failure, and not a cancelled turn) saves nothing, and so does
//! a run whose Stop gives the prompt back.

use aiden_generation_core::contracts::GenerationEnd;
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
    message.insert("createdAt", Value::from(created_at_ms));
    Value::Object(message)
}
