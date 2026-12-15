//! Revision 60 (`voiceInput`): the chat as sent and which user messages read `By voice`
//! (`main/services/aiden-remote-protocol.ts`, `parseVoiceInputFixture`).

use aiden_json::Value;

use crate::dto::parse_chat_projection_labelled;
use crate::error::{ProtoError, fail};
use crate::fixture::fixture_record;

/// `parseVoiceInputFixture`: the chat projection and the reader-marked user message ids.
pub fn parse_voice_input_fixture(value: &Value) -> Result<Value, ProtoError> {
    if !value.is_object() {
        return fail("Voice input fixture must be an object.");
    }
    fixture_record(Some(value), "Voice input fixture", &["chat", "voiceMessageIds"], &[])?;
    let chat_value = value.get("chat").unwrap_or(&Value::Null);
    let chat = parse_chat_projection_labelled(chat_value, "Voice input chat")?;
    let Some(expected) = value.get("voiceMessageIds").and_then(Value::as_array) else {
        return fail("Voice input fixture voiceMessageIds must be strings.");
    };
    let Some(expected_ids): Option<Vec<&str>> = expected.iter().map(Value::as_str).collect() else {
        return fail("Voice input fixture voiceMessageIds must be strings.");
    };
    let marked: Vec<&str> = chat
        .messages
        .iter()
        .filter(|message| message.input_source.as_deref() == Some("voice"))
        .map(|message| message.id.as_str())
        .collect();
    if marked.len() != expected_ids.len() || marked.iter().zip(&expected_ids).any(|(left, right)| left != right) {
        return fail("Voice input fixture marks different messages than the parser.");
    }
    if let Ok(chat_value) = aiden_json::to_value(&chat) {
        let mut out = aiden_json::Object::new();
        out.insert("chat", chat_value);
        out.insert("voiceMessageIds", Value::Array(expected_ids.iter().map(|id| (*id).into()).collect()));
        Ok(Value::Object(out))
    } else {
        fail("Voice input fixture chat could not be serialized.")
    }
}
