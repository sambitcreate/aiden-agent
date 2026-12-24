//! `run-event-projection.ts`: generation notifications to phone stream events.

use std::collections::HashMap;

use aiden_generation_core::contracts::GenerationEvent;
use aiden_json::{JsString, Object, Value};

/// `MAX_DELTA_TEXT_LENGTH` (UTF-16 units).
pub const MAX_DELTA_TEXT_LENGTH: usize = 200_000;
/// `MAX_COALESCED_DELTA_EVENT_BYTES`.
pub const MAX_COALESCED_DELTA_EVENT_BYTES: usize = 256 * 1_024;

/// `AidenRemoteStreamState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    /// `queued`.
    Queued,
    /// `running`.
    Running,
    /// `waiting_for_approval`.
    WaitingForApproval,
    /// `reconciling`.
    Reconciling,
    /// `done`.
    Done,
    /// `error`.
    Error,
    /// `cancelled`.
    Cancelled,
    /// `interrupted`.
    Interrupted,
}

impl StreamState {
    /// Every state.
    pub const ALL: [Self; 8] = [
        Self::Queued,
        Self::Running,
        Self::WaitingForApproval,
        Self::Reconciling,
        Self::Done,
        Self::Error,
        Self::Cancelled,
        Self::Interrupted,
    ];

    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::Reconciling => "reconciling",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    /// Parses a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == value)
    }

    /// `terminal(state)`.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Error | Self::Cancelled | Self::Interrupted)
    }
}

/// `boundedText(value, maximum)`: a UTF-16 prefix with lone surrogates replaced.
pub fn bounded_text(value: Option<&Value>, maximum: usize) -> String {
    let Some(text) = value.and_then(Value::as_js_string) else { return String::new() };
    bounded_js(text, maximum)
}

/// [`bounded_text`] over a `JsString`.
pub fn bounded_js(text: &JsString, maximum: usize) -> String {
    let units = text.to_utf16();
    let sliced = &units[..units.len().min(maximum)];
    char::decode_utf16(sliced.iter().copied()).map(|r| r.unwrap_or('\u{FFFD}')).collect()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `isCoalescibleDelta`.
pub fn is_coalescible_delta(event_type: &str) -> bool {
    event_type == "text_delta" || event_type == "reasoning_delta"
}

/// `mergeDeltaPayload`.
pub fn merge_delta_payload(event_type: &str, previous: &Object, next: &Object) -> Option<Object> {
    if !is_coalescible_delta(event_type) {
        return None;
    }
    let previous = previous.get("text")?.as_str()?;
    let next = next.get("text")?.as_str()?;
    if utf16_len(previous) + utf16_len(next) > MAX_DELTA_TEXT_LENGTH {
        return None;
    }
    let mut merged = Object::new();
    merged.insert("text", format!("{previous}{next}").into());
    Some(merged)
}

/// `RunProjectionState`.
#[derive(Debug, Default, Clone)]
pub struct RunProjectionState {
    tool_counter: u64,
    active_tools: HashMap<String, Vec<String>>,
}

impl RunProjectionState {
    /// Forgets open tool calls.
    pub fn clear(&mut self) {
        self.active_tools.clear();
    }
}

/// `RunProjectionContext`.
#[derive(Debug, Clone)]
pub struct RunProjectionContext<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Turn id.
    pub turn_id: &'a str,
    /// Last sequence in the journal.
    pub last_sequence: u64,
    /// The device asked to cancel.
    pub cancel_requested: bool,
    /// `device` or `server`.
    pub cancellation_source: &'a str,
}

/// One projected event.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedEvent {
    /// Event type.
    pub event_type: &'static str,
    /// Payload in TS key order.
    pub payload: Object,
    /// Terminal event.
    pub terminal: bool,
    /// Resulting stream state.
    pub state: StreamState,
}

/// `RunContentProjection`.
#[derive(Debug, Clone, PartialEq)]
pub enum RunContentProjection {
    /// An event to append.
    Event(ProjectedEvent),
    /// Nothing to show.
    Ignored,
    /// A channel this projection does not own.
    Unhandled,
}

fn event(event_type: &'static str, payload: Object, terminal: bool, state: StreamState) -> RunContentProjection {
    RunContentProjection::Event(ProjectedEvent { event_type, payload, terminal, state })
}

fn obj(pairs: &[(&str, Value)]) -> Object {
    let mut object = Object::new();
    for (key, value) in pairs {
        object.insert(*key, value.clone());
    }
    object
}

fn timeline_status(value: Option<&Value>) -> Option<String> {
    let parsed = aiden_generation_core::timeline::parse_generation_timeline_value(
        value?,
        None,
        None,
        &crate::recaps::HostRecaps,
    )?;
    parsed.get("status").and_then(Value::as_str).map(str::to_owned)
}

fn cancelled_projection(payload: &Object, context: &RunProjectionContext<'_>) -> Option<RunContentProjection> {
    if !context.cancel_requested
        && payload.get("cancelled").and_then(Value::as_bool) != Some(true)
        && timeline_status(payload.get("timeline")).as_deref() != Some("cancelled")
    {
        return None;
    }
    let source = if context.cancel_requested { context.cancellation_source } else { "server" };
    Some(event("cancelled", obj(&[("source", source.into())]), true, StreamState::Cancelled))
}

/// `projectRunContentNotification(state, channel, payload, context)`.
pub fn project_run_content_notification(
    state: &mut RunProjectionState,
    channel: &str,
    payload: &Object,
    context: &RunProjectionContext<'_>,
) -> RunContentProjection {
    match channel {
        // Live command output is for an open panel of this computer's window only. No Rust sender
        // uses this channel; one that did must not reach a journal or a phone.
        "chat:command-output" => RunContentProjection::Ignored,
        "chat:delta" => {
            if payload.get("reset").and_then(Value::as_bool) == Some(true) {
                let next = context.last_sequence + 2;
                return event(
                    "snapshot",
                    obj(&[
                        ("chatId", context.chat_id.into()),
                        ("turnId", context.turn_id.into()),
                        ("reason", "reset".into()),
                        ("nextSequence", Value::from(next as f64)),
                    ]),
                    false,
                    StreamState::Reconciling,
                );
            }
            let text = bounded_text(payload.get("delta"), MAX_DELTA_TEXT_LENGTH);
            if text.is_empty() {
                RunContentProjection::Ignored
            } else {
                event("text_delta", obj(&[("text", text.into())]), false, StreamState::Running)
            }
        }
        "chat:reasoning-delta" => {
            let text = bounded_text(payload.get("delta"), MAX_DELTA_TEXT_LENGTH);
            if text.is_empty() {
                RunContentProjection::Ignored
            } else {
                event("reasoning_delta", obj(&[("text", text.into())]), false, StreamState::Running)
            }
        }
        "chat:status" => event("status", obj(&[("state", "running".into())]), false, StreamState::Running),
        "chat:tool" => {
            let name = Some(bounded_text(payload.get("toolName"), 120))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Tool".into());
            let phase = payload.get("phase").and_then(Value::as_str);
            if phase == Some("call") {
                state.tool_counter += 1;
                let tool_id = format!("tool_{}", state.tool_counter);
                state.active_tools.entry(name.clone()).or_default().push(tool_id.clone());
                return event(
                    "tool_started",
                    obj(&[("toolId", tool_id.into()), ("name", name.into())]),
                    false,
                    StreamState::Running,
                );
            }
            let queue = state.active_tools.entry(name.clone()).or_default();
            let tool_id = if queue.is_empty() { None } else { Some(queue.remove(0)) };
            if queue.is_empty() {
                state.active_tools.remove(&name);
            }
            let tool_id = tool_id.unwrap_or_else(|| {
                state.tool_counter += 1;
                format!("tool_{}", state.tool_counter)
            });
            let status = if phase == Some("result") { "succeeded" } else { "failed" };
            event(
                "tool_finished",
                obj(&[("toolId", tool_id.into()), ("status", status.into())]),
                false,
                StreamState::Running,
            )
        }
        "chat:timeline" => {
            let parsed = payload.get("timeline").and_then(|timeline| {
                aiden_generation_core::timeline::parse_generation_timeline_value(
                    timeline,
                    None,
                    None,
                    &crate::recaps::HostRecaps,
                )
            });
            parsed.map_or(RunContentProjection::Ignored, |timeline| {
                event("timeline", obj(&[("timeline", timeline)]), false, StreamState::Running)
            })
        }
        "chat:error" => cancelled_projection(payload, context).unwrap_or_else(|| {
            event(
                "error",
                obj(&[
                    ("code", "internal_error".into()),
                    ("message", "The model provider could not complete this response.".into()),
                ]),
                true,
                StreamState::Error,
            )
        }),
        "chat:done" => {
            if let Some(cancelled) = cancelled_projection(payload, context) {
                return cancelled;
            }
            let settled_id =
                bounded_text(payload.get("settlement").and_then(|s| s.get("message")).and_then(|m| m.get("id")), 128);
            let message_id = if !settled_id.is_empty() {
                settled_id
            } else {
                let messages = payload.get("chat").and_then(|c| c.get("messages")).and_then(Value::as_array);
                let assistant = messages
                    .and_then(|m| m.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("assistant")));
                let id = bounded_text(assistant.and_then(|a| a.get("id")), 128);
                if id.is_empty() { format!("assistant_{}", context.turn_id) } else { id }
            };
            event("done", obj(&[("messageId", message_id.into())]), true, StreamState::Done)
        }
        _ => RunContentProjection::Unhandled,
    }
}

/// `streams::project_event`: one `GenerationEvent` as `(channel, IPC payload)`, the input every
/// stream projection consumes. `None` for events without a notification.
pub fn notification_of(event: &GenerationEvent) -> Option<(&'static str, Object)> {
    let channel = event.channel()?;
    let payload = event.notification_payload()?;
    let Value::Object(payload) = payload else { return None };
    Some((channel, payload))
}

/// Projects a `GenerationEvent` straight to its phone event (approvals and questions are owned by
/// the stream service; this covers run content).
pub fn project_event(
    state: &mut RunProjectionState,
    event: &GenerationEvent,
    context: &RunProjectionContext<'_>,
) -> RunContentProjection {
    match notification_of(event) {
        Some((channel, payload)) => project_run_content_notification(state, channel, &payload, context),
        None => RunContentProjection::Ignored,
    }
}
