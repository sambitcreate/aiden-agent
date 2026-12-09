//! A run's event stream (`/runs/{id}/events`, the current-run stream and the shared fixture's
//! `runEvents`/`phoneRunEvents`): contiguous envelopes, one run per stream, `run.ended` terminal
//! and repeating the last sequence, and the phone approval projection (contract revision 24).
//! Ported from `parseHostEnvelope`, `parseRunEventSequence`, `parseAidenRemotePhoneRunApproval`
//! and `AIDEN_REMOTE_RUN_EVENT_TYPES` in `main/services/aiden-remote-protocol.ts`.

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};
use crate::sse::parse_stream_event;
use crate::text::bounded_js_text;
use crate::time::parse_rfc3339;

/// `AIDEN_REMOTE_RUN_EVENT_TYPES`.
pub const RUN_EVENT_TYPES: [&str; 16] = [
    "snapshot",
    "run.started",
    "status",
    "text_delta",
    "reasoning_delta",
    "tool_started",
    "tool_finished",
    "timeline",
    "approval_required",
    "approval_resolved",
    "question_required",
    "question_resolved",
    "done",
    "error",
    "cancelled",
    "run.ended",
];

/// Which reader the payloads are projected for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEventProjection {
    /// A desktop controller.
    Host,
    /// A phone: approvals carry no tool details.
    Phone,
}

fn exact_keys(record: &Object, required: &[&str], optional: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = record.keys().find(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    for key in required {
        if !record.contains_key(key) {
            return fail(format!("{label} is missing {key}."));
        }
    }
    Ok(())
}

struct Envelope {
    stream_id: String,
    sequence: i64,
    event_type: String,
    terminal: bool,
    payload: Object,
}

fn parse_host_envelope(value: &Value, label: &str) -> Result<Envelope, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(
        record,
        &["protocolVersion", "streamId", "sequence", "timestamp", "type", "terminal", "payload"],
        &[],
        label,
    )?;
    if record.get("protocolVersion").and_then(Value::as_f64) != Some(1.0) {
        return fail(format!("{label} protocolVersion must be 1."));
    }
    let stream_id = bounded_js_text(record.get("streamId"), &format!("{label} streamId"), 128, false)?.to_owned();
    let sequence = record
        .get("sequence")
        .and_then(Value::as_f64)
        .filter(|sequence| sequence.is_finite() && sequence.fract() == 0.0 && *sequence >= 0.0)
        .ok_or_else(|| ProtoError::new(format!("{label} sequence must not be negative.")))?;
    let timestamp = bounded_js_text(record.get("timestamp"), &format!("{label} timestamp"), 80, false)?;
    parse_rfc3339(timestamp, &format!("{label} timestamp"))?;
    let event_type = bounded_js_text(record.get("type"), &format!("{label} type"), 80, false)?;
    if !RUN_EVENT_TYPES.contains(&event_type) {
        return fail(format!("{label} has unknown type {event_type}."));
    }
    let Some(terminal) = record.get("terminal").and_then(Value::as_bool) else {
        return fail(format!("{label} terminal must be boolean."));
    };
    let Some(payload) = record.get("payload").and_then(Value::as_object).cloned() else {
        return fail(format!("{label} payload must be an object."));
    };
    Ok(Envelope {
        stream_id: stream_id.to_owned(),
        sequence: sequence as i64,
        event_type: event_type.to_owned(),
        terminal,
        payload,
    })
}

/// `parseAidenRemotePhoneRunApproval`: a phone's `approval_required` payload has the summary,
/// `canAllow` and its offered scopes, never tool details.
pub fn parse_phone_run_approval(value: &Value) -> Result<Value, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Phone run approval must be an object.");
    };
    exact_keys(
        record,
        &["approvalId", "summary", "toolCallId", "toolName", "canAllow"],
        &["scopes", "schedule", "card"],
        "Phone run approval",
    )?;
    bounded_js_text(record.get("approvalId"), "Phone run approval approvalId", 128, false)?;
    bounded_js_text(record.get("summary"), "Phone run approval summary", 2_000, false)?;
    bounded_js_text(record.get("toolCallId"), "Phone run approval toolCallId", 128, true)?;
    bounded_js_text(record.get("toolName"), "Phone run approval toolName", 120, false)?;
    let Some(can_allow) = record.get("canAllow").and_then(Value::as_bool) else {
        return fail("Phone run approval canAllow must be boolean.");
    };
    if let Some(scopes) = record.get("scopes") {
        if !can_allow {
            return fail("A deny-only phone run approval offers no scopes.");
        }
        let Some(scopes) = scopes.as_array() else {
            return fail("Phone run approval scopes are invalid.");
        };
        if scopes.iter().any(|scope| !matches!(scope.as_str(), Some("once" | "chat" | "always"))) {
            return fail("Phone run approval scopes are invalid.");
        }
    }
    // The display-only schedule card and typed card are validated by their own schema tests;
    // here they must be objects, never tool details.
    for key in ["schedule", "card"] {
        if record.get(key).is_some_and(|value| !value.is_object()) {
            return fail(format!("Phone run approval {key} must be an object."));
        }
    }
    Ok(value.clone())
}

/// `parseRunEventSequence`: one complete run stream.
pub fn parse_run_event_sequence(value: &Value, label: &str, projection: RunEventProjection) -> Result<(), ProtoError> {
    let Some(entries) = value.as_array().filter(|entries| !entries.is_empty()) else {
        return fail(format!("{label} must be a non-empty array."));
    };
    let mut run_stream: Option<String> = None;
    let mut run_sequence = 0i64;
    let mut run_ended = false;
    for (index, entry) in entries.iter().enumerate() {
        let event = parse_host_envelope(entry, &format!("Run event {index}"))?;
        if run_ended {
            return fail("A run stream carries nothing after run.ended.");
        }
        let stream = run_stream.get_or_insert_with(|| event.stream_id.clone());
        if event.stream_id != *stream {
            return fail("A run stream fixture names one run.");
        }
        let expected = if event.event_type == "run.ended" { run_sequence } else { run_sequence + 1 };
        if event.sequence != expected {
            return fail(format!("Run event {index} must use sequence {expected}."));
        }
        run_sequence = event.sequence;
        match event.event_type.as_str() {
            "run.started" => {
                exact_keys(&event.payload, &["runId", "chatId", "origin"], &[], "Run started")?;
                if event.payload.get("runId").and_then(Value::as_str) != Some(stream.as_str()) {
                    return fail("run.started names another run.");
                }
            }
            "run.ended" => {
                exact_keys(&event.payload, &["runId", "chatId", "state"], &[], "Run ended")?;
                if !event.terminal || event.payload.get("runId").and_then(Value::as_str) != Some(stream.as_str()) {
                    return fail("run.ended must be terminal for its run.");
                }
                if !matches!(event.payload.get("state").and_then(Value::as_str), Some("done" | "failed" | "cancelled"))
                {
                    return fail("run.ended must carry a terminal run state.");
                }
                run_ended = true;
            }
            "approval_resolved" => {
                exact_keys(&event.payload, &["approvalId", "decision"], &[], "Approval resolved")?;
                bounded_js_text(event.payload.get("approvalId"), "Approval resolved approvalId", 128, false)?;
            }
            "question_resolved" => {
                exact_keys(&event.payload, &["promptId", "outcome"], &[], "Question resolved")?;
                bounded_js_text(event.payload.get("promptId"), "Question resolved promptId", 128, false)?;
            }
            "approval_required" if projection == RunEventProjection::Phone => {
                parse_phone_run_approval(entry.get("payload").unwrap_or(&Value::Null))?;
            }
            "snapshot" if projection == RunEventProjection::Phone => {
                if let Some(approvals) = event.payload.get("approvals").and_then(Value::as_array) {
                    for approval in approvals {
                        parse_phone_run_approval(approval)?;
                    }
                }
            }
            "question_required" if projection == RunEventProjection::Phone => {
                exact_keys(
                    &event.payload,
                    &["promptId", "questions", "toolCallId"],
                    &["expiresAt"],
                    "Phone run question",
                )?;
                bounded_js_text(event.payload.get("promptId"), "Phone run question promptId", 128, false)?;
                bounded_js_text(event.payload.get("toolCallId"), "Phone run question toolCallId", 128, false)?;
                if let Some(expires_at) = event.payload.get("expiresAt") {
                    let expires_at = bounded_js_text(Some(expires_at), "Phone run question expiresAt", 80, false)?;
                    parse_rfc3339(expires_at, "Question expiry")?;
                }
            }
            "snapshot" => {}
            _ => {
                // Content events reuse the `/streams` envelope and validation unchanged.
                parse_stream_event(entry)?;
            }
        }
    }
    if !run_ended {
        return fail("A run stream fixture ends with run.ended.");
    }
    Ok(())
}
