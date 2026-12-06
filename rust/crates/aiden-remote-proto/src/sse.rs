//! Chat stream events and their SSE framing.
//!
//! - [`StreamEvent`] is the envelope `{protocolVersion, streamId, sequence, timestamp, type,
//!   terminal, payload}`; [`parse_stream_event`] ports `parseAidenRemoteStreamEvent` (an unknown
//!   nonterminal type reads as `None`, an unknown terminal type fails).
//! - [`parse_sse_frames`] ports `parseAidenSseFrames`, [`reconcile_sse_frames`] ports
//!   `reconcileAidenSseFrames` (resume by id, skip duplicates and unknown nonterminal events,
//!   demand a reconcile on any gap, foreign stream or event after a terminal one), and
//!   [`assert_ordered_events`] ports `assertOrderedAidenRemoteEvents`.
//! - [`encode_sse_frame`] writes one `id:`/`data:` frame the way the host does.

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

use crate::error::{ProtoError, fail};
use crate::limits::{MAX_EVENT_PAYLOAD_KEYS, MAX_SAFE_INTEGER, MAX_SSE_FRAME_BYTES, PROTOCOL_VERSION};
use crate::strict_json::{assert_json_value, parse_remote_json};
use crate::text::scalar_len;
use crate::time::parse_rfc3339;
use crate::tokens::{ErrorCode, EventType};

/// `AIDEN_REMOTE_SNAPSHOT_REASONS`.
pub const SNAPSHOT_REASONS: &[&str] = &["gap", "reset"];
/// `status` event states.
pub const STATUS_EVENT_STATES: &[&str] = &["queued", "running", "waiting_for_approval", "reconciling"];

/// `AidenRemoteStreamEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamEvent {
    /// Always [`PROTOCOL_VERSION`].
    pub protocol_version: u8,
    /// The stream.
    pub stream_id: String,
    /// 1-based, contiguous within a stream.
    pub sequence: u64,
    /// Strict RFC 3339.
    pub timestamp: String,
    /// The event type.
    #[serde(rename = "type")]
    pub event_type: EventType,
    /// `done`, `error` and `cancelled` only.
    pub terminal: bool,
    /// The type's payload.
    pub payload: Object,
}

impl StreamEvent {
    /// The event as a JSON value.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("protocolVersion", Value::Number(f64::from(self.protocol_version)));
        object.insert("streamId", Value::from(self.stream_id.as_str()));
        object.insert("sequence", Value::Number(self.sequence as f64));
        object.insert("timestamp", Value::from(self.timestamp.as_str()));
        object.insert("type", Value::from(self.event_type.as_str()));
        object.insert("terminal", Value::Bool(self.terminal));
        object.insert("payload", Value::Object(self.payload.clone()));
        Value::Object(object)
    }

    /// `JSON.stringify(event)`.
    pub fn to_json(&self) -> String {
        aiden_json::to_string(&self.to_value())
    }
}

/// `requiredString` (fixture wording).
fn required_string<'a>(record: &'a Object, key: &str) -> Result<&'a str, ProtoError> {
    match record.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.as_str()),
        _ => fail(format!("Aiden Remote fixture field {key} must be a non-empty string.")),
    }
}

/// `assertBoundedString`.
fn bounded_string<'a>(record: &'a Object, key: &str, maximum: usize) -> Result<&'a str, ProtoError> {
    let value = required_string(record, key)?;
    if scalar_len(value) > maximum {
        return fail(format!("Aiden Remote field {key} exceeds {maximum} characters."));
    }
    Ok(value)
}

/// `Number.isSafeInteger`.
pub fn safe_integer(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(number))
            if number.is_finite() && number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER as f64 =>
        {
            Some(*number as i64)
        }
        _ => None,
    }
}

fn payload_keys(event_type: EventType) -> &'static [&'static str] {
    match event_type {
        EventType::Snapshot => &["chatId", "turnId", "nextSequence"],
        EventType::Status => &["state"],
        EventType::TextDelta | EventType::ReasoningDelta => &["text"],
        EventType::ToolStarted => &["toolId", "name"],
        EventType::ToolFinished => &["toolId", "status"],
        EventType::Timeline => &["timeline"],
        EventType::ApprovalRequired => &["approvalId", "summary", "expiresAt"],
        EventType::QuestionRequired => &["promptId", "questions", "expiresAt"],
        EventType::AppControlsChanged => &["revision"],
        EventType::Done => &["messageId"],
        EventType::Error => &["code", "message"],
        EventType::Cancelled => &["source"],
        EventType::TaskUpdate | EventType::AgentsUpdate | EventType::Heartbeat => &[],
    }
}

/// `validateEventPayload`.
fn validate_payload(event_type: EventType, payload: &Object, stream_id: &str) -> Result<(), ProtoError> {
    if matches!(event_type, EventType::TaskUpdate | EventType::AgentsUpdate) {
        // The task-progress and agent-roster projections port with chat progress (v0.3); until
        // then only their stream binding is checked.
        if payload.get("chatId").and_then(Value::as_str) != Some(stream_id) {
            return fail(format!("{} payload chatId must match the event streamId.", event_type.as_str()));
        }
        return Ok(());
    }
    let keys = payload_keys(event_type);
    let name = event_type.as_str();
    for key in payload.keys() {
        let allowed = keys.contains(&key.as_str()) || (event_type == EventType::Snapshot && key == "reason");
        if !allowed {
            return fail(format!("{name} payload contains unsupported field {key}."));
        }
    }
    for key in keys {
        if !payload.contains_key(key) {
            return fail(format!("{name} payload is missing required field {key}."));
        }
    }
    let string = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or_default();
    match event_type {
        EventType::AppControlsChanged => {
            if safe_integer(payload.get("revision")).is_none_or(|revision| revision < 0) {
                return fail("Invalid app control revision.");
            }
        }
        EventType::Snapshot => {
            bounded_string(payload, "chatId", 128)?;
            bounded_string(payload, "turnId", 128)?;
            if safe_integer(payload.get("nextSequence")).is_none_or(|next| next < 1) {
                return fail("snapshot nextSequence must be positive.");
            }
            if let Some(reason) = payload.get("reason")
                && reason.as_str().is_none_or(|reason| !SNAPSHOT_REASONS.contains(&reason))
            {
                return fail("snapshot reason is invalid.");
            }
        }
        EventType::Status => {
            let state = required_string(payload, "state")?;
            if !STATUS_EVENT_STATES.contains(&state) {
                return fail("status state is invalid.");
            }
        }
        EventType::TextDelta | EventType::ReasoningDelta => {
            bounded_string(payload, "text", 200_000)?;
        }
        EventType::ToolStarted => {
            bounded_string(payload, "toolId", 128)?;
            bounded_string(payload, "name", 120)?;
        }
        EventType::ToolFinished => {
            bounded_string(payload, "toolId", 128)?;
            if !["succeeded", "failed", "cancelled"].contains(&required_string(payload, "status")?) {
                return fail("tool status is invalid.");
            }
        }
        EventType::Timeline => {
            if !is_structural_timeline(payload.get("timeline")) {
                return fail("timeline payload must contain a renderer-safe generation timeline.");
            }
        }
        EventType::ApprovalRequired => {
            bounded_string(payload, "approvalId", 128)?;
            bounded_string(payload, "summary", 2_000)?;
            parse_rfc3339(required_string(payload, "expiresAt")?, "Approval expiry")?;
        }
        EventType::QuestionRequired => {
            bounded_string(payload, "promptId", 128)?;
            if !is_structural_question_list(payload.get("questions")) {
                return fail("question_required payload must contain valid questions.");
            }
            parse_rfc3339(required_string(payload, "expiresAt")?, "Question expiry")?;
        }
        EventType::Done => {
            bounded_string(payload, "messageId", 128)?;
        }
        EventType::Error => {
            let code = bounded_string(payload, "code", 80)?;
            if ErrorCode::parse(code).is_none() {
                return fail("stream error code is invalid.");
            }
            bounded_string(payload, "message", 2_000)?;
        }
        EventType::Cancelled => {
            if !["device", "server"].contains(&string("source")) {
                required_string(payload, "source")?;
                return fail("cancellation source is invalid.");
            }
        }
        EventType::Heartbeat | EventType::TaskUpdate | EventType::AgentsUpdate => {}
    }
    Ok(())
}

/// The structural half of `parseGenerationTimeline`: a version 1–3 timeline the shared model
/// reads, with at most 200 steps. The offset, fold and recap checks port with
/// `aiden-generation-core`, which a journal migration also relies on.
fn is_structural_timeline(value: Option<&Value>) -> bool {
    let Some(value) = value else { return false };
    let steps_ok = value
        .get("steps")
        .and_then(Value::as_array)
        .is_some_and(|steps| steps.len() <= aiden_protocol::timeline::MAX_GENERATION_TIMELINE_STEPS);
    value.get("version").and_then(Value::as_f64).is_some_and(|version| [1.0, 2.0, 3.0].contains(&version))
        && steps_ok
        && aiden_json::from_value_ref::<aiden_protocol::timeline::GenerationTimeline>(value).is_ok()
}

/// The structural half of `parseAskUserQuestions`: 1–4 distinct questions with a 1–16 character
/// header and 2–5 options that each carry a label (1–60) and description (1–2000).
fn is_structural_question_list(value: Option<&Value>) -> bool {
    let bounded = |value: Option<&Value>, maximum: usize| {
        value.and_then(Value::as_str).is_some_and(|text| !text.trim().is_empty() && scalar_len(text) <= maximum)
    };
    let Some(questions) = value.and_then(Value::as_array) else { return false };
    if questions.is_empty() || questions.len() > 4 {
        return false;
    }
    let mut seen = Vec::new();
    questions.iter().all(|question| {
        let text = question.get("question").and_then(Value::as_str);
        let options_ok = question.get("options").and_then(Value::as_array).is_some_and(|options| {
            (2..=5).contains(&options.len())
                && options
                    .iter()
                    .all(|option| bounded(option.get("label"), 60) && bounded(option.get("description"), 2_000))
        });
        let fresh = text.is_some_and(|text| {
            let fresh = !seen.contains(&text);
            seen.push(text);
            fresh
        });
        bounded(question.get("question"), 1_000) && bounded(question.get("header"), 16) && options_ok && fresh
    })
}

/// `parseAidenRemoteStreamEvent`: `Ok(None)` for an unknown nonterminal event type.
pub fn parse_stream_event(value: &Value) -> Result<Option<StreamEvent>, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Aiden Remote event must be an object.");
    };
    if record.get("payload").is_some_and(|payload| !payload.is_object()) {
        return fail("Aiden Remote event payload must be an object.");
    }
    if record.get("protocolVersion").and_then(Value::as_f64) != Some(f64::from(PROTOCOL_VERSION)) {
        return fail("Aiden Remote event has an unsupported protocolVersion.");
    }
    let stream_id = bounded_string(record, "streamId", 128)?;
    let Some(sequence) = safe_integer(record.get("sequence")) else {
        return fail("Aiden Remote fixture field sequence must be a safe integer.");
    };
    if sequence < 1 {
        return fail("Aiden Remote event sequence must be positive.");
    }
    let timestamp = required_string(record, "timestamp")?;
    parse_rfc3339(timestamp, "Aiden Remote event timestamp")?;
    let type_name = bounded_string(record, "type", 80)?;
    let Some(terminal) = record.get("terminal").and_then(Value::as_bool) else {
        return fail("Aiden Remote event terminal must be boolean.");
    };
    let Some(payload) = record.get("payload").and_then(Value::as_object) else {
        return fail("Aiden Remote event payload must be an object.");
    };
    if payload.len() > MAX_EVENT_PAYLOAD_KEYS {
        return fail("Aiden Remote event payload has too many properties.");
    }
    let Some(event_type) = EventType::parse(type_name) else {
        if terminal {
            return fail(format!("Unknown terminal Aiden Remote event type {type_name}."));
        }
        assert_json_value(value, "event")?;
        return Ok(None);
    };
    if terminal != event_type.is_terminal() {
        return fail(format!("Aiden Remote event {type_name} has an invalid terminal classification."));
    }
    validate_payload(event_type, payload, stream_id)?;
    assert_json_value(value, "event")?;
    Ok(Some(StreamEvent {
        protocol_version: PROTOCOL_VERSION,
        stream_id: stream_id.to_owned(),
        sequence: sequence as u64,
        timestamp: timestamp.to_owned(),
        event_type,
        terminal,
        payload: payload.clone(),
    }))
}

/// `assertOrderedAidenRemoteEvents`.
pub fn assert_ordered_events(events: &[StreamEvent]) -> Result<(), ProtoError> {
    let mut last: Vec<(&str, u64)> = Vec::new();
    let mut terminal: Vec<&str> = Vec::new();
    for event in events {
        let stream = event.stream_id.as_str();
        if terminal.contains(&stream) {
            return fail(format!("Aiden Remote stream {stream} contains an event after terminal state."));
        }
        let previous = last.iter().find(|(id, _)| *id == stream).map_or(0, |(_, sequence)| *sequence);
        let next_sequence = event.payload.get("nextSequence").and_then(Value::as_f64);
        if event.event_type == EventType::Snapshot && next_sequence != Some((event.sequence + 1) as f64) {
            return fail(format!("Aiden Remote stream {stream} snapshot nextSequence must equal sequence + 1."));
        }
        let can_jump = event.event_type == EventType::Snapshot
            && event.payload.get("reason").and_then(Value::as_str) != Some("reset")
            && event.sequence > previous;
        if !can_jump && event.sequence != previous + 1 {
            return fail(format!(
                "Aiden Remote stream {stream} expected sequence {}, received {}.",
                previous + 1,
                event.sequence
            ));
        }
        match last.iter_mut().find(|(id, _)| *id == stream) {
            Some(entry) => entry.1 = event.sequence,
            None => last.push((stream, event.sequence)),
        }
        if event.terminal {
            terminal.push(stream);
        }
    }
    Ok(())
}

/// `AidenSseFrame`: the `id:` field and the parsed `data:` JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct SseFrame {
    /// The `id:` field, trimmed.
    pub id: String,
    /// The `data:` lines joined with `\n`, parsed strictly.
    pub data: Value,
}

/// Split on blank lines (`\r?\n\r?\n`), dropping empty pieces.
fn split_frames(input: &str) -> Vec<&str> {
    let mut frames = Vec::new();
    let bytes = input.as_bytes();
    let (mut start, mut index) = (0, 0);
    while index < bytes.len() {
        let first = if bytes[index] == b'\n' {
            Some(index + 1)
        } else if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            Some(index + 2)
        } else {
            None
        };
        let second = first.and_then(|after| {
            if bytes.get(after) == Some(&b'\n') {
                Some(after + 1)
            } else if bytes.get(after) == Some(&b'\r') && bytes.get(after + 1) == Some(&b'\n') {
                Some(after + 2)
            } else {
                None
            }
        });
        if let Some(end) = second {
            frames.push(&input[start..index]);
            start = end;
            index = end;
        } else {
            index += 1;
        }
    }
    frames.push(&input[start..]);
    frames.into_iter().filter(|frame| !frame.is_empty()).collect()
}

/// `parseAidenSseFrames`.
pub fn parse_sse_frames(input: &str) -> Result<Vec<SseFrame>, ProtoError> {
    split_frames(input)
        .into_iter()
        .map(|frame| {
            if frame.len() > MAX_SSE_FRAME_BYTES {
                return fail("Aiden SSE frame exceeds the byte limit.");
            }
            let mut id: Option<&str> = None;
            let mut data: Vec<&str> = Vec::new();
            for line in frame.split('\n') {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if let Some(rest) = line.strip_prefix("id:") {
                    id = Some(rest.trim_matches(js_whitespace));
                }
                if let Some(rest) = line.strip_prefix("data:") {
                    data.push(rest.trim_start_matches(js_whitespace));
                }
            }
            match id {
                Some(id) if !id.is_empty() && !data.is_empty() => {
                    Ok(SseFrame { id: id.to_owned(), data: parse_remote_json(&data.join("\n"), "SSE JSON data")? })
                }
                _ => fail("Malformed Aiden SSE frame."),
            }
        })
        .collect()
}

/// `String.prototype.trim` whitespace (ECMAScript WhiteSpace and LineTerminator).
fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// The result of [`reconcile_sse_frames`].
#[derive(Debug, Clone, PartialEq)]
pub struct Reconciled {
    /// Known events after `last_event_id`, in order.
    pub events: Vec<StreamEvent>,
    /// A gap, foreign stream, bad id or event after a terminal one: fetch a snapshot.
    pub reconcile_required: bool,
}

/// `reconcileAidenSseFrames`.
pub fn reconcile_sse_frames(
    frames: &[SseFrame],
    last_event_id: u64,
    expected_stream_id: &str,
) -> Result<Reconciled, ProtoError> {
    if expected_stream_id.is_empty() || expected_stream_id.encode_utf16().count() > 128 {
        return fail("Aiden SSE expected streamId must be a bounded non-empty string.");
    }
    let mut events = Vec::new();
    let mut expected = last_event_id + 1;
    let mut terminal_seen = false;
    for frame in frames {
        let event = parse_stream_event(&frame.data)?;
        let stream_id = match &event {
            Some(event) => Some(event.stream_id.as_str()),
            None => frame.data.get("streamId").and_then(Value::as_str),
        };
        if stream_id != Some(expected_stream_id) {
            return Ok(Reconciled { events, reconcile_required: true });
        }
        let sequence = match &event {
            Some(event) => Some(event.sequence as i64),
            None => safe_integer(frame.data.get("sequence")),
        };
        let Some(sequence) = sequence.filter(|sequence| frame.id == sequence.to_string()) else {
            return Ok(Reconciled { events, reconcile_required: true });
        };
        if sequence <= last_event_id as i64 {
            continue;
        }
        if sequence as u64 != expected || terminal_seen {
            return Ok(Reconciled { events, reconcile_required: true });
        }
        if let Some(event) = event {
            terminal_seen = event.terminal;
            events.push(event);
        }
        expected += 1;
    }
    Ok(Reconciled { events, reconcile_required: false })
}

/// One SSE frame for `event`: `id: <sequence>\ndata: <JSON>\n\n`.
pub fn encode_sse_frame(event: &StreamEvent) -> String {
    format!("id: {}\ndata: {}\n\n", event.sequence, event.to_json())
}
