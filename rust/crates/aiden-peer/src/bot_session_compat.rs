//! Port of `main/services/peer-bot-session-compat.ts`: forward-compatible decoding for
//! Bot sessions, older entry pages, and Bot session SSE events from newer paired hosts.
//!
//! Unknown session states degrade to `"unavailable"`, unreadable entries are omitted, and
//! unreadable SSE events with a valid envelope degrade to `type: "resync"` so the client
//! reloads the session instead of failing the stream.

use aiden_json::{Object, Value, json};
use aiden_remote_proto::bot::session::{
    parse_bot_access_request, parse_bot_approval, parse_bot_handoff, parse_bot_plan, parse_bot_question,
    parse_bot_queued_list, parse_bot_session_activity, parse_bot_session_entry, parse_bot_session_entry_id,
    parse_bot_session_event,
};
use aiden_remote_proto::bot::{BOT_SESSION_BLOCKED_REASONS, BOT_SESSION_STATES};
use aiden_remote_proto::{PROTOCOL_VERSION, ProtoError};

const SESSION_KEYS: [&str; 16] = [
    "botId",
    "epoch",
    "seq",
    "state",
    "interrupted",
    "blocked",
    "partial",
    "entries",
    "hasOlder",
    "question",
    "approval",
    "activity",
    "queued",
    "handoff",
    "accessRequest",
    "plan",
];

/// `peerBotSessionCompat(value)`: filters a session object to what this client understands.
#[must_use]
pub fn peer_bot_session_compat(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut session = Object::new();
    for key in SESSION_KEYS {
        if let Some(v) = obj.get(key) {
            session.insert(key, v.clone());
        }
    }
    let known_state = session.get("state").and_then(Value::as_str).is_some_and(|s| BOT_SESSION_STATES.contains(&s));
    if !known_state {
        session.insert("state", "unavailable".into());
        session.insert("interrupted", false.into());
        session.remove("blocked");
    } else if let Some(b) = session.get("blocked")
        && !b.as_str().is_some_and(|s| BOT_SESSION_BLOCKED_REASONS.contains(&s))
    {
        session.remove("blocked");
    }

    if let Some(entries) = session.get("entries").and_then(Value::as_array).cloned() {
        let kept: Vec<Value> = entries.into_iter().filter(|e| parse_bot_session_entry(e).is_ok()).collect();
        session.insert("entries", Value::Array(kept));
    }

    // Both are always present on the wire, so a session without one reads as none waiting.
    for (key, reads) in [
        ("question", session.get("question").is_some_and(|v| v.is_null() || parse_bot_question(v).is_ok())),
        ("approval", session.get("approval").is_some_and(|v| v.is_null() || parse_bot_approval(v).is_ok())),
    ] {
        if !reads {
            session.insert(key, Value::Null);
        }
    }
    if let Some(v) = session.get("handoff")
        && !v.is_null()
        && parse_bot_handoff(v).is_err()
    {
        session.insert("handoff", Value::Null);
    }
    if let Some(v) = session.get("accessRequest")
        && !v.is_null()
        && parse_bot_access_request(v).is_err()
    {
        session.insert("accessRequest", Value::Null);
    }
    if let Some(v) = session.get("plan")
        && !v.is_null()
        && parse_bot_plan(v).is_err()
    {
        session.insert("plan", Value::Null);
    }

    if let Some(v) = session.get("activity")
        && !v.is_null()
        && parse_bot_session_activity(v).is_err()
    {
        session.remove("activity");
    }
    if let Some(v) = session.get("queued")
        && parse_bot_queued_list(v).is_err()
    {
        session.remove("queued");
    }
    Value::Object(session)
}

/// `peerBotSessionPageCompat(value)`: drops unreadable entries from an older-entries page.
#[must_use]
pub fn peer_bot_session_page_compat(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let Some(entries) = obj.get("entries").and_then(Value::as_array) else {
        return value.clone();
    };
    let mut out = obj.clone();
    let kept: Vec<Value> = entries.iter().filter(|e| parse_bot_session_entry(e).is_ok()).cloned().collect();
    out.insert("entries", Value::Array(kept));
    Value::Object(out)
}

/// `peerBotSessionPageCursor(value)`: returns the oldest valid entry id in the raw host page.
#[must_use]
pub fn peer_bot_session_page_cursor(value: &Value) -> Option<String> {
    let entries = value.as_object()?.get("entries")?.as_array()?;
    for entry in entries {
        if let Some(id_val) = entry.as_object().and_then(|o| o.get("id"))
            && let Ok(id) = parse_bot_session_entry_id(Some(id_val))
        {
            return Some(id);
        }
    }
    None
}

/// Parsed peer Bot session stream frame (`AidenRemoteBotSessionEvent | PeerBotSessionResync`).
#[derive(Debug, Clone, PartialEq)]
pub enum PeerBotSessionFrame {
    /// A valid (or degraded-snapshot) Bot session event.
    Event(Value),
    /// An unrecognized event with a valid envelope: ask windows to reload the session.
    Resync {
        /// Bot id.
        bot_id: String,
        /// Epoch.
        epoch: String,
        /// Sequence number.
        seq: u64,
    },
}

/// `parsePeerBotSessionEvent(value)`.
pub fn parse_peer_bot_session_event(value: &Value) -> Result<PeerBotSessionFrame, ProtoError> {
    if parse_bot_session_event(value).is_ok() {
        return Ok(PeerBotSessionFrame::Event(value.clone()));
    }
    let obj = value.as_object().ok_or_else(|| ProtoError::new("Bot session event must be an object."))?;
    let pv = obj.get("protocolVersion").and_then(Value::as_f64);
    let bot_id = obj.get("botId").and_then(Value::as_str);
    let epoch = obj.get("epoch").and_then(Value::as_str);
    let seq = obj.get("seq").and_then(Value::as_f64);
    if pv != Some(f64::from(PROTOCOL_VERSION))
        || bot_id.is_none()
        || epoch.is_none()
        || !seq.is_some_and(|n| n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= 9_007_199_254_740_991.0)
    {
        return Err(ProtoError::new("Bot session event envelope is invalid."));
    }
    let (Some(bot_id), Some(epoch), Some(seq)) = (bot_id, epoch, seq) else {
        return Err(ProtoError::new("Invalid bot session event."));
    };
    let bot_id = bot_id.to_owned();
    let epoch = epoch.to_owned();
    let seq_u64 = seq as u64;

    if obj.get("type").and_then(Value::as_str) == Some("snapshot")
        && let Some(payload) = obj.get("payload").and_then(Value::as_object)
    {
        let mut degraded = obj.clone();
        // A payload without a session stays without one, so the strict parse refuses it.
        let session = payload.get("session").map(peer_bot_session_compat);
        degraded.insert("payload", session.map_or_else(|| json!({}), |session| json!({ "session": session })));
        let val = Value::Object(degraded);
        parse_bot_session_event(&val)?;
        return Ok(PeerBotSessionFrame::Event(val));
    }

    // Validate the envelope's own fields with a known event shape.
    let mut probe = obj.clone();
    probe.insert("type", "closed".into());
    probe.insert("payload", Value::Object(Object::new()));
    parse_bot_session_event(&Value::Object(probe))?;
    Ok(PeerBotSessionFrame::Resync { bot_id, epoch, seq: seq_u64 })
}
