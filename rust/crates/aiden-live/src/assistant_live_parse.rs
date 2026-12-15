//! Ported from main/handlers/assistant-live-parse.test.ts (implementation: `main/handlers/assistant-live-parse.ts`)

use aiden_json::Value;

use crate::gemini_live::display_source_picker::is_live_display_source_id;
use crate::gemini_live::protocol::GEMINI_LIVE_MAX_JPEG_BYTES;

/// Max note characters.
pub const ASSISTANT_LIVE_MAX_NOTE_CHARS: usize = 2_000;
/// Max tool result bytes.
pub const ASSISTANT_LIVE_MAX_TOOL_RESULT_BYTES: usize = 32_768;

/// The JS-like values the IPC parsers admit.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveValue {
    /// `null`/`undefined`.
    Null,
    /// Boolean.
    Bool(bool),
    /// Number.
    Number(f64),
    /// String.
    String(String),
    /// Array.
    Array(Vec<LiveValue>),
    /// Object with exact key-order-preserving entries.
    Object(Vec<(String, LiveValue)>),
    /// A `Uint8Array`.
    Bytes(Vec<u8>),
    /// An `ArrayBuffer` (not a `Uint8Array`).
    ArrayBuffer,
    /// A Date value that JSON.stringify turns into its ISO string.
    Date(String),
    /// A value whose JSON serialization throws (cycle).
    Cyclic,
}

impl LiveValue {
    /// Builds an object.
    pub fn object(entries: &[(&str, LiveValue)]) -> Self {
        Self::Object(entries.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect())
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value.as_str()),
            _ => None,
        }
    }

    fn entry(&self, key: &str) -> Option<&LiveValue> {
        match self {
            Self::Object(entries) => entries.iter().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }

    fn keys(&self) -> Option<Vec<&str>> {
        match self {
            Self::Object(entries) => Some(entries.iter().map(|(key, _)| key.as_str()).collect()),
            _ => None,
        }
    }
}

fn exact_keys(value: &LiveValue, keys: &[&str]) -> bool {
    let Some(value_keys) = value.keys() else { return false };
    value_keys.len() == keys.len() && keys.iter().all(|key| value_keys.contains(key))
}

fn has_key(value: &LiveValue, key: &str) -> bool {
    value.entry(key).is_some()
}

fn is_record(value: &LiveValue) -> bool {
    value.keys().is_some()
}

fn valid_session_id(value: Option<&LiveValue>) -> bool {
    value.and_then(LiveValue::as_str).is_some_and(|text| !text.is_empty() && text.encode_utf16().count() <= 128)
}

fn json_stringify(value: &LiveValue) -> Result<String, ()> {
    match value {
        LiveValue::Null => Ok("null".to_owned()),
        LiveValue::Bool(true) => Ok("true".to_owned()),
        LiveValue::Bool(false) => Ok("false".to_owned()),
        LiveValue::Number(number) => {
            if !number.is_finite() {
                Ok("null".to_owned())
            } else {
                Ok(aiden_json::js_number_to_string(*number))
            }
        }
        LiveValue::String(text) => serde_json::to_string(text).map_err(|_| ()),
        LiveValue::Date(iso) => serde_json::to_string(iso).map_err(|_| ()),
        LiveValue::Bytes(_) => Ok("{}".to_owned()),
        LiveValue::ArrayBuffer => Ok("{}".to_owned()),
        LiveValue::Cyclic => Err(()),
        LiveValue::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json_stringify(item)?);
            }
            out.push(']');
            Ok(out)
        }
        LiveValue::Object(entries) => {
            let mut out = String::from("{");
            for (index, (key, entry)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).map_err(|_| ())?);
                out.push(':');
                out.push_str(&json_stringify(entry)?);
            }
            out.push('}');
            Ok(out)
        }
    }
}

#[allow(dead_code)]
fn to_plain_value(value: &LiveValue) -> Value {
    match value {
        LiveValue::Null => Value::Null,
        LiveValue::Bool(boolean) => Value::from(*boolean),
        LiveValue::Number(number) => Value::from(*number),
        LiveValue::String(text) => Value::from(text.as_str()),
        LiveValue::Date(iso) => Value::from(iso.as_str()),
        LiveValue::Bytes(_) | LiveValue::ArrayBuffer => Value::Object(aiden_json::Object::new()),
        LiveValue::Cyclic => Value::Null,
        LiveValue::Array(items) => Value::Array(items.iter().map(to_plain_value).collect()),
        LiveValue::Object(entries) => {
            let mut object = aiden_json::Object::new();
            for (key, entry) in entries {
                object.insert(key.clone(), to_plain_value(entry));
            }
            Value::Object(object)
        }
    }
}

/// A parsed start intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveStartIntent {
    /// Microphone requested.
    pub microphone: bool,
    /// Screen requested, when the field was present.
    pub screen: Option<bool>,
    /// One-use Computer Use authorization.
    pub computer_use_authorization: Option<String>,
}

/// Parses an Assistant Live start intent.
pub fn parse_assistant_live_start_intent(value: &LiveValue) -> Result<AssistantLiveStartIntent, String> {
    let has_screen = has_key(value, "screen");
    let keys = if has_screen {
        ["computerUseAuthorization", "microphone", "screen"].as_slice()
    } else {
        ["computerUseAuthorization", "microphone"].as_slice()
    };
    let valid = is_record(value)
        && exact_keys(value, keys)
        && (!has_screen || matches!(value.entry("screen"), Some(LiveValue::Bool(_))))
        && matches!(value.entry("microphone"), Some(LiveValue::Bool(_)))
        && match value.entry("computerUseAuthorization") {
            Some(LiveValue::Null) => true,
            Some(LiveValue::String(text)) => !text.is_empty() && text.encode_utf16().count() <= 128,
            _ => false,
        };
    if !valid {
        return Err("Invalid Assistant Live start request.".to_owned());
    }
    let microphone = matches!(value.entry("microphone"), Some(LiveValue::Bool(true)));
    let screen = match value.entry("screen") {
        Some(LiveValue::Bool(flag)) => Some(*flag),
        _ => None,
    };
    let computer_use_authorization = match value.entry("computerUseAuthorization") {
        Some(LiveValue::String(text)) => Some(text.clone()),
        _ => None,
    };
    Ok(AssistantLiveStartIntent { microphone, screen, computer_use_authorization })
}

/// Parses a stop intent (exact empty record).
pub fn parse_assistant_live_stop_intent(value: &LiveValue) -> Result<(), String> {
    if !is_record(value) || !exact_keys(value, &[]) {
        return Err("Invalid Assistant Live stop request.".to_owned());
    }
    Ok(())
}

/// A parsed audio intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveAudioIntent {
    /// Session id.
    pub session_id: String,
    /// One 20 ms PCM chunk (640 bytes).
    pub pcm: Vec<u8>,
}

/// Parses an audio intent.
pub fn parse_assistant_live_audio_intent(value: &LiveValue) -> Result<AssistantLiveAudioIntent, String> {
    let session = valid_session_id(value.entry("sessionId"));
    match value {
        LiveValue::Object(_)
            if exact_keys(value, &["pcm", "sessionId"])
                && session
                && matches!(value.entry("pcm"), Some(LiveValue::Bytes(bytes)) if bytes.len() == 640) =>
        {
            let Some(LiveValue::Bytes(pcm)) = value.entry("pcm") else { unreachable!() };
            Ok(AssistantLiveAudioIntent {
                session_id: value.entry("sessionId").and_then(LiveValue::as_str).unwrap_or("").to_owned(),
                pcm: pcm.clone(),
            })
        }
        _ => Err("Invalid Assistant Live audio request.".to_owned()),
    }
}

/// A parsed frame intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveFrameIntent {
    /// Session id.
    pub session_id: String,
    /// Bounded JPEG bytes.
    pub frame: Vec<u8>,
}

/// Parses a frame intent.
pub fn parse_assistant_live_frame_intent(value: &LiveValue) -> Result<AssistantLiveFrameIntent, String> {
    let session = valid_session_id(value.entry("sessionId"));
    match value {
        LiveValue::Object(_)
            if exact_keys(value, &["frame", "sessionId"])
                && session
                && matches!(value.entry("frame"), Some(LiveValue::Bytes(bytes)) if bytes.len() >= 4 && bytes.len() <= GEMINI_LIVE_MAX_JPEG_BYTES) =>
        {
            let Some(LiveValue::Bytes(frame)) = value.entry("frame") else { unreachable!() };
            Ok(AssistantLiveFrameIntent {
                session_id: value.entry("sessionId").and_then(LiveValue::as_str).unwrap_or("").to_owned(),
                frame: frame.clone(),
            })
        }
        _ => Err("Invalid Assistant Live frame request.".to_owned()),
    }
}

/// Parses an exact empty intent named `name`.
pub fn parse_assistant_live_empty_intent(value: &LiveValue, name: &str) -> Result<(), String> {
    if !is_record(value) || !exact_keys(value, &[]) {
        return Err(format!("Invalid Assistant Live {name} request."));
    }
    Ok(())
}

/// A parsed display bind intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveDisplayBindIntent {
    /// Chosen source id, or None for system picker/portal.
    pub source_id: Option<String>,
}

/// Parses a display bind intent.
pub fn parse_assistant_live_display_bind_intent(value: &LiveValue) -> Result<AssistantLiveDisplayBindIntent, String> {
    if is_record(value) && exact_keys(value, &[]) {
        return Ok(AssistantLiveDisplayBindIntent { source_id: None });
    }
    if is_record(value)
        && exact_keys(value, &["sourceId"])
        && let Some(LiveValue::String(source_id)) = value.entry("sourceId")
        && is_live_display_source_id(source_id)
    {
        return Ok(AssistantLiveDisplayBindIntent { source_id: Some(source_id.clone()) });
    }
    Err("Invalid Assistant Live display-bind request.".to_owned())
}

/// A parsed display release intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveDisplayReleaseIntent {
    /// Binding token.
    pub binding_id: String,
}

/// Parses a display release intent.
pub fn parse_assistant_live_display_release_intent(
    value: &LiveValue,
) -> Result<AssistantLiveDisplayReleaseIntent, String> {
    if is_record(value)
        && exact_keys(value, &["bindingId"])
        && let Some(LiveValue::String(binding_id)) = value.entry("bindingId")
        && !binding_id.is_empty()
        && binding_id.encode_utf16().count() <= 128
    {
        return Ok(AssistantLiveDisplayReleaseIntent { binding_id: binding_id.clone() });
    }
    Err("Invalid Assistant Live display-release request.".to_owned())
}

/// A parsed tool result intent.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantLiveToolResultIntent {
    /// Session id.
    pub session_id: String,
    /// Broker request id.
    pub request_id: String,
    /// Response object (copied through JSON).
    pub response: aiden_json::Object,
}

/// Parses a tool result intent.
pub fn parse_assistant_live_tool_result_intent(value: &LiveValue) -> Result<AssistantLiveToolResultIntent, String> {
    if !is_record(value)
        || !exact_keys(value, &["requestId", "response", "sessionId"])
        || !valid_session_id(value.entry("sessionId"))
        || !matches!(value.entry("requestId"), Some(LiveValue::String(id)) if valid_request_id(id))
        || !matches!(value.entry("response"), Some(LiveValue::Object(_)))
    {
        return Err("Invalid Assistant Live tool result.".to_owned());
    }
    let json = json_stringify(value.entry("response").unwrap_or(&LiveValue::Null))
        .map_err(|_| "Invalid Assistant Live tool result.".to_owned())?;
    if json.len() > ASSISTANT_LIVE_MAX_TOOL_RESULT_BYTES {
        return Err("Assistant Live tool result is too large.".to_owned());
    }
    let parsed = aiden_json::parse(&json).map_err(|_| "Invalid Assistant Live tool result.".to_owned())?;
    let response = parsed.as_object().cloned().ok_or_else(|| "Invalid Assistant Live tool result.".to_owned())?;
    Ok(AssistantLiveToolResultIntent {
        session_id: value.entry("sessionId").and_then(LiveValue::as_str).unwrap_or("").to_owned(),
        request_id: value.entry("requestId").and_then(LiveValue::as_str).unwrap_or("").to_owned(),
        response,
    })
}

fn valid_request_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix('r') else {
        return false;
    };
    (1..=9).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit())
}

/// A parsed note intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveNoteIntent {
    /// Session id.
    pub session_id: String,
    /// Note text.
    pub text: String,
    /// Answer once handed to Live.
    pub await_delivery: Option<bool>,
}

/// Parses a note intent.
pub fn parse_assistant_live_note_intent(value: &LiveValue) -> Result<AssistantLiveNoteIntent, String> {
    let await_delivery = is_record(value) && has_key(value, "awaitDelivery");
    let keys: &[&str] = if await_delivery { &["awaitDelivery", "sessionId", "text"] } else { &["sessionId", "text"] };
    let text_ok = match value.entry("text") {
        Some(LiveValue::String(text)) => {
            !text.trim().is_empty() && text.encode_utf16().count() <= ASSISTANT_LIVE_MAX_NOTE_CHARS
        }
        _ => false,
    };
    let valid = is_record(value)
        && exact_keys(value, keys)
        && (!await_delivery || matches!(value.entry("awaitDelivery"), Some(LiveValue::Bool(true))))
        && valid_session_id(value.entry("sessionId"))
        && text_ok;
    if !valid {
        return Err("Invalid Assistant Live note.".to_owned());
    }
    Ok(AssistantLiveNoteIntent {
        session_id: value.entry("sessionId").and_then(LiveValue::as_str).unwrap_or("").to_owned(),
        text: value.entry("text").and_then(LiveValue::as_str).unwrap_or("").to_owned(),
        await_delivery: await_delivery.then_some(true),
    })
}

/// Converts a plain JSON value to a LiveValue (numbers/strings/objects only).
pub fn live_value_from_json(value: &Value) -> LiveValue {
    match value {
        Value::Null => LiveValue::Null,
        Value::Bool(flag) => LiveValue::Bool(*flag),
        Value::Number(number) => LiveValue::Number(*number),
        Value::String(text) => LiveValue::String(text.as_str().to_owned()),
        Value::Array(items) => LiveValue::Object(
            items.iter().enumerate().map(|(index, item)| (index.to_string(), live_value_from_json(item))).collect(),
        ),
        Value::Object(object) => {
            LiveValue::Object(object.iter().map(|(key, value)| (key.clone(), live_value_from_json(value))).collect())
        }
    }
}
