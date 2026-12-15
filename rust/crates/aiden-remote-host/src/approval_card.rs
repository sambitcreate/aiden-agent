//! `parseAidenRemotePhoneStreamApproval` (`main/services/aiden-remote-protocol.ts`): the strict
//! decoder a phone applies to its own `GET /streams/{id}/approval`.
//!
//! Revision 61 fields (`schedule`, `card`) are validated when present, and a card's envelope must
//! not claim an allow or a scope its buttons do not offer. The typed card itself is parsed by
//! [`aiden_remote_proto::approval_card::parse_approval_card`], the decoder both clients mirror.

use aiden_json::{Object, Value};
use aiden_remote_proto::ProtoError;

/// `AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH`.
const MAX_IDENTIFIER: usize = 160;

const STREAM_APPROVAL_KEYS: [&str; 11] = [
    "approvalId",
    "streamId",
    "chatId",
    "summary",
    "toolCallId",
    "toolName",
    "expiresAt",
    "canAllow",
    "scopes",
    "schedule",
    "card",
];

fn fail<T>(message: impl Into<String>) -> Result<T, ProtoError> {
    Err(ProtoError::new(message))
}

fn assert_allowed_keys(object: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} contains unsupported field {key}.")),
        None => Ok(()),
    }
}

fn bounded(object: &Object, key: &str, label: &str, maximum: usize, allow_empty: bool) -> Result<String, ProtoError> {
    let Some(Value::String(text)) = object.get(key) else {
        return fail(format!("{label} {key} must be a string."));
    };
    if (!allow_empty && text.is_empty()) || text.chars().count() > maximum {
        return fail(format!("Aiden Remote field {key} exceeds {maximum} characters."));
    }
    Ok(text.as_str().to_owned())
}

/// `parsePhoneApprovalCard`: `canAllow` and `scopes` must be ones the card offers.
fn parse_phone_approval_card(payload: &Object, label: &str) -> Result<(), ProtoError> {
    let Some(card) = payload.get("card") else { return Ok(()) };
    aiden_remote_proto::approval_card::parse_approval_card(card)?;
    let card = card.as_object().ok_or_else(|| ProtoError::new("Approval card must be an object."))?;
    let allows = |scope: Option<&str>| {
        card.get("buttons").and_then(Value::as_array).is_some_and(|buttons| {
            buttons.iter().any(|button| {
                button.get("decision").and_then(Value::as_str) == Some("allow")
                    && button.get("scope").and_then(Value::as_str).or(Some("once")) == scope.or(Some("once"))
            })
        })
    };
    if payload.get("canAllow").and_then(Value::as_bool) != Some(allows(None)) {
        return fail(format!("{label} canAllow must match its card."));
    }
    if let Some(Value::Array(scopes)) = payload.get("scopes")
        && scopes.iter().filter_map(Value::as_str).any(|scope| !allows(Some(scope)))
    {
        return fail(format!("{label} scopes must be ones its card offers."));
    }
    Ok(())
}

/// `parsePhoneApprovalCommon`.
fn parse_phone_approval_common(payload: &Object, label: &str) -> Result<(), ProtoError> {
    if let Some(schedule) = payload.get("schedule") {
        let schedule =
            serde_json::to_value(schedule).map_err(|_| ProtoError::new("Stream approval schedule is invalid."))?;
        aiden_schedule::parse_aiden_remote_approval_schedule(&schedule).map_err(ProtoError::new)?;
    }
    bounded(payload, "approvalId", label, MAX_IDENTIFIER, false)?;
    bounded(payload, "summary", label, 2_000, false)?;
    bounded(payload, "toolCallId", label, 128, true)?;
    bounded(payload, "toolName", label, 120, false)?;
    let Some(can_allow) = payload.get("canAllow").and_then(Value::as_bool) else {
        return fail(format!("{label} canAllow must be boolean."));
    };
    if let Some(scopes) = payload.get("scopes") {
        if !can_allow {
            return fail(format!("A deny-only {} offers no scopes.", label.to_lowercase()));
        }
        let Some(scopes) = scopes.as_array() else { return fail(format!("{label} scopes are invalid.")) };
        if scopes.iter().any(|scope| !matches!(scope.as_str(), Some("once" | "chat" | "always"))) {
            return fail(format!("{label} scopes are invalid."));
        }
    }
    parse_phone_approval_card(payload, label)
}

/// `parseAidenRemotePhoneStreamApproval`.
pub fn parse_phone_stream_approval(value: &Value) -> Result<(), ProtoError> {
    let Some(approval) = value.as_object() else {
        return fail("Stream approval must be an object.");
    };
    assert_allowed_keys(approval, &STREAM_APPROVAL_KEYS, "Stream approval")?;
    bounded(approval, "streamId", "Stream approval", MAX_IDENTIFIER, false)?;
    bounded(approval, "chatId", "Stream approval", MAX_IDENTIFIER, false)?;
    bounded(approval, "expiresAt", "Stream approval", 40, false)?;
    parse_phone_approval_common(approval, "Stream approval")
}

const RUN_APPROVAL_KEYS: [&str; 8] =
    ["approvalId", "summary", "toolCallId", "toolName", "canAllow", "scopes", "schedule", "card"];

/// `parseAidenRemotePhoneRunApproval`.
pub fn parse_phone_run_approval(value: &Value) -> Result<(), ProtoError> {
    let Some(approval) = value.as_object() else {
        return fail("Run approval must be an object.");
    };
    assert_allowed_keys(approval, &RUN_APPROVAL_KEYS, "Run approval")?;
    parse_phone_approval_common(approval, "Run approval")
}
