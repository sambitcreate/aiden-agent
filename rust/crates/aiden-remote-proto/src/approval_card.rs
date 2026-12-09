//! Revision 69 (`approval:plain-words`) client parsers: the typed approval card
//! (`parseAidenRemoteApprovalCard`, `main/services/aiden-remote-bot-ux.ts`) and a phone's own
//! stream approval (`parseAidenRemotePhoneStreamApproval`, `main/services/aiden-remote-protocol.ts`).
//!
//! Both are the strict decoders shipped iOS and Android clients mirror: an unknown key, an
//! off-contract value or plain words on anything but a shell card with a command is refused, and
//! a field the card's own buttons cannot offer must not be claimed by the envelope.

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};

/// `APPROVAL_CARD_KINDS`.
pub const APPROVAL_CARD_KINDS: [&str; 6] = ["generic", "explicit", "mac", "batch", "held_change", "schedule"];
/// `APPROVAL_CARD_LIMITS`.
pub mod card_limits {
    /// `title`.
    pub const TITLE: usize = 200;
    /// `argumentCount`.
    pub const ARGUMENT_COUNT: usize = 16;
    /// `key`.
    pub const KEY: usize = 40;
    /// `value`.
    pub const VALUE: usize = 500;
    /// `body`.
    pub const BODY: usize = 16_000;
    /// `rows`.
    pub const ROWS: usize = 60;
    /// `notes`.
    pub const NOTES: usize = 6;
    /// `note`.
    pub const NOTE: usize = 400;
    /// `explanation` (`COMMAND_READING_LIMITS.explanation`).
    pub const EXPLANATION: usize = 400;
    /// `tags`.
    pub const TAGS: usize = 8;
    /// `tagLabel`.
    pub const TAG_LABEL: usize = 80;
}

const CARD_KEYS: [&str; 12] = [
    "kind",
    "mac",
    "title",
    "arguments",
    "body",
    "explanation",
    "tags",
    "previous",
    "rows",
    "notes",
    "buttons",
    "allowOnMac",
];

/// `assertAllowedKeys`: every key must be allowed (missing keys are the caller's business).
fn assert_allowed_keys(object: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} has an unknown field: {key}.")),
        None => Ok(()),
    }
}

fn has(object: &Object, key: &str) -> bool {
    object.get(key).is_some()
}

/// `text(value, label, max, {blank})`.
fn text(value: Option<&Value>, label: &str, maximum: usize, blank: bool) -> Result<String, ProtoError> {
    let Some(Value::String(text)) = value else { return fail(format!("{label} must be a string.")) };
    if text.chars().count() > maximum {
        return fail(format!("{label} is too long."));
    }
    if !blank && text.trim().is_empty() {
        return fail(format!("{label} must not be blank."));
    }
    Ok(text.as_str().to_owned())
}

fn member(value: Option<&Value>, values: &[&str], label: &str) -> Result<String, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(text) if values.contains(&text) => Ok(text.to_owned()),
        _ => fail(format!("{label} is not a known value.")),
    }
}

fn list<T>(
    value: Option<&Value>,
    label: &str,
    maximum: usize,
    item: impl Fn(&Value, usize) -> Result<T, ProtoError>,
) -> Result<Vec<T>, ProtoError> {
    let Some(Value::Array(entries)) = value else {
        return fail(format!("{label} must be a list of at most {maximum}."));
    };
    if entries.len() > maximum {
        return fail(format!("{label} must be a list of at most {maximum}."));
    }
    entries.iter().enumerate().map(|(index, entry)| item(entry, index)).collect()
}

fn object_of<'a>(value: &'a Value, label: &str) -> Result<&'a Object, ProtoError> {
    match value {
        Value::Object(object) => Ok(object),
        _ => fail(format!("{label} must be an object.")),
    }
}

/// `parseCardText`.
fn parse_card_text(value: &Value, label: &str) -> Result<(), ProtoError> {
    let object = object_of(value, label)?;
    assert_allowed_keys(object, &["format", "text"], label)?;
    member(object.get("format"), &["command", "text"], &format!("{label} format"))?;
    text(object.get("text"), &format!("{label} text"), card_limits::BODY, false)?;
    Ok(())
}

/// `parseCardButton`.
fn parse_card_button(value: &Value, index: usize) -> Result<(bool, Option<String>), ProtoError> {
    let object = object_of(value, "Approval card button")?;
    assert_allowed_keys(object, &["label", "decision", "scope", "answered"], "Approval card button")?;
    let decision = member(object.get("decision"), &["allow", "deny"], "Approval card button decision")?;
    if has(object, "scope") && decision != "allow" {
        return fail("Only an allow button carries a scope.");
    }
    if index == 0 && decision != "deny" {
        return fail("An approval card's first button is its deny.");
    }
    text(object.get("label"), "Approval card button label", 80, false)?;
    let scope = if has(object, "scope") {
        Some(member(object.get("scope"), &["chat", "always"], "Approval card button scope")?)
    } else {
        None
    };
    text(object.get("answered"), "Approval card button answered", 80, false)?;
    Ok((decision == "allow", scope))
}

/// `plainWordsCard`: only a shell Mac card with a command body carries plain words.
fn plain_words_card(card: &Object) -> Result<(), ProtoError> {
    let body = card.get("body").and_then(Value::as_object);
    let shell = card.get("kind").and_then(Value::as_str) == Some("mac")
        && card.get("mac").and_then(Value::as_str) == Some("shell")
        && body.and_then(|body| body.get("format")).and_then(Value::as_str) == Some("command");
    if !shell {
        return fail("Only a shell card with a command carries plain words.");
    }
    Ok(())
}

/// `commandExplanation(value) === value`: one plain line, exactly as the card shows it.
fn one_plain_line(value: &str) -> bool {
    aiden_shared::command_reading::command_explanation_text(value).as_deref() == Some(value)
}

/// `parseAidenRemoteApprovalCard`.
pub fn parse_approval_card(value: &Value) -> Result<(), ProtoError> {
    let card = object_of(value, "Approval card")?;
    assert_allowed_keys(card, &CARD_KEYS, "Approval card")?;
    let kind = member(card.get("kind"), &APPROVAL_CARD_KINDS, "Approval card kind")?;
    if has(card, "mac") && kind != "mac" {
        return fail("Only a Mac card names a part of the Mac.");
    }
    let buttons = list(card.get("buttons"), "Approval card buttons", 5, parse_card_button)?;
    if buttons.is_empty() {
        return fail("An approval card offers at least Deny.");
    }
    let allows = buttons.iter().any(|(allow, _)| *allow);
    if has(card, "allowOnMac") == allows {
        return fail("A card says where to allow it exactly when it offers no allow here.");
    }
    if has(card, "mac") {
        member(card.get("mac"), &["shell", "files", "computer_use"], "Approval card mac")?;
    }
    text(card.get("title"), "Approval card title", card_limits::TITLE, false)?;
    list(card.get("arguments"), "Approval card arguments", card_limits::ARGUMENT_COUNT, |entry, _| {
        let argument = object_of(entry, "Approval card argument")?;
        assert_allowed_keys(argument, &["key", "value"], "Approval card argument")?;
        text(argument.get("key"), "Approval card argument key", card_limits::KEY, false)?;
        text(argument.get("value"), "Approval card argument value", card_limits::VALUE, false)?;
        Ok(())
    })?;
    if let Some(body) = card.get("body") {
        parse_card_text(body, "Approval card body")?;
    }
    // Revision 69: a shell card's plain words, beside its command.
    if has(card, "explanation") {
        plain_words_card(card)?;
        let explanation = text(card.get("explanation"), "Approval card explanation", card_limits::EXPLANATION, false)?;
        if !one_plain_line(&explanation) {
            return fail("Approval card explanation must be one plain line.");
        }
    }
    if has(card, "tags") {
        plain_words_card(card)?;
        let tags = list(card.get("tags"), "Approval card tags", card_limits::TAGS, |entry, _| {
            let tag = object_of(entry, "Approval card tag")?;
            assert_allowed_keys(tag, &["label", "tone"], "Approval card tag")?;
            text(tag.get("label"), "Approval card tag label", card_limits::TAG_LABEL, false)?;
            member(tag.get("tone"), &["calm", "risk"], "Approval card tag tone")?;
            Ok(())
        })?;
        if tags.is_empty() {
            return fail("Approval card tags, when sent, are not empty.");
        }
    }
    if let Some(previous) = card.get("previous") {
        parse_card_text(previous, "Approval card previous")?;
    }
    if has(card, "rows") {
        list(card.get("rows"), "Approval card rows", card_limits::ROWS, |entry, _| {
            let row = object_of(entry, "Approval card row")?;
            assert_allowed_keys(row, &["label", "value"], "Approval card row")?;
            text(row.get("label"), "Approval card row label", card_limits::KEY * 2, false)?;
            text(row.get("value"), "Approval card row value", card_limits::VALUE, true)?;
            Ok(())
        })?;
    }
    if has(card, "notes") {
        list(card.get("notes"), "Approval card notes", card_limits::NOTES, |note, _| {
            text(Some(note), "Approval card note", card_limits::NOTE, false).map(|_| ())
        })?;
    }
    if has(card, "allowOnMac") {
        text(card.get("allowOnMac"), "Approval card allowOnMac", 120, false)?;
    }
    Ok(())
}
