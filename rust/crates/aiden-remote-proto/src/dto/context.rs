//! `GET /chats/{chatId}/context` (contract revision 41): the host's own composer-meter
//! projection reduced to the wire allowlist, or `null` when the host cannot project the chat.
//!
//! Ported from `AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS`, `parseAidenRemoteContextPressure`,
//! `projectAidenRemoteContextPressure` and `parseAidenRemoteChatContextPressure`.

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};

/// `AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS`, in the order the host writes them.
pub const CONTEXT_PRESSURE_FIELDS: &[&str] = &[
    "contextTokens",
    "contextWindow",
    "inputBudgetTokens",
    "reservedTokens",
    "percentOfWindow",
    "percentOfUsableInput",
    "shouldCompact",
    "messageTokens",
    "staticTokens",
    "source",
    "computedAt",
];

/// The only two sources a phone may be told about.
const CONTEXT_PRESSURE_SOURCES: [&str; 2] = ["provider-anchored", "estimated"];

/// `AidenRemoteContextPressure`: counts only, never the host's tool, server or cache detail.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextPressure {
    pub context_tokens: f64,
    pub context_window: f64,
    pub input_budget_tokens: f64,
    pub reserved_tokens: f64,
    pub percent_of_window: f64,
    pub percent_of_usable_input: f64,
    pub should_compact: bool,
    pub message_tokens: f64,
    pub static_tokens: f64,
    pub source: String,
    pub computed_at: f64,
}

impl ContextPressure {
    /// The wire object, in field order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("contextTokens", self.context_tokens.into());
        out.insert("contextWindow", self.context_window.into());
        out.insert("inputBudgetTokens", self.input_budget_tokens.into());
        out.insert("reservedTokens", self.reserved_tokens.into());
        out.insert("percentOfWindow", self.percent_of_window.into());
        out.insert("percentOfUsableInput", self.percent_of_usable_input.into());
        out.insert("shouldCompact", self.should_compact.into());
        out.insert("messageTokens", self.message_tokens.into());
        out.insert("staticTokens", self.static_tokens.into());
        out.insert("source", self.source.as_str().into());
        out.insert("computedAt", self.computed_at.into());
        Value::Object(out)
    }
}

/// `contextPressureNumber`: a finite, non-negative number at or below `Number.MAX_SAFE_INTEGER`.
fn pressure_number(value: Option<&Value>, label: &str) -> Result<f64, ProtoError> {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() && number >= 0.0 && number <= crate::MAX_SAFE_INTEGER as f64 => Ok(number),
        _ => fail(format!("{label} must be a bounded non-negative number.")),
    }
}

/// `parseAidenRemoteContextPressure`.
pub fn parse_context_pressure(value: Option<&Value>, label: &str) -> Result<ContextPressure, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    if let Some(key) = record.keys().find(|key| !CONTEXT_PRESSURE_FIELDS.contains(&key.as_str())) {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    let should_compact = match record.get("shouldCompact") {
        Some(Value::Bool(value)) => *value,
        _ => return fail(format!("{label} shouldCompact must be a boolean.")),
    };
    let source = match record.get("source").and_then(Value::as_str) {
        Some(source) if CONTEXT_PRESSURE_SOURCES.contains(&source) => source.to_owned(),
        _ => return fail(format!("{label} source is not supported.")),
    };
    let context_window = pressure_number(record.get("contextWindow"), &format!("{label} contextWindow"))?;
    if context_window < 1.0 {
        return fail(format!("{label} contextWindow must be positive."));
    }
    Ok(ContextPressure {
        context_tokens: pressure_number(record.get("contextTokens"), &format!("{label} contextTokens"))?,
        context_window,
        input_budget_tokens: pressure_number(record.get("inputBudgetTokens"), &format!("{label} inputBudgetTokens"))?,
        reserved_tokens: pressure_number(record.get("reservedTokens"), &format!("{label} reservedTokens"))?,
        percent_of_window: pressure_number(record.get("percentOfWindow"), &format!("{label} percentOfWindow"))?,
        percent_of_usable_input: pressure_number(
            record.get("percentOfUsableInput"),
            &format!("{label} percentOfUsableInput"),
        )?,
        should_compact,
        message_tokens: pressure_number(record.get("messageTokens"), &format!("{label} messageTokens"))?,
        static_tokens: pressure_number(record.get("staticTokens"), &format!("{label} staticTokens"))?,
        source,
        computed_at: pressure_number(record.get("computedAt"), &format!("{label} computedAt"))?,
    })
}

/// `projectAidenRemoteContextPressure`: keep only the documented counts. A projection the
/// allowlist cannot describe is refused, so a half-filled meter never reaches a phone.
pub fn project_context_pressure(pressure: &Object) -> Result<ContextPressure, ProtoError> {
    let mut picked = Object::new();
    for field in CONTEXT_PRESSURE_FIELDS {
        match pressure.get(field) {
            Some(value) => {
                picked.insert(*field, value.clone());
            }
            None => return fail(format!("Context pressure must carry {field}.")),
        }
    }
    parse_context_pressure(Some(&Value::Object(picked)), "Context pressure")
}

/// `AidenRemoteChatContextPressure`: `pressure` is `null` when the host cannot project the chat.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatContextPressure {
    pub chat_id: String,
    pub pressure: Option<ContextPressure>,
}

impl ChatContextPressure {
    /// The wire object: `{ chatId, pressure }`, with `pressure` written as `null` when absent.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("chatId", self.chat_id.as_str().into());
        out.insert(
            "pressure",
            match &self.pressure {
                Some(pressure) => pressure.to_value(),
                None => Value::Null,
            },
        );
        Value::Object(out)
    }
}

/// `parseAidenRemoteChatContextPressure`.
pub fn parse_chat_context_pressure(value: Option<&Value>, label: &str) -> Result<ChatContextPressure, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    if let Some(key) = record.keys().find(|key| key.as_str() != "chatId" && key.as_str() != "pressure") {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    let chat_id = match record.get("chatId").and_then(Value::as_str) {
        Some(chat_id)
            if (1..=128).contains(&chat_id.len())
                && chat_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')) =>
        {
            chat_id.to_owned()
        }
        _ => return fail(format!("{label} chatId must be a public identifier.")),
    };
    let Some(raw) = record.get("pressure") else {
        return fail(format!("{label} must carry pressure."));
    };
    let pressure =
        if raw.is_null() { None } else { Some(parse_context_pressure(Some(raw), &format!("{label} pressure"))?) };
    Ok(ChatContextPressure { chat_id, pressure })
}
