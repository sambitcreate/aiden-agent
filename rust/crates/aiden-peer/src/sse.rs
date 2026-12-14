//! Port of `main/services/peer-sse.ts`: SSE frame parsing and stream envelope validation.

use aiden_json::Value;

use crate::transport::{PeerTransportError, PeerTransportErrorCode};
use crate::types::PeerRunEvent;

/// One parsed SSE frame (`id:`, `event:`, `data:` lines; comments dropped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSseFrame {
    pub id: Option<String>,
    pub event: Option<String>,
    pub data: String,
}

fn malformed() -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
}

/// Parses one raw SSE frame (`parsePeerSseFrame`).
pub fn parse_peer_sse_frame(frame: &str) -> Result<PeerSseFrame, PeerTransportError> {
    let mut id: Option<String> = None;
    let mut event: Option<String> = None;
    let mut data: Vec<&str> = Vec::new();
    for raw_line in frame.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with(':') {
            continue;
        }
        let (field, mut value) = match line.split_once(':') {
            Some((f, v)) => (f, v),
            None => (line, ""),
        };
        if let Some(stripped) = value.strip_prefix(' ') {
            value = stripped;
        }
        match field {
            "id" => id = Some(value.to_owned()),
            "event" => event = Some(value.to_owned()),
            "data" => data.push(value),
            _ => {}
        }
    }
    if data.is_empty() {
        return Err(malformed());
    }
    Ok(PeerSseFrame { id, event, data: data.join("\n") })
}

/// Validates a run-stream envelope (`parsePeerStreamEnvelope`). A different numeric
/// `protocolVersion` yields `unsupported_protocol` so the supervisor blocks rather than retrying.
pub fn parse_peer_stream_envelope(frame: &PeerSseFrame, label: &str) -> Result<PeerRunEvent, PeerTransportError> {
    let value = aiden_remote_proto::strict_json::parse_remote_json(&frame.data, label).map_err(|_| malformed())?;
    let record = value.as_object().ok_or_else(malformed)?;
    if let Some(version) = record.get("protocolVersion").and_then(Value::as_f64)
        && version != 1.0
    {
        return Err(PeerTransportError::new(PeerTransportErrorCode::UnsupportedProtocol, None, None, None, None, None));
    }
    if record.keys().any(|k| {
        !matches!(
            k.as_str(),
            "protocolVersion" | "streamId" | "sequence" | "timestamp" | "type" | "terminal" | "payload"
        )
    }) {
        return Err(malformed());
    }
    if record.get("protocolVersion").and_then(Value::as_f64) != Some(1.0) {
        return Err(malformed());
    }
    let stream_id = record.get("streamId").and_then(Value::as_str).ok_or_else(malformed)?;
    if !(1..=128).contains(&stream_id.len())
        || !stream_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(malformed());
    }
    let seq_f = record.get("sequence").and_then(Value::as_f64).ok_or_else(malformed)?;
    if !seq_f.is_finite() || seq_f.fract() != 0.0 || seq_f < 0.0 || seq_f > aiden_remote_proto::MAX_SAFE_INTEGER as f64
    {
        return Err(malformed());
    }
    let timestamp = record.get("timestamp").and_then(Value::as_str).ok_or_else(malformed)?;
    if timestamp.len() > 64 {
        return Err(malformed());
    }
    let event_type = record.get("type").and_then(Value::as_str).ok_or_else(malformed)?;
    if !(1..=64).contains(&event_type.len())
        || !event_type.bytes().all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'.')
    {
        return Err(malformed());
    }
    if frame.event.as_deref().is_some_and(|e| e != event_type) {
        return Err(malformed());
    }
    let terminal = record.get("terminal").and_then(Value::as_bool).ok_or_else(malformed)?;
    let payload = record.get("payload").and_then(Value::as_object).ok_or_else(malformed)?.clone();
    Ok(PeerRunEvent {
        protocol_version: 1,
        stream_id: stream_id.to_owned(),
        sequence: seq_f as u64,
        timestamp: timestamp.to_owned(),
        event_type: event_type.to_owned(),
        terminal,
        payload,
    })
}
