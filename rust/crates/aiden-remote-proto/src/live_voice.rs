//! Live voice wire contract for paired phones (`main/services/aiden-remote-live-voice-protocol.ts`,
//! Aiden Remote contract revision 72, `live:voice`).
//!
//! The computer holds the Live session with its own Google credential; the phone only sends
//! microphone audio (and bounded camera stills) and plays back what the host relays. Nothing here
//! names a provider model, and nothing a phone sends can choose one.

use std::sync::LazyLock;

use aiden_json::{Object, Value};
use regex::Regex;

use crate::error::{ProtoError, fail};
use crate::text::utf16_len;

/// `AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE`.
pub const LIVE_VOICE_INPUT_SAMPLE_RATE: u32 = 16_000;
/// `AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE`.
pub const LIVE_VOICE_OUTPUT_SAMPLE_RATE: u32 = 24_000;
/// `AIDEN_REMOTE_LIVE_VOICE_CHUNK_MS`.
pub const LIVE_VOICE_CHUNK_MS: u32 = 40;
/// `AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES`.
pub const LIVE_VOICE_CHUNK_BYTES: usize = 1_280;
/// `AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES`.
pub const LIVE_VOICE_MAX_AUDIO_POST_BYTES: usize = 12_800;
/// `AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES`.
pub const LIVE_VOICE_MAX_FRAME_BYTES: usize = 1_000_000;
/// `AIDEN_REMOTE_LIVE_VOICE_MAX_DURATION_SECONDS`.
pub const LIVE_VOICE_MAX_DURATION_SECONDS: u32 = 900;
/// `AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS`.
pub const LIVE_VOICE_MAX_CAPTION_CHARACTERS: usize = 2_000;
/// `AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES`.
pub const LIVE_VOICE_MAX_AUDIO_EVENT_BYTES: usize = 96_000;

/// `AIDEN_REMOTE_LIVE_VOICE_UNAVAILABLE_REASONS`.
pub const LIVE_VOICE_UNAVAILABLE_REASONS: [&str; 5] =
    ["disabled", "missing_google_credential", "google_oauth_unsupported", "google_api_key_invalid", "unavailable"];
/// `AIDEN_REMOTE_LIVE_VOICE_END_REASONS`.
pub const LIVE_VOICE_END_REASONS: [&str; 7] =
    ["user", "replaced", "time_limit", "idle", "revoked", "host_stopped", "failed"];

/// `AIDEN_REMOTE_LIVE_VOICE_CAPABILITY`.
pub const LIVE_VOICE_CAPABILITY: &str = "live:voice";

const MAX_MESSAGE: usize = 240;

static SESSION_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^live_[A-Za-z0-9_-]{16,64}$").ok());

fn record<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a Object, ProtoError> {
    match value.and_then(Value::as_object) {
        Some(record) => Ok(record),
        None => fail(format!("{label} must be an object.")),
    }
}

fn only_keys(value: &Object, keys: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = value.keys().find(|key| !keys.contains(&key.as_str())) {
        return fail(format!("{label} has an unknown field \"{key}\"."));
    }
    Ok(())
}

/// `boundedText` of the Live module: never empty, and counted as `.length` counts (UTF-16 units),
/// unlike the Unicode scalars of the main protocol's [`crate::text::bounded_js_text`].
fn bounded_text(value: Option<&Value>, max: usize, label: &str) -> Result<String, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(text) if !text.is_empty() && utf16_len(text) <= max => Ok(text.to_owned()),
        _ => fail(format!("{label} must be text of at most {max} characters.")),
    }
}

fn positive_integer(value: Option<&Value>, label: &str) -> Result<i64, ProtoError> {
    crate::sse::safe_integer(value)
        .filter(|number| *number > 0)
        .ok_or_else(|| ProtoError::new(format!("{label} must be a positive integer.")))
}

fn member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(value) if values.contains(&value) => Ok(value),
        _ => fail(format!("{label} is not recognised.")),
    }
}

/// `isAidenRemoteLiveVoiceSessionId`.
pub fn is_live_voice_session_id(value: &str) -> bool {
    SESSION_ID.as_ref().is_some_and(|regex| regex.is_match(value))
}

/// `parseAidenRemoteLiveVoiceStartRequest`: the body is an empty object.
pub fn parse_live_voice_start_request(value: &Value) -> Result<Value, ProtoError> {
    let body = record(Some(value), "Live voice start")?;
    only_keys(body, &[], "Live voice start")?;
    Ok(Value::Object(Object::new()))
}

/// `parseAidenRemoteLiveVoiceStatus`.
pub fn parse_live_voice_status(value: &Value) -> Result<Value, ProtoError> {
    let body = record(Some(value), "Live voice status")?;
    match body.get("available") {
        Some(Value::Bool(true)) => {
            only_keys(body, &["available", "camera", "maxDurationSeconds"], "Live voice status")?;
            let Some(camera) = body.get("camera").and_then(Value::as_bool) else {
                return fail("Live voice status camera must be a boolean.");
            };
            let max_duration =
                positive_integer(body.get("maxDurationSeconds"), "Live voice status maxDurationSeconds")?;
            let mut out = Object::new();
            out.insert("available", true.into());
            out.insert("camera", camera.into());
            out.insert("maxDurationSeconds", max_duration.into());
            Ok(Value::Object(out))
        }
        Some(Value::Bool(false)) => {
            only_keys(body, &["available", "reason", "message"], "Live voice status")?;
            let reason = member(body.get("reason"), &LIVE_VOICE_UNAVAILABLE_REASONS, "Live voice status reason")?;
            let message = bounded_text(body.get("message"), MAX_MESSAGE, "Live voice status message")?;
            let mut out = Object::new();
            out.insert("available", false.into());
            out.insert("reason", reason.into());
            out.insert("message", message.into());
            Ok(Value::Object(out))
        }
        _ => fail("Live voice status available must be a boolean."),
    }
}

fn audio_format(value: Option<&Value>, label: &str, sample_rate: u32, extra: &[&str]) -> Result<Object, ProtoError> {
    let format = record(value, label)?;
    let mut allowed = vec!["encoding", "sampleRate", "channels"];
    allowed.extend_from_slice(extra);
    only_keys(format, &allowed, label)?;
    if format.get("encoding").and_then(Value::as_str) != Some("pcm_s16le")
        || format.get("sampleRate").and_then(Value::as_f64) != Some(f64::from(sample_rate))
        || format.get("channels").and_then(Value::as_f64) != Some(1.0)
    {
        return fail(format!("{label} must be mono 16-bit PCM at {sample_rate} Hz."));
    }
    Ok(format.clone())
}

/// `parseAidenRemoteLiveVoiceStartResponse` (`POST /live/sessions` 201 answer).
pub fn parse_live_voice_start_response(value: &Value) -> Result<Value, ProtoError> {
    let body = record(Some(value), "Live voice session")?;
    only_keys(body, &["sessionId", "input", "output", "camera", "maxDurationSeconds"], "Live voice session")?;
    let session_id = bounded_text(body.get("sessionId"), 80, "Live voice sessionId")?;
    if !is_live_voice_session_id(&session_id) {
        return fail("Live voice sessionId is malformed.");
    }
    let input = audio_format(
        body.get("input"),
        "Live voice input",
        LIVE_VOICE_INPUT_SAMPLE_RATE,
        &["chunkMs", "maxBytesPerPost"],
    )?;
    let chunk_ms = positive_integer(input.get("chunkMs"), "Live voice input chunkMs")?;
    let max_bytes_per_post = positive_integer(input.get("maxBytesPerPost"), "Live voice input maxBytesPerPost")?;
    if max_bytes_per_post % (chunk_ms * 32) != 0 {
        return fail("Live voice maxBytesPerPost must hold whole chunks.");
    }
    audio_format(body.get("output"), "Live voice output", LIVE_VOICE_OUTPUT_SAMPLE_RATE, &[])?;
    let Some(camera) = body.get("camera").and_then(Value::as_bool) else {
        return fail("Live voice session camera must be a boolean.");
    };
    let max_duration = positive_integer(body.get("maxDurationSeconds"), "Live voice session maxDurationSeconds")?;

    let mut input_out = Object::new();
    input_out.insert("encoding", "pcm_s16le".into());
    input_out.insert("sampleRate", LIVE_VOICE_INPUT_SAMPLE_RATE.into());
    input_out.insert("channels", 1.into());
    input_out.insert("chunkMs", chunk_ms.into());
    input_out.insert("maxBytesPerPost", max_bytes_per_post.into());
    let mut output_out = Object::new();
    output_out.insert("encoding", "pcm_s16le".into());
    output_out.insert("sampleRate", LIVE_VOICE_OUTPUT_SAMPLE_RATE.into());
    output_out.insert("channels", 1.into());
    let mut out = Object::new();
    out.insert("sessionId", session_id.into());
    out.insert("input", Value::Object(input_out));
    out.insert("output", Value::Object(output_out));
    out.insert("camera", camera.into());
    out.insert("maxDurationSeconds", max_duration.into());
    Ok(Value::Object(out))
}

fn valid_base64(data: &str) -> bool {
    if !data.len().is_multiple_of(4) {
        return false;
    }
    let bytes = data.as_bytes();
    let mut end = bytes.len();
    let mut padding = 0;
    while end > 0 && bytes[end - 1] == b'=' && padding < 2 {
        end -= 1;
        padding += 1;
    }
    if bytes[..end].iter().any(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))) {
        return false;
    }
    // Only the final one or two characters may be padding.
    padding == 0 || end + padding == bytes.len()
}

/// `parseAidenRemoteLiveVoiceEvent`.
pub fn parse_live_voice_event(value: &Value) -> Result<Value, ProtoError> {
    let body = record(Some(value), "Live voice event")?;
    match body.get("type").and_then(Value::as_str) {
        Some(kind @ ("ready" | "interrupted" | "turn_complete")) => {
            only_keys(body, &["type"], "Live voice event")?;
            let mut out = Object::new();
            out.insert("type", kind.into());
            Ok(Value::Object(out))
        }
        Some("audio") => {
            only_keys(body, &["type", "data"], "Live voice audio")?;
            let max = LIVE_VOICE_MAX_AUDIO_EVENT_BYTES.div_ceil(3) * 4;
            let data = bounded_text(body.get("data"), max, "Live voice audio data")?;
            if !valid_base64(&data) {
                return fail("Live voice audio data must be base64.");
            }
            let mut out = Object::new();
            out.insert("type", "audio".into());
            out.insert("data", data.into());
            Ok(Value::Object(out))
        }
        Some("caption") => {
            only_keys(body, &["type", "line", "role", "text", "final"], "Live voice caption")?;
            let Some(final_) = body.get("final").and_then(Value::as_bool) else {
                return fail("Live voice caption final must be a boolean.");
            };
            let line = positive_integer(body.get("line"), "Live voice caption line")?;
            let role = member(body.get("role"), &["user", "model"], "Live voice caption role")?;
            let text = bounded_text(body.get("text"), LIVE_VOICE_MAX_CAPTION_CHARACTERS, "Live voice caption text")?;
            let mut out = Object::new();
            out.insert("type", "caption".into());
            out.insert("line", line.into());
            out.insert("role", role.into());
            out.insert("text", text.into());
            out.insert("final", final_.into());
            Ok(Value::Object(out))
        }
        Some("ended") => {
            only_keys(body, &["type", "reason", "message"], "Live voice ended")?;
            let reason = member(body.get("reason"), &LIVE_VOICE_END_REASONS, "Live voice ended reason")?;
            let mut out = Object::new();
            out.insert("type", "ended".into());
            out.insert("reason", reason.into());
            if let Some(message) = body.get("message") {
                let message = bounded_text(Some(message), MAX_MESSAGE, "Live voice ended message")?;
                out.insert("message", message.into());
            }
            Ok(Value::Object(out))
        }
        _ => fail("Live voice event type is not recognised."),
    }
}

/// `parseLiveVoiceFixture`: revision 72's `liveVoice` section.
pub fn parse_live_voice_fixture(value: &Value) -> Result<Value, ProtoError> {
    let Some(section) = value.as_object() else {
        return fail("Live voice fixture is invalid.");
    };
    crate::fixture::fixture_record(
        Some(value),
        "Live voice fixture",
        &["capability", "status", "statusUnavailable", "start", "events"],
        &[],
    )?;
    if section.get("capability").and_then(Value::as_str) != Some(LIVE_VOICE_CAPABILITY) {
        return fail("Live voice fixture must name live:voice.");
    }
    let status = parse_live_voice_status(section.get("status").unwrap_or(&Value::Null))?;
    let status_unavailable = parse_live_voice_status(section.get("statusUnavailable").unwrap_or(&Value::Null))?;
    if status.get("available").and_then(Value::as_bool) != Some(true)
        || status_unavailable.get("available").and_then(Value::as_bool) != Some(false)
    {
        return fail("Live voice fixture needs one available and one unavailable status.");
    }
    let Some(events) = section.get("events").and_then(Value::as_array).filter(|events| !events.is_empty()) else {
        return fail("Live voice fixture events must be a list.");
    };
    let events = events.iter().map(parse_live_voice_event).collect::<Result<Vec<_>, _>>()?;
    if events.first().and_then(|event| event.get("type")).and_then(Value::as_str) != Some("ready")
        || events.last().and_then(|event| event.get("type")).and_then(Value::as_str) != Some("ended")
    {
        return fail("Live voice fixture events run from ready to ended.");
    }
    let start = parse_live_voice_start_response(section.get("start").unwrap_or(&Value::Null))?;
    let mut out = Object::new();
    out.insert("capability", LIVE_VOICE_CAPABILITY.into());
    out.insert("status", status);
    out.insert("statusUnavailable", status_unavailable);
    out.insert("start", start);
    out.insert("events", Value::Array(events));
    Ok(Value::Object(out))
}
