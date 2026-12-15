//! Bot durable session, entry, event, hand-off, issue, access-request, plan, allowed, memory,
//! and strict routine-notification parsers (`main/services/aiden-remote-protocol.ts`).

use std::collections::HashSet;

use aiden_json::{Object, Value};

use aiden_composer_core::ask_user_question::{
    ASK_USER_MAX_CUSTOM_ANSWER_LENGTH, ASK_USER_MAX_LABEL_LENGTH, ASK_USER_MAX_OPTIONS, ASK_USER_MAX_QUESTIONS,
    AskUserQuestion, parse_ask_user_questions,
};

use crate::approval_card::parse_approval_card;
use crate::bot::ux::{BOT_SETTINGS_CHANGE_ENTRY_TYPES, BOT_SUGGESTION_ENTRY_TYPES, parse_bot_ux_entry};
use crate::bot::{
    BOT_ACTIVITY_APP_MAX_CHARS, BOT_ALLOWED_PAGE_SIZE, BOT_HANDOFF_ACTION_MAX_CHARS, BOT_HANDOFF_KINDS,
    BOT_HANDOFF_NOTE_MAX_CHARS, BOT_HANDOFF_OUTCOMES, BOT_HANDOFF_URL_MAX_CHARS, BOT_HANDOFF_WHY_MAX_CHARS,
    BOT_ISSUE_BODY_MAX_CHARS, BOT_ISSUE_KINDS, BOT_ISSUE_MAX, BOT_ISSUE_TITLE_MAX_CHARS, BOT_MEMORY_ENTRY_MAX_CHARS,
    BOT_MEMORY_STORE_MAX_ENTRIES, BOT_MEMORY_TEXT_MAX_CHARS, BOT_MESSAGE_MAX_ATTACHMENTS, BOT_MESSAGE_MAX_CHARS,
    BOT_QUEUED_MAX, BOT_QUEUED_WITHDRAW_OUTCOMES, BOT_ROUTINE_NOTIFICATION_KINDS,
    BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS, BOT_ROUTINE_NOTIFICATIONS_MAX, BOT_ROUTINE_PROPOSAL_STATUSES,
    BOT_SESSION_BLOCKED_REASONS, BOT_SESSION_EVENT_TYPES, BOT_SESSION_MAX_ENTRIES, BOT_SESSION_MAX_TEXT_CHARS,
    BOT_SESSION_STATES, BOT_SHARED_IMAGE_MAX_BYTES, BOT_SHARED_IMAGE_MIME_TYPES, BOT_SHARED_IMAGE_NAME_MAX_CHARS,
    BOT_WHEN_BUSY_MODES, assert_exact_keys, bounded_bot_id, bounded_int, bounded_plugin_id, bounded_text,
    date_time_value, enum_member, has_own, is_bot_handoff_open_url, is_bot_id, parse_bot_routine_schedule,
    required_bool, without_bot_handoff_controls,
};
use crate::error::{ProtoError, fail};
use crate::limits::{MAX_SAFE_INTEGER, PROTOCOL_VERSION};

fn is_entry_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_submission_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && is_bot_id(s)
}

fn is_wait_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_epoch(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_activity_phase(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn is_uuid_lower(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, &c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_issue_id(s: &str) -> bool {
    (1..=160).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_attachment_id(s: &str) -> bool {
    s.strip_prefix("att_").is_some_and(|rest| {
        rest.len() == 43 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn bounded_wait_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let id = bounded_text(value, label, 64, false)?;
    if !is_wait_id(&id) {
        return fail(format!("{label} is invalid."));
    }
    Ok(id)
}

fn bounded_epoch(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let e = bounded_text(value, label, 64, false)?;
    if !is_epoch(&e) {
        return fail(format!("{label} is invalid."));
    }
    Ok(e)
}

fn plan_display_text(value: Option<&Value>, max: usize) -> Result<String, ProtoError> {
    let text = bounded_text(value, "Bot plan text", max, false)?;
    if aiden_shared::js::trim(&text).is_empty() || without_bot_handoff_controls(&text) != text {
        return fail("Bot plan text is invalid.");
    }
    Ok(text)
}

/// Parses `{ state, interrupted, blocked? }` inside a session or state event.
pub(crate) fn parse_bot_session_state_fields(obj: &Object, label: &str) -> Result<Object, ProtoError> {
    let state = enum_member(obj.get("state"), &BOT_SESSION_STATES, &format!("{label} state"))?;
    let interrupted = required_bool(obj.get("interrupted"), &format!("{label} interrupted"))?;
    if interrupted != (state == "interrupted") {
        return fail(format!("{label} interrupted must agree with its state."));
    }
    if has_own(obj, "blocked") && !interrupted {
        return fail(format!("{label} blocked is only valid while interrupted."));
    }
    let blocked = if has_own(obj, "blocked") {
        Some(enum_member(obj.get("blocked"), &BOT_SESSION_BLOCKED_REASONS, &format!("{label} blocked"))?)
    } else {
        None
    };
    let mut out = Object::new();
    out.insert("state", state.into());
    out.insert("interrupted", interrupted.into());
    if let Some(b) = blocked {
        out.insert("blocked", b.into());
    }
    Ok(out)
}

/// `parseAidenRemoteBotSessionStateView`.
pub fn parse_bot_session_state_view(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session state must be an object.");
    };
    assert_exact_keys(obj, &["state", "interrupted", "blocked"], "Bot session state")?;
    Ok(Value::Object(parse_bot_session_state_fields(obj, "Bot session")?))
}

/// `parseAidenRemoteBotRoutineProposalId`.
pub fn parse_bot_routine_proposal_id(value: Option<&Value>) -> Result<String, ProtoError> {
    let Some(Value::String(s)) = value else {
        return fail("Bot routine proposal id is invalid.");
    };
    if !is_uuid_lower(s) {
        return fail("Bot routine proposal id is invalid.");
    }
    Ok(s.as_str().to_owned())
}

/// `parseAidenRemoteBotSessionEntryId`.
pub fn parse_bot_session_entry_id(value: Option<&Value>) -> Result<String, ProtoError> {
    let id = bounded_text(value, "Bot session entry id", 128, false)?;
    if !is_entry_id(&id) {
        return fail("Bot session entry id is invalid.");
    }
    Ok(id)
}

/// `parseAidenRemoteBotSubmissionId`.
pub fn parse_bot_submission_id(value: Option<&Value>) -> Result<String, ProtoError> {
    let id = bounded_text(value, "Bot submissionId", 64, false)?;
    if !is_submission_id(&id) {
        return fail("Bot submissionId is invalid.");
    }
    Ok(id)
}

/// `parseBotPeerId`.
fn peer_id(value: Option<&Value>) -> Result<String, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(id) if id.len() <= 160 && is_bot_id(id) => Ok(id.to_owned()),
        _ => fail("Invalid peer identity."),
    }
}

/// `parseAidenRemoteBotSessionEntry`.
pub fn parse_bot_session_entry(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session entry must be an object.");
    };
    if let Some(ty) = obj.get("type").and_then(Value::as_str)
        && (BOT_SETTINGS_CHANGE_ENTRY_TYPES.contains(&ty) || BOT_SUGGESTION_ENTRY_TYPES.contains(&ty))
    {
        return parse_bot_ux_entry(value);
    }
    let id = parse_bot_session_entry_id(obj.get("id"))?;
    let mut out = Object::new();
    match obj.get("type").and_then(Value::as_str) {
        Some("message") => {
            assert_exact_keys(
                obj,
                &["type", "id", "role", "text", "createdAt", "label", "interrupted", "submissionId"],
                "Bot session message",
            )?;
            let role = enum_member(obj.get("role"), &["user", "assistant"], "Bot session message role")?;
            if has_own(obj, "interrupted")
                && (obj.get("interrupted").and_then(Value::as_bool) != Some(true) || role != "assistant")
            {
                return fail("Only an assistant message can be marked interrupted.");
            }
            if has_own(obj, "submissionId") && (role != "user" || has_own(obj, "label")) {
                return fail("Only the person's message can carry a submissionId.");
            }
            let submission_id = if has_own(obj, "submissionId") {
                Some(parse_bot_submission_id(obj.get("submissionId"))?)
            } else {
                None
            };
            out.insert("type", "message".into());
            out.insert("id", id.into());
            out.insert("role", role.into());
            out.insert(
                "text",
                bounded_text(obj.get("text"), "Bot session message text", BOT_SESSION_MAX_TEXT_CHARS, true)?.into(),
            );
            if has_own(obj, "createdAt") {
                out.insert("createdAt", date_time_value(obj.get("createdAt"), "Bot session message createdAt")?.into());
            }
            if has_own(obj, "label") {
                out.insert("label", bounded_text(obj.get("label"), "Bot session message label", 120, false)?.into());
            }
            if has_own(obj, "interrupted") {
                out.insert("interrupted", true.into());
            }
            if let Some(sid) = submission_id {
                out.insert("submissionId", sid.into());
            }
        }
        Some("connect_card") => {
            assert_exact_keys(
                obj,
                &["type", "id", "pluginId", "name", "iconId", "reason", "status"],
                "Bot connect card",
            )?;
            out.insert("type", "connect_card".into());
            out.insert("id", id.into());
            out.insert("pluginId", bounded_plugin_id(obj.get("pluginId"), "Bot connect card pluginId")?.into());
            out.insert("name", bounded_text(obj.get("name"), "Bot connect card name", 120, false)?.into());
            out.insert("iconId", bounded_plugin_id(obj.get("iconId"), "Bot connect card iconId")?.into());
            out.insert("reason", bounded_text(obj.get("reason"), "Bot connect card reason", 280, false)?.into());
            out.insert(
                "status",
                enum_member(obj.get("status"), &["pending", "connected", "dismissed"], "Bot connect card status")?
                    .into(),
            );
        }
        Some("notice") => {
            assert_exact_keys(obj, &["type", "id", "notice"], "Bot session notice")?;
            out.insert("type", "notice".into());
            out.insert("id", id.into());
            out.insert("notice", enum_member(obj.get("notice"), &["session_reset"], "Bot session notice")?.into());
        }
        Some("failed_turn") => {
            assert_exact_keys(obj, &["type", "id", "createdAt", "retryText"], "Bot failed turn")?;
            out.insert("type", "failed_turn".into());
            out.insert("id", id.into());
            if has_own(obj, "createdAt") {
                out.insert("createdAt", date_time_value(obj.get("createdAt"), "Bot failed turn createdAt")?.into());
            }
            if has_own(obj, "retryText") {
                out.insert(
                    "retryText",
                    bounded_text(obj.get("retryText"), "Bot failed turn retryText", BOT_SESSION_MAX_TEXT_CHARS, false)?
                        .into(),
                );
            }
        }
        Some("peer") => {
            assert_exact_keys(
                obj,
                &[
                    "type",
                    "id",
                    "exchangeId",
                    "direction",
                    "peerBotId",
                    "peerName",
                    "messageKind",
                    "createdAt",
                    "final",
                ],
                "Bot peer entry",
            )?;
            let message_kind = enum_member(
                obj.get("messageKind"),
                &["request", "question", "status", "fyi", "result"],
                "Peer message kind",
            )?;
            if has_own(obj, "final")
                && (obj.get("final").and_then(Value::as_bool) != Some(true) || message_kind != "result")
            {
                return fail("Only a final peer result may carry the final flag.");
            }
            out.insert("type", "peer".into());
            out.insert("id", id.into());
            out.insert("exchangeId", peer_id(obj.get("exchangeId"))?.into());
            out.insert("direction", enum_member(obj.get("direction"), &["sent", "received"], "Peer direction")?.into());
            out.insert("peerBotId", peer_id(obj.get("peerBotId"))?.into());
            out.insert("peerName", bounded_text(obj.get("peerName"), "Peer name", 160, false)?.into());
            out.insert("messageKind", message_kind.into());
            if has_own(obj, "createdAt") {
                out.insert("createdAt", date_time_value(obj.get("createdAt"), "Peer entry createdAt")?.into());
            }
            if obj.get("final").and_then(Value::as_bool) == Some(true) {
                out.insert("final", true.into());
            }
        }
        Some("memory_update") => {
            assert_exact_keys(obj, &["type", "id", "createdAt", "text"], "Bot memory update")?;
            out.insert("type", "memory_update".into());
            out.insert("id", id.into());
            if has_own(obj, "createdAt") {
                out.insert("createdAt", date_time_value(obj.get("createdAt"), "Bot memory update createdAt")?.into());
            }
            if has_own(obj, "text") {
                out.insert(
                    "text",
                    bounded_text(obj.get("text"), "Bot memory update text", BOT_MEMORY_TEXT_MAX_CHARS, false)?.into(),
                );
            }
        }
        Some("routine_proposal") => {
            assert_exact_keys(
                obj,
                &["type", "id", "proposalId", "name", "prompt", "label", "status", "routineId", "createdAt"],
                "Bot routine proposal",
            )?;
            let status = enum_member(obj.get("status"), &BOT_ROUTINE_PROPOSAL_STATUSES, "Bot routine proposal status")?;
            if has_own(obj, "routineId") && status != "accepted" {
                return fail("Only an accepted routine proposal names its routine.");
            }
            out.insert("type", "routine_proposal".into());
            out.insert("id", id.into());
            out.insert("proposalId", parse_bot_routine_proposal_id(obj.get("proposalId"))?.into());
            out.insert("name", bounded_text(obj.get("name"), "Bot routine proposal name", 120, false)?.into());
            out.insert(
                "prompt",
                bounded_text(obj.get("prompt"), "Bot routine proposal prompt", BOT_SESSION_MAX_TEXT_CHARS, false)?
                    .into(),
            );
            out.insert("label", bounded_text(obj.get("label"), "Bot routine proposal label", 120, false)?.into());
            out.insert("status", status.into());
            if has_own(obj, "routineId") {
                out.insert(
                    "routineId",
                    bounded_text(obj.get("routineId"), "Bot routine proposal routineId", 160, false)?.into(),
                );
            }
            if has_own(obj, "createdAt") {
                out.insert(
                    "createdAt",
                    date_time_value(obj.get("createdAt"), "Bot routine proposal createdAt")?.into(),
                );
            }
        }
        Some("shared_image") => {
            assert_exact_keys(obj, &["type", "id", "name", "mimeType", "size"], "Bot shared image")?;
            let size = bounded_int(obj.get("size"), "Bot shared image size", 1, BOT_SHARED_IMAGE_MAX_BYTES as i64)?;
            out.insert("type", "shared_image".into());
            out.insert("id", id.into());
            out.insert(
                "name",
                bounded_text(obj.get("name"), "Bot shared image name", BOT_SHARED_IMAGE_NAME_MAX_CHARS, false)?.into(),
            );
            out.insert(
                "mimeType",
                enum_member(obj.get("mimeType"), &BOT_SHARED_IMAGE_MIME_TYPES, "Bot shared image mimeType")?.into(),
            );
            out.insert("size", Value::from(size as f64));
        }
        _ => return fail("Bot session entry type is invalid."),
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotSessionActivity` (§11 allow-list: phase, app, startedAt).
pub fn parse_bot_session_activity(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session activity must be an object.");
    };
    assert_exact_keys(obj, &["phase", "app", "startedAt"], "Bot session activity")?;
    let phase = bounded_text(obj.get("phase"), "Bot session activity phase", 32, false)?;
    if !is_activity_phase(&phase) {
        return fail("Bot session activity phase is invalid.");
    }
    let started_at = bounded_int(obj.get("startedAt"), "Bot session activity startedAt", 0, MAX_SAFE_INTEGER as i64)?;
    let mut out = Object::new();
    out.insert("phase", phase.into());
    if has_own(obj, "app") {
        let app = bounded_text(obj.get("app"), "Bot session activity app", BOT_ACTIVITY_APP_MAX_CHARS, false)?;
        out.insert("app", app.into());
    }
    out.insert("startedAt", Value::from(started_at as f64));
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotQueuedMessage`.
pub fn parse_bot_queued_message(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot queued message must be an object.");
    };
    assert_exact_keys(obj, &["submissionId", "mode", "text"], "Bot queued message")?;
    let submission_id = parse_bot_submission_id(obj.get("submissionId"))?;
    let mode = enum_member(obj.get("mode"), &BOT_WHEN_BUSY_MODES, "Bot queued message mode")?;
    let text = bounded_text(obj.get("text"), "Bot queued message text", BOT_MESSAGE_MAX_CHARS, false)?;
    Ok(aiden_json::json!({ "submissionId": submission_id, "mode": mode, "text": text }))
}

/// `parseAidenRemoteBotQueuedList`.
pub fn parse_bot_queued_list(value: &Value) -> Result<Vec<Value>, ProtoError> {
    let Some(arr) = value.as_array() else {
        return fail("Bot queued messages must be an array.");
    };
    if arr.len() > BOT_QUEUED_MAX {
        return fail(format!("Bot queued messages must contain at most {BOT_QUEUED_MAX} items."));
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let parsed = parse_bot_queued_message(item)?;
        let sid = parsed.get("submissionId").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(sid) {
            return fail("Bot queued message ids must be unique.");
        }
        out.push(parsed);
    }
    Ok(out)
}

/// The wire shape of a questionnaire, in the TypeScript key order.
fn ask_user_questions_value(questions: &[AskUserQuestion]) -> Value {
    Value::Array(
        questions
            .iter()
            .map(|question| {
                let options: Vec<Value> = question
                    .options
                    .iter()
                    .map(|option| aiden_json::json!({ "label": option.label, "description": option.description }))
                    .collect();
                aiden_json::json!({
                    "question": question.question,
                    "header": question.header,
                    "multiSelect": question.multi_select,
                    "options": options,
                })
            })
            .collect(),
    )
}

/// `parseAidenRemoteBotQuestion`.
pub fn parse_bot_question(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot question must be an object.");
    };
    assert_exact_keys(obj, &["waitId", "toolCallId", "questions"], "Bot question")?;
    let Some(questions) = obj.get("questions").and_then(parse_ask_user_questions) else {
        return fail("Bot question questions are invalid.");
    };
    Ok(aiden_json::json!({
        "waitId": bounded_wait_id(obj.get("waitId"), "Bot question waitId")?,
        "toolCallId": bounded_text(obj.get("toolCallId"), "Bot question toolCallId", 128, false)?,
        "questions": ask_user_questions_value(&questions),
    }))
}

fn parse_bot_approval_count(value: Option<&Value>) -> Result<i64, ProtoError> {
    bounded_int(value, "Bot approval count", 3, 20)
        .map_err(|_| ProtoError::new("Bot approval count must be an integer from 3 to 20."))
}

/// `parseAidenRemoteBotApproval`.
pub fn parse_bot_approval(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot approval must be an object.");
    };
    assert_exact_keys(
        obj,
        &["waitId", "toolCallId", "toolName", "summary", "canAllow", "alwaysCount", "card"],
        "Bot approval",
    )?;
    let can_allow = required_bool(obj.get("canAllow"), "Bot approval canAllow")?;
    if has_own(obj, "alwaysCount") && !can_allow {
        return fail("This Bot approval cannot offer Always.");
    }
    let mut out = Object::new();
    out.insert("waitId", bounded_wait_id(obj.get("waitId"), "Bot approval waitId")?.into());
    out.insert("toolCallId", bounded_text(obj.get("toolCallId"), "Bot approval toolCallId", 128, false)?.into());
    out.insert("toolName", bounded_text(obj.get("toolName"), "Bot approval toolName", 120, false)?.into());
    out.insert("summary", bounded_text(obj.get("summary"), "Bot approval summary", 2_000, false)?.into());
    out.insert("canAllow", can_allow.into());
    if has_own(obj, "alwaysCount") {
        let count = parse_bot_approval_count(obj.get("alwaysCount"))?;
        out.insert("alwaysCount", Value::from(count as f64));
    }
    if let Some(card) = obj.get("card") {
        parse_approval_card(card)?;
        out.insert("card", card.clone());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotHandoff`.
pub fn parse_bot_handoff(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot hand-off must be an object.");
    };
    assert_exact_keys(obj, &["waitId", "kind", "action", "why", "open", "takesNote", "onMac"], "Bot hand-off")?;
    if has_own(obj, "takesNote") && obj.get("takesNote").and_then(Value::as_bool) != Some(false) {
        return fail("Bot hand-off takesNote must be false when present.");
    }
    if has_own(obj, "onMac") && obj.get("onMac").and_then(Value::as_bool) != Some(true) {
        return fail("Bot hand-off onMac must be true when present.");
    }
    let kind = enum_member(obj.get("kind"), &BOT_HANDOFF_KINDS, "Bot hand-off kind")?;
    if has_own(obj, "onMac") && (kind != "action" || has_own(obj, "open")) {
        return fail("Bot hand-off onMac is only for an action card without open.");
    }
    let open = if let Some(open_val) = obj.get("open") {
        let Some(oo) = open_val.as_object() else {
            return fail("Bot hand-off open must be an object.");
        };
        assert_exact_keys(oo, &["url"], "Bot hand-off open")?;
        let url = bounded_text(oo.get("url"), "Bot hand-off open url", BOT_HANDOFF_URL_MAX_CHARS, false)?;
        if !is_bot_handoff_open_url(&url) {
            return fail("Bot hand-off open url must be an https URL.");
        }
        Some(aiden_json::json!({ "url": url }))
    } else {
        None
    };
    let action = bounded_text(obj.get("action"), "Bot hand-off action", BOT_HANDOFF_ACTION_MAX_CHARS, false)?;
    if aiden_shared::js::trim(&action).is_empty() {
        return fail("Bot hand-off action must not be blank.");
    }
    let mut out = Object::new();
    out.insert("waitId", bounded_wait_id(obj.get("waitId"), "Bot hand-off waitId")?.into());
    out.insert("kind", kind.into());
    out.insert("action", action.into());
    if has_own(obj, "why") {
        out.insert("why", bounded_text(obj.get("why"), "Bot hand-off why", BOT_HANDOFF_WHY_MAX_CHARS, false)?.into());
    }
    if let Some(o) = open {
        out.insert("open", o);
    }
    if has_own(obj, "takesNote") {
        out.insert("takesNote", false.into());
    }
    if has_own(obj, "onMac") {
        out.insert("onMac", true.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotHandoffAnswerRequest`.
pub fn parse_bot_handoff_answer_request(value: &Value) -> Result<(String, Option<String>), ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot hand-off answer must be an object.");
    };
    assert_exact_keys(obj, &["outcome", "note"], "Bot hand-off answer")?;
    let outcome = enum_member(obj.get("outcome"), &BOT_HANDOFF_OUTCOMES, "Bot hand-off answer outcome")?;
    let note = if has_own(obj, "note") {
        let note = bounded_text(obj.get("note"), "Bot hand-off answer note", BOT_HANDOFF_NOTE_MAX_CHARS, false)?;
        if aiden_shared::js::trim(&note).is_empty() {
            return fail("Bot hand-off answer note must not be blank.");
        }
        Some(note)
    } else {
        None
    };
    Ok((outcome.to_owned(), note))
}

/// `parseAidenRemoteBotHandoffAnswerReceipt`.
pub fn parse_bot_handoff_answer_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot hand-off answer receipt must be an object.");
    };
    assert_exact_keys(obj, &["waitId"], "Bot hand-off answer receipt")?;
    Ok(aiden_json::json!({ "waitId": bounded_wait_id(obj.get("waitId"), "Bot hand-off answer receipt waitId")? }))
}

/// `parseAidenRemoteBotHandoffOpenOnMacReceipt`.
pub fn parse_bot_handoff_open_on_mac_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot hand-off open-on-Mac receipt must be an object.");
    };
    assert_exact_keys(obj, &["waitId", "opened"], "Bot hand-off open-on-Mac receipt")?;
    Ok(aiden_json::json!({
        "waitId": bounded_wait_id(obj.get("waitId"), "Bot hand-off open-on-Mac receipt waitId")?,
        "opened": required_bool(obj.get("opened"), "Bot hand-off open-on-Mac receipt opened")?,
    }))
}

/// `parseAidenRemoteBotIssueAction`: one card action a phone may send. `open_settings` is the
/// desktop's own surface and never crosses the wire.
pub fn parse_bot_issue_action(value: &Value) -> Result<Value, ProtoError> {
    let invalid = || ProtoError::new("Bot issue action is invalid.");
    let obj = value.as_object().ok_or_else(invalid)?;
    let only = |keys: &[&str]| obj.keys().all(|key| keys.contains(&key.as_str()));
    match obj.get("kind").and_then(Value::as_str) {
        Some("resume_routine") if only(&["kind", "routineId"]) => {
            let routine_id =
                obj.get("routineId").and_then(Value::as_str).filter(|id| is_issue_id(id)).ok_or_else(invalid)?;
            Ok(aiden_json::json!({ "kind": "resume_routine", "routineId": routine_id }))
        }
        Some(kind @ ("stop_run" | "keep_waiting" | "open_chat" | "allow_folder" | "dismiss_access"))
            if only(&["kind"]) =>
        {
            Ok(aiden_json::json!({ "kind": kind }))
        }
        _ => Err(invalid()),
    }
}

/// `parseAidenRemoteBotIssue`.
pub fn parse_bot_issue(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot issue must be an object.");
    };
    assert_exact_keys(
        obj,
        &["id", "kind", "title", "body", "routineId", "actions", "createdAt", "resolved"],
        "Bot issue",
    )?;
    let id = bounded_text(obj.get("id"), "Bot issue id", 160, false)?;
    if !is_issue_id(&id) {
        return fail("Bot issue id is invalid.");
    }
    let kind = enum_member(obj.get("kind"), &BOT_ISSUE_KINDS, "Bot issue kind")?;
    let actions_raw = obj
        .get("actions")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= 2)
        .ok_or_else(|| ProtoError::new("Bot issue actions must list at most 2 entries."))?;
    let mut actions = Vec::with_capacity(actions_raw.len());
    for a in actions_raw {
        let parsed = parse_bot_issue_action(a)?;
        if kind != "access_needed" && parsed.get("kind").and_then(Value::as_str) == Some("dismiss_access") {
            return fail("Only access issues can offer Not now.");
        }
        actions.push(parsed);
    }
    let resolved = required_bool(obj.get("resolved"), "Bot issue resolved")?;
    if resolved && !actions.is_empty() {
        return fail("Bot issue resolved must not offer actions.");
    }
    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("kind", kind.into());
    out.insert("title", bounded_text(obj.get("title"), "Bot issue title", BOT_ISSUE_TITLE_MAX_CHARS, false)?.into());
    out.insert("body", bounded_text(obj.get("body"), "Bot issue body", BOT_ISSUE_BODY_MAX_CHARS, true)?.into());
    if has_own(obj, "routineId") {
        let rid = bounded_text(obj.get("routineId"), "Bot issue routineId", 160, false)?;
        if !is_issue_id(&rid) {
            return fail("Bot issue routineId is invalid.");
        }
        out.insert("routineId", rid.into());
    }
    out.insert("actions", Value::Array(actions));
    out.insert("createdAt", date_time_value(obj.get("createdAt"), "Bot issue createdAt")?.into());
    out.insert("resolved", resolved.into());
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotIssueList`.
pub fn parse_bot_issue_list(value: &Value) -> Result<Vec<Value>, ProtoError> {
    let Some(arr) = value.as_array() else {
        return fail("Bot issues must be an array.");
    };
    if arr.len() > BOT_ISSUE_MAX {
        return fail(format!("Bot issues must contain at most {BOT_ISSUE_MAX} items."));
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let parsed = parse_bot_issue(item)?;
        let id = parsed.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(id) {
            return fail("Bot issue ids must be unique.");
        }
        out.push(parsed);
    }
    Ok(out)
}

/// `parseAidenRemoteBotIssueActRequest`.
pub fn parse_bot_issue_act_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot issue act request must be an object.");
    };
    assert_exact_keys(obj, &["action"], "Bot issue act request")?;
    let action =
        parse_bot_issue_action(obj.get("action").ok_or_else(|| ProtoError::new("Bot issue action is invalid."))?)?;
    Ok(aiden_json::json!({ "action": action }))
}

/// `parseAidenRemoteBotIssueActReceipt`.
pub fn parse_bot_issue_act_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot issue act receipt must be an object.");
    };
    assert_exact_keys(obj, &["result"], "Bot issue act receipt")?;
    let result = enum_member(obj.get("result"), &["done", "not_open"], "Bot issue act result")?;
    Ok(aiden_json::json!({ "result": result }))
}

/// `parseAidenRemoteBotAccessRequest`.
pub fn parse_bot_access_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot access request must be an object.");
    };
    assert_exact_keys(
        obj,
        &["waitId", "target", "label", "place", "why", "choices", "approvalCount"],
        "Bot access request",
    )?;
    let invalid = || ProtoError::new("Bot access request is invalid.");
    let target = obj.get("target").and_then(Value::as_str);
    let choices = obj.get("choices").and_then(Value::as_array);
    let offers_always = choices.is_some_and(|choices| choices.iter().any(|c| c.as_str() == Some("always")));
    let approval_count = if has_own(obj, "approvalCount") {
        let count = parse_bot_approval_count(obj.get("approvalCount"))?;
        if target != Some("folder") || !offers_always {
            return fail("This folder cannot offer an approval count.");
        }
        Some(count)
    } else {
        None
    };
    for (key, max) in [("label", 120), ("why", 400), ("place", 512)] {
        if key == "place" && !has_own(obj, key) {
            continue;
        }
        let text = bounded_text(obj.get(key), &format!("Bot access {key}"), max, false)?;
        if aiden_shared::js::trim(&text).is_empty() || without_bot_handoff_controls(&text) != text {
            return fail(format!("Bot access {key} is invalid."));
        }
    }
    // `botPendingAccessRequestOf`: target-specific fields and the exact offered choice order.
    let words = |key: &str| obj.get(key).and_then(Value::as_str).map(|text| aiden_shared::js::trim(text).to_owned());
    let target = target.filter(|target| matches!(*target, "folder" | "whole_mac")).ok_or_else(invalid)?;
    let wait_id = obj.get("waitId").and_then(Value::as_str).filter(|id| is_wait_id(id)).ok_or_else(invalid)?;
    let (label, why) = (words("label").ok_or_else(invalid)?, words("why").ok_or_else(invalid)?);
    let place = words("place");
    if target == "whole_mac" && (place.is_some() || !matches!(label.as_str(), "your whole Mac" | "your whole computer"))
    {
        return Err(invalid());
    }
    // The card is read trimmed, but the place must start at the home or the root as sent.
    if obj.get("place").and_then(Value::as_str).is_some_and(|place| !place.starts_with("~/") && !place.starts_with('/'))
    {
        return Err(invalid());
    }
    let offered: &[&str] =
        if target == "folder" && offers_always { &["not_now", "always", "once"] } else { &["not_now", "once"] };
    if !choices.is_some_and(|choices| {
        choices.len() == offered.len()
            && choices.iter().zip(offered).all(|(sent, choice)| sent.as_str() == Some(choice))
    }) {
        return Err(invalid());
    }
    let mut out = Object::new();
    out.insert("waitId", wait_id.into());
    out.insert("target", target.into());
    out.insert("label", label.into());
    out.insert("why", why.into());
    out.insert("choices", Value::Array(offered.iter().map(|choice| Value::from(*choice)).collect()));
    if let Some(place) = place {
        out.insert("place", place.into());
    }
    if let Some(count) = approval_count {
        out.insert("approvalCount", Value::from(count as f64));
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotAccessAnswerRequest`.
pub fn parse_bot_access_answer_request(value: &Value) -> Result<&str, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot access answer must be an object.");
    };
    assert_exact_keys(obj, &["choice"], "Bot access answer")?;
    enum_member(obj.get("choice"), &["once", "always", "not_now"], "Bot access choice")
}

/// `parseAidenRemoteBotAccessAnswerReceipt`.
pub fn parse_bot_access_answer_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot access receipt must be an object.");
    };
    assert_exact_keys(obj, &["answered", "savedForFuture"], "Bot access receipt")?;
    if obj.get("answered").and_then(Value::as_bool) != Some(true) {
        return fail("Bot access receipt must be answered.");
    }
    if has_own(obj, "savedForFuture") && obj.get("savedForFuture").and_then(Value::as_bool) != Some(true) {
        return fail("Bot access receipt savedForFuture must be true when present.");
    }
    let mut out = Object::new();
    out.insert("answered", true.into());
    if obj.get("savedForFuture").and_then(Value::as_bool) == Some(true) {
        out.insert("savedForFuture", true.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotPlanId`.
pub fn parse_bot_plan_id(value: Option<&Value>) -> Result<String, ProtoError> {
    bounded_wait_id(value, "Bot plan id")
}

/// `parseAidenRemoteBotPlan`.
pub fn parse_bot_plan(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot plan must be an object.");
    };
    assert_exact_keys(obj, &["planId", "status", "title", "why", "steps", "items", "expiresAt", "from"], "Bot plan")?;
    let status =
        enum_member(obj.get("status"), &["pending", "active", "finished", "stopped", "expired"], "Bot plan status")?;
    let steps_raw = obj
        .get("steps")
        .and_then(Value::as_array)
        .filter(|a| (1..=10).contains(&a.len()))
        .ok_or_else(|| ProtoError::new("Bot plan lists are invalid."))?;
    let items_raw = obj
        .get("items")
        .and_then(Value::as_array)
        .filter(|a| (1..=8).contains(&a.len()))
        .ok_or_else(|| ProtoError::new("Bot plan lists are invalid."))?;
    let mut steps = Vec::with_capacity(steps_raw.len());
    for s in steps_raw {
        let Some(so) = s.as_object() else {
            return fail("Bot plan step is invalid.");
        };
        assert_exact_keys(so, &["text", "status"], "Bot plan step")?;
        let st = enum_member(so.get("status"), &["pending", "done", "skipped"], "Bot plan step status")?;
        let txt = plan_display_text(so.get("text"), 200)?;
        steps.push(aiden_json::json!({ "text": txt, "status": st }));
    }
    let mut items = Vec::with_capacity(items_raw.len());
    for it in items_raw {
        let Some(io) = it.as_object() else {
            return fail("Bot plan item is invalid.");
        };
        assert_exact_keys(io, &["line", "details", "used", "max"], "Bot plan item")?;
        let details_raw = io
            .get("details")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= 6)
            .ok_or_else(|| ProtoError::new("Bot plan details are invalid."))?;
        let mut details = Vec::with_capacity(details_raw.len());
        for d in details_raw {
            details.push(Value::from(plan_display_text(Some(d), 160)?));
        }
        let mut item_out = Object::new();
        item_out.insert("line", plan_display_text(io.get("line"), 120)?.into());
        item_out.insert("details", Value::Array(details));
        if has_own(io, "used") || has_own(io, "max") {
            let used = bounded_int(io.get("used"), "Bot plan counts", 0, 25)?;
            let max = bounded_int(io.get("max"), "Bot plan counts", 1, 25)?;
            if used > max {
                return fail("Bot plan counts are invalid.");
            }
            item_out.insert("used", Value::from(used as f64));
            item_out.insert("max", Value::from(max as f64));
        }
        items.push(Value::Object(item_out));
    }
    let mut out = Object::new();
    out.insert("planId", parse_bot_plan_id(obj.get("planId"))?.into());
    out.insert("status", status.into());
    out.insert("title", plan_display_text(obj.get("title"), 80)?.into());
    out.insert("why", plan_display_text(obj.get("why"), 300)?.into());
    out.insert("steps", Value::Array(steps));
    out.insert("items", Value::Array(items));
    if has_own(obj, "expiresAt") {
        out.insert("expiresAt", date_time_value(obj.get("expiresAt"), "Bot plan expiry")?.into());
    }
    if has_own(obj, "from") {
        out.insert("from", plan_display_text(obj.get("from"), 120)?.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotPlanRespondRequest`.
pub fn parse_bot_plan_respond_request(value: &Value) -> Result<&str, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot plan response must be an object.");
    };
    assert_exact_keys(obj, &["decision"], "Bot plan response")?;
    enum_member(obj.get("decision"), &["approve", "not_now", "stop"], "Bot plan decision")
}

/// `parseAidenRemoteBotPlanRespondReceipt`.
pub fn parse_bot_plan_respond_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot plan receipt must be an object.");
    };
    assert_exact_keys(obj, &["planId", "status"], "Bot plan receipt")?;
    let plan_id = parse_bot_plan_id(obj.get("planId"))?;
    let status =
        enum_member(obj.get("status"), &["active", "finished", "stopped", "expired"], "Bot plan receipt status")?;
    Ok(aiden_json::json!({ "planId": plan_id, "status": status }))
}

/// `parseAidenRemoteBotAllowedEntryId`.
pub fn parse_bot_allowed_entry_id(value: Option<&Value>) -> Result<String, ProtoError> {
    let id = bounded_text(value, "Bot allowed entry id", 80, false)?;
    if !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
        return fail("Bot allowed entry id is invalid.");
    }
    Ok(id)
}

/// `parseAidenRemoteBotAllowedCursor`.
pub fn parse_bot_allowed_cursor(value: Option<&Value>) -> Result<String, ProtoError> {
    let Some(Value::String(s)) = value else {
        return fail("Bot allowed cursor is invalid.");
    };
    if s.strip_prefix("cur_").is_none_or(|rest| {
        rest.len() != 43 || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    }) {
        return fail("Bot allowed cursor is invalid.");
    }
    Ok(s.as_str().to_owned())
}

/// `parseAidenRemoteBotAllowedList`.
pub fn parse_bot_allowed_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot allowed list must be an object.");
    };
    assert_exact_keys(obj, &["botId", "entries", "nextCursor"], "Bot allowed list")?;
    let entries_raw = obj
        .get("entries")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= BOT_ALLOWED_PAGE_SIZE)
        .ok_or_else(|| ProtoError::new("Bot allowed page is too large."))?;
    let mut entries = Vec::with_capacity(entries_raw.len());
    let mut seen = HashSet::new();
    for e in entries_raw {
        let Some(eo) = e.as_object() else {
            return fail("Bot allowed entry must be an object.");
        };
        assert_exact_keys(eo, &["id", "kind", "what", "addedAt", "uses", "lastUsedAt"], "Bot allowed entry")?;
        let id = parse_bot_allowed_entry_id(eo.get("id"))?;
        if !seen.insert(id.clone()) {
            return fail("Bot allowed entries must be unique.");
        }
        let what = plan_display_text(eo.get("what"), 200)?;
        let added_at = date_time_value(eo.get("addedAt"), "Bot allowed date")?;
        let mut row = Object::new();
        row.insert("id", id.into());
        row.insert("what", what.into());
        row.insert("addedAt", added_at.into());
        match eo.get("kind").and_then(Value::as_str) {
            Some("folder") => {
                if has_own(eo, "uses") || has_own(eo, "lastUsedAt") {
                    return fail("A folder has no use count.");
                }
                row.insert("kind", "folder".into());
            }
            Some("rule") => {
                let uses = bounded_int(eo.get("uses"), "Bot allowed usage", 0, MAX_SAFE_INTEGER as i64)?;
                if has_own(eo, "lastUsedAt") && uses == 0 {
                    return fail("An unused rule has no last used date.");
                }
                row.insert("kind", "rule".into());
                row.insert("uses", Value::from(uses as f64));
                if has_own(eo, "lastUsedAt") {
                    row.insert("lastUsedAt", date_time_value(eo.get("lastUsedAt"), "Bot last used date")?.into());
                }
            }
            _ => return fail("Bot allowed usage is invalid."),
        }
        entries.push(Value::Object(row));
    }
    let mut out = Object::new();
    out.insert("botId", bounded_bot_id(obj.get("botId"), "Bot allowed botId")?.into());
    out.insert("entries", Value::Array(entries));
    if has_own(obj, "nextCursor") {
        out.insert("nextCursor", parse_bot_allowed_cursor(obj.get("nextCursor"))?.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotSession`.
pub fn parse_bot_session(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session must be an object.");
    };
    assert_exact_keys(
        obj,
        &[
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
            "issues",
            "accessRequest",
            "plan",
        ],
        "Bot session",
    )?;
    if !has_own(obj, "question") {
        return fail("Bot session question is required.");
    }
    if !has_own(obj, "approval") {
        return fail("Bot session approval is required.");
    }
    let entries_raw =
        obj.get("entries").and_then(Value::as_array).filter(|a| a.len() <= BOT_SESSION_MAX_ENTRIES).ok_or_else(
            || ProtoError::new(format!("Bot session entries must contain at most {BOT_SESSION_MAX_ENTRIES} items.")),
        )?;
    let mut entries = Vec::with_capacity(entries_raw.len());
    let mut seen = HashSet::new();
    for entry in entries_raw {
        let parsed = parse_bot_session_entry(entry)?;
        let eid = parsed.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(eid) {
            return fail("Bot session entry ids must be unique.");
        }
        entries.push(parsed);
    }
    let mut out = Object::new();
    out.insert("botId", bounded_bot_id(obj.get("botId"), "Bot session botId")?.into());
    out.insert("epoch", bounded_epoch(obj.get("epoch"), "Bot session epoch")?.into());
    out.insert("seq", Value::from(bounded_int(obj.get("seq"), "Bot session seq", 0, MAX_SAFE_INTEGER as i64)? as f64));
    for (key, field) in &parse_bot_session_state_fields(obj, "Bot session")? {
        out.insert(key.clone(), field.clone());
    }
    if has_own(obj, "partial") {
        out.insert(
            "partial",
            bounded_text(obj.get("partial"), "Bot session partial", BOT_SESSION_MAX_TEXT_CHARS, true)?.into(),
        );
    }
    out.insert("entries", Value::Array(entries));
    out.insert("hasOlder", required_bool(obj.get("hasOlder"), "Bot session hasOlder")?.into());
    out.insert(
        "question",
        match obj.get("question").unwrap_or(&Value::Null) {
            Value::Null => Value::Null,
            v => parse_bot_question(v)?,
        },
    );
    out.insert(
        "approval",
        match obj.get("approval").unwrap_or(&Value::Null) {
            Value::Null => Value::Null,
            v => parse_bot_approval(v)?,
        },
    );
    if let Some(a) = obj.get("activity") {
        out.insert("activity", if a.is_null() { Value::Null } else { parse_bot_session_activity(a)? });
    }
    if let Some(q) = obj.get("queued") {
        out.insert("queued", Value::Array(parse_bot_queued_list(q)?));
    }
    if let Some(h) = obj.get("handoff") {
        out.insert("handoff", if h.is_null() { Value::Null } else { parse_bot_handoff(h)? });
    }
    if let Some(i) = obj.get("issues") {
        out.insert("issues", Value::Array(parse_bot_issue_list(i)?));
    }
    if let Some(p) = obj.get("plan") {
        out.insert("plan", if p.is_null() { Value::Null } else { parse_bot_plan(p)? });
    }
    if let Some(ar) = obj.get("accessRequest") {
        out.insert("accessRequest", if ar.is_null() { Value::Null } else { parse_bot_access_request(ar)? });
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotSessionEntriesPage`.
pub fn parse_bot_session_entries_page(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session page must be an object.");
    };
    assert_exact_keys(obj, &["botId", "epoch", "entries", "hasOlder"], "Bot session page")?;
    let entries_raw = obj
        .get("entries")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= BOT_SESSION_MAX_ENTRIES)
        .ok_or_else(|| {
            ProtoError::new(format!("Bot session page entries must contain at most {BOT_SESSION_MAX_ENTRIES} items."))
        })?;
    let mut entries = Vec::with_capacity(entries_raw.len());
    let mut seen = HashSet::new();
    for entry in entries_raw {
        let parsed = parse_bot_session_entry(entry)?;
        let eid = parsed.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(eid) {
            return fail("Bot session page entry ids must be unique.");
        }
        entries.push(parsed);
    }
    Ok(aiden_json::json!({
        "botId": bounded_bot_id(obj.get("botId"), "Bot session page botId")?,
        "epoch": bounded_epoch(obj.get("epoch"), "Bot session page epoch")?,
        "entries": entries,
        "hasOlder": required_bool(obj.get("hasOlder"), "Bot session page hasOlder")?,
    }))
}

/// `parseAidenRemoteBotQueuedWithdrawReceipt`.
pub fn parse_bot_queued_withdraw_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot queued withdraw receipt must be an object.");
    };
    assert_exact_keys(obj, &["submissionId", "outcome"], "Bot queued withdraw receipt")?;
    let submission_id = parse_bot_submission_id(obj.get("submissionId"))?;
    let outcome = enum_member(obj.get("outcome"), &BOT_QUEUED_WITHDRAW_OUTCOMES, "Bot queued withdraw outcome")?;
    Ok(aiden_json::json!({ "submissionId": submission_id, "outcome": outcome }))
}

/// `parseAidenRemoteBotSessionEvent`.
pub fn parse_bot_session_event(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session event must be an object.");
    };
    assert_exact_keys(obj, &["protocolVersion", "botId", "epoch", "seq", "type", "payload"], "Bot session event")?;
    if obj.get("protocolVersion").and_then(Value::as_f64) != Some(f64::from(PROTOCOL_VERSION)) {
        return fail("Bot session event protocolVersion must be 1.");
    }
    let bot_id = bounded_bot_id(obj.get("botId"), "Bot session event botId")?;
    let epoch = bounded_epoch(obj.get("epoch"), "Bot session event epoch")?;
    let seq = bounded_int(obj.get("seq"), "Bot session event seq", 0, MAX_SAFE_INTEGER as i64)?;
    let Some(payload) = obj.get("payload").and_then(Value::as_object) else {
        return fail("Bot session event payload must be an object.");
    };
    let ty = enum_member(obj.get("type"), &BOT_SESSION_EVENT_TYPES, "Bot session event type")?;
    let parsed_payload = match ty {
        "snapshot" => {
            assert_exact_keys(payload, &["session"], "Bot session snapshot event")?;
            let session =
                parse_bot_session(payload.get("session").ok_or_else(|| ProtoError::new("Bot session is required."))?)?;
            if session.get("botId").and_then(Value::as_str) != Some(bot_id.as_str())
                || session.get("epoch").and_then(Value::as_str) != Some(epoch.as_str())
                || session.get("seq").and_then(Value::as_f64) != Some(seq as f64)
            {
                return fail("Bot session snapshot event must match its session.");
            }
            aiden_json::json!({ "session": session })
        }
        "partial" => {
            assert_exact_keys(payload, &["text"], "Bot session partial event")?;
            let text = bounded_text(payload.get("text"), "Bot session partial", BOT_SESSION_MAX_TEXT_CHARS, true)?;
            aiden_json::json!({ "text": text })
        }
        "entry" => {
            assert_exact_keys(payload, &["entry"], "Bot session entry event")?;
            let entry = parse_bot_session_entry(
                payload.get("entry").ok_or_else(|| ProtoError::new("Bot session entry is required."))?,
            )?;
            aiden_json::json!({ "entry": entry })
        }
        "state" => parse_bot_session_state_view(&Value::Object(payload.clone()))?,
        "question" => {
            assert_exact_keys(payload, &["question"], "Bot session question event")?;
            let q = match payload.get("question").ok_or_else(|| ProtoError::new("Bot question is required."))? {
                Value::Null => Value::Null,
                v => parse_bot_question(v)?,
            };
            aiden_json::json!({ "question": q })
        }
        "approval" => {
            assert_exact_keys(payload, &["approval"], "Bot session approval event")?;
            let a = match payload.get("approval").ok_or_else(|| ProtoError::new("Bot approval is required."))? {
                Value::Null => Value::Null,
                v => parse_bot_approval(v)?,
            };
            aiden_json::json!({ "approval": a })
        }
        "activity" => {
            assert_exact_keys(payload, &["activity"], "Bot session activity event")?;
            let a = match payload
                .get("activity")
                .ok_or_else(|| ProtoError::new("Bot session activity event activity is required."))?
            {
                Value::Null => Value::Null,
                v => parse_bot_session_activity(v)?,
            };
            aiden_json::json!({ "activity": a })
        }
        "queued" => {
            assert_exact_keys(payload, &["queued"], "Bot session queued event")?;
            let q = parse_bot_queued_list(
                payload.get("queued").ok_or_else(|| ProtoError::new("Bot queued is required."))?,
            )?;
            aiden_json::json!({ "queued": q })
        }
        "plan" => {
            assert_exact_keys(payload, &["plan"], "Bot plan event")?;
            let p = match payload.get("plan").ok_or_else(|| ProtoError::new("Bot plan event plan is required."))? {
                Value::Null => Value::Null,
                v => parse_bot_plan(v)?,
            };
            aiden_json::json!({ "plan": p })
        }
        "access_request" => {
            assert_exact_keys(payload, &["accessRequest"], "Bot access request event")?;
            let ar = match payload
                .get("accessRequest")
                .ok_or_else(|| ProtoError::new("Bot access request event accessRequest is required."))?
            {
                Value::Null => Value::Null,
                v => parse_bot_access_request(v)?,
            };
            aiden_json::json!({ "accessRequest": ar })
        }
        "handoff" => {
            assert_exact_keys(payload, &["handoff"], "Bot session handoff event")?;
            let h = match payload
                .get("handoff")
                .ok_or_else(|| ProtoError::new("Bot session handoff event handoff is required."))?
            {
                Value::Null => Value::Null,
                v => parse_bot_handoff(v)?,
            };
            aiden_json::json!({ "handoff": h })
        }
        "issues" => {
            assert_exact_keys(payload, &["issues"], "Bot session issues event")?;
            let i =
                parse_bot_issue_list(payload.get("issues").ok_or_else(|| ProtoError::new("Bot issues is required."))?)?;
            aiden_json::json!({ "issues": i })
        }
        "closed" => {
            assert_exact_keys(payload, &[], "Bot session closed event")?;
            Value::Object(Object::new())
        }
        _ => return fail("Bot session event type is invalid."),
    };
    Ok(aiden_json::json!({
        "protocolVersion": f64::from(PROTOCOL_VERSION),
        "botId": bot_id,
        "epoch": epoch,
        "seq": seq as f64,
        "type": ty,
        "payload": parsed_payload,
    }))
}

/// `parseAidenRemoteBotMessageRequest`.
pub fn parse_bot_message_request(
    value: &Value,
    allow_when_busy: bool,
    allow_attachments: bool,
) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot message request must be an object.");
    };
    let mut allowed = vec!["text"];
    if allow_when_busy {
        allowed.push("whenBusy");
    }
    if allow_attachments {
        allowed.push("attachmentIds");
    }
    assert_exact_keys(obj, &allowed, "Bot message request")?;
    let attachment_ids = if has_own(obj, "attachmentIds") {
        let Some(arr) = obj.get("attachmentIds").and_then(Value::as_array) else {
            return fail(format!("Bot message attachmentIds must list 1–{BOT_MESSAGE_MAX_ATTACHMENTS} references."));
        };
        if arr.is_empty() || arr.len() > BOT_MESSAGE_MAX_ATTACHMENTS {
            return fail(format!("Bot message attachmentIds must list 1–{BOT_MESSAGE_MAX_ATTACHMENTS} references."));
        }
        let mut seen = HashSet::new();
        let mut ids = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(s) = item.as_str() else {
                return fail("Bot message attachmentIds are invalid.");
            };
            if !is_attachment_id(s) || !seen.insert(s.to_owned()) {
                return fail("Bot message attachmentIds are invalid.");
            }
            ids.push(Value::from(s));
        }
        Some(ids)
    } else {
        None
    };
    let text = bounded_text(obj.get("text"), "Bot message text", BOT_MESSAGE_MAX_CHARS, attachment_ids.is_some())?;
    if attachment_ids.is_none() && aiden_shared::js::trim(&text).is_empty() {
        return fail("Bot message text must not be blank.");
    }
    let mut out = Object::new();
    out.insert("text", text.into());
    if has_own(obj, "whenBusy") {
        out.insert("whenBusy", enum_member(obj.get("whenBusy"), &BOT_WHEN_BUSY_MODES, "Bot message whenBusy")?.into());
    }
    if let Some(ids) = attachment_ids {
        out.insert("attachmentIds", Value::Array(ids));
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotMemory`.
pub fn parse_bot_memory(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot memory must be an object.");
    };
    assert_exact_keys(obj, &["botId", "revision", "readable", "memory", "user", "updatedAt"], "Bot memory")?;
    if !has_own(obj, "updatedAt") {
        return fail("Bot memory updatedAt is required.");
    }
    let revision = bounded_text(obj.get("revision"), "Bot memory revision", 64, false)?;
    if !is_hex16(&revision) {
        return fail("Bot memory revision is invalid.");
    }
    let parse_store = |val: Option<&Value>, label: &str| -> Result<Value, ProtoError> {
        let Some(so) = val.and_then(Value::as_object) else {
            return fail(format!("{label} must be an object."));
        };
        assert_exact_keys(so, &["entries", "usedChars", "limitChars", "overBudget"], label)?;
        let arr = so
            .get("entries")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= BOT_MEMORY_STORE_MAX_ENTRIES)
            .ok_or_else(|| {
                ProtoError::new(format!("{label} entries must contain at most {BOT_MEMORY_STORE_MAX_ENTRIES} items."))
            })?;
        let mut entries = Vec::with_capacity(arr.len());
        let mut seen = HashSet::new();
        for item in arr {
            let Some(io) = item.as_object() else {
                return fail(format!("{label} entry must be an object."));
            };
            assert_exact_keys(io, &["id", "text"], &format!("{label} entry"))?;
            let id = bounded_text(io.get("id"), &format!("{label} entry id"), 16, false)?;
            if !is_hex16(&id) {
                return fail(format!("{label} entry id is invalid."));
            }
            if !seen.insert(id.clone()) {
                return fail(format!("{label} entry ids must be unique."));
            }
            let text = bounded_text(io.get("text"), &format!("{label} entry text"), BOT_MEMORY_ENTRY_MAX_CHARS, false)?;
            entries.push(aiden_json::json!({ "id": id, "text": text }));
        }
        Ok(aiden_json::json!({
            "entries": entries,
            "usedChars": bounded_int(so.get("usedChars"), &format!("{label} usedChars"), 0, 1_000_000)? as f64,
            "limitChars": bounded_int(so.get("limitChars"), &format!("{label} limitChars"), 1, 1_000_000)? as f64,
            "overBudget": required_bool(so.get("overBudget"), &format!("{label} overBudget"))?,
        }))
    };
    let updated_at = match obj.get("updatedAt").unwrap_or(&Value::Null) {
        Value::Null => Value::Null,
        v => date_time_value(Some(v), "Bot memory updatedAt")?.into(),
    };
    Ok(aiden_json::json!({
        "botId": bounded_bot_id(obj.get("botId"), "Bot memory botId")?,
        "revision": revision,
        "readable": required_bool(obj.get("readable"), "Bot memory readable")?,
        "memory": parse_store(obj.get("memory"), "Bot memory notes")?,
        "user": parse_store(obj.get("user"), "Bot memory about the person")?,
        "updatedAt": updated_at,
    }))
}

/// `parseAidenRemoteBotMemoryEditRequest`.
pub fn parse_bot_memory_edit_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot memory edit request must be an object.");
    };
    assert_exact_keys(obj, &["edit"], "Bot memory edit request")?;
    let Some(edit) = obj.get("edit").and_then(Value::as_object) else {
        return fail("Bot memory edit must be an object.");
    };
    match edit.get("kind").and_then(Value::as_str) {
        Some("replace") => {
            assert_exact_keys(edit, &["kind", "target", "entryId", "text"], "Bot memory replace")?;
            let target = enum_member(edit.get("target"), &["memory", "user"], "Bot memory replace target")?;
            let entry_id = bounded_text(edit.get("entryId"), "Bot memory replace entryId", 16, false)?;
            if !is_hex16(&entry_id) {
                return fail("Bot memory replace entryId is invalid.");
            }
            let text = bounded_text(edit.get("text"), "Bot memory replace text", BOT_MEMORY_ENTRY_MAX_CHARS, false)?;
            Ok(
                aiden_json::json!({ "edit": { "kind": "replace", "target": target, "entryId": entry_id, "text": text } }),
            )
        }
        Some("remove") => {
            assert_exact_keys(edit, &["kind", "target", "entryId"], "Bot memory remove")?;
            let target = enum_member(edit.get("target"), &["memory", "user"], "Bot memory remove target")?;
            let entry_id = bounded_text(edit.get("entryId"), "Bot memory remove entryId", 16, false)?;
            if !is_hex16(&entry_id) {
                return fail("Bot memory remove entryId is invalid.");
            }
            Ok(aiden_json::json!({ "edit": { "kind": "remove", "target": target, "entryId": entry_id } }))
        }
        Some("clear") => {
            assert_exact_keys(edit, &["kind"], "Bot memory clear")?;
            Ok(aiden_json::json!({ "edit": { "kind": "clear" } }))
        }
        _ => fail("Bot memory edit kind is invalid."),
    }
}

/// `parseAidenRemoteBotRoutineProposalRespondRequest`.
pub fn parse_bot_routine_proposal_respond_request(value: &Value) -> Result<&str, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine proposal response must be an object.");
    };
    assert_exact_keys(obj, &["decision"], "Bot routine proposal response")?;
    enum_member(obj.get("decision"), &["accept", "dismiss"], "Bot routine proposal decision")
}

/// `parseAidenRemoteBotMemoryEditResponse`.
pub fn parse_bot_memory_edit_response(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot memory edit response must be an object.");
    };
    assert_exact_keys(obj, &["ok", "view"], "Bot memory edit response")?;
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        return fail("Bot memory edit response must be ok.");
    }
    Ok(aiden_json::json!({ "ok": true, "view": parse_bot_memory(obj.get("view").unwrap_or(&Value::Null))? }))
}

/// `parseAidenRemoteBotRoutineProposalRespondResult`.
pub fn parse_bot_routine_proposal_respond_result(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine proposal result must be an object.");
    };
    assert_exact_keys(obj, &["status", "routineId"], "Bot routine proposal result")?;
    let status = enum_member(obj.get("status"), &["accepted", "dismissed"], "Bot routine proposal result status")?;
    if has_own(obj, "routineId") != (status == "accepted") {
        return fail("An accepted routine proposal, and only one, names its routine.");
    }
    let mut out = Object::new();
    out.insert("status", status.into());
    if has_own(obj, "routineId") {
        out.insert(
            "routineId",
            bounded_text(obj.get("routineId"), "Bot routine proposal routineId", 160, false)?.into(),
        );
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotRoutineSuggestionList`.
pub fn parse_bot_routine_suggestion_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine suggestions must be an object.");
    };
    assert_exact_keys(obj, &["suggestions"], "Bot routine suggestions")?;
    let rows = obj
        .get("suggestions")
        .and_then(Value::as_array)
        .filter(|rows| rows.len() <= 8)
        .ok_or_else(|| ProtoError::new("Bot routine suggestions must contain at most 8 items."))?;
    let rows = rows
        .iter()
        .map(|row| {
            let Some(row) = row.as_object() else {
                return fail("Bot routine suggestion must be an object.");
            };
            assert_exact_keys(row, &["id", "name", "prompt", "schedule", "label"], "Bot routine suggestion")?;
            Ok(aiden_json::json!({
                "id": enum_member(row.get("id"), &["daily-check-in"], "Bot routine suggestion id")?,
                "name": bounded_text(row.get("name"), "Bot routine suggestion name", 120, false)?,
                "prompt": bounded_text(row.get("prompt"), "Bot routine suggestion prompt", 32_000, false)?,
                "schedule": parse_bot_routine_schedule(row.get("schedule").unwrap_or(&Value::Null))?,
                "label": bounded_text(row.get("label"), "Bot routine suggestion label", 120, false)?,
            }))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(aiden_json::json!({ "suggestions": rows }))
}

fn parse_question_answer(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Question answer must be an object.");
    };
    let Some(index) = aiden_shared::js::safe_integer(obj.get("questionIndex")).filter(|index| *index >= 0.0) else {
        return fail("Question answer questionIndex must be a non-negative integer.");
    };
    let mut out = Object::new();
    out.insert("questionIndex", aiden_json::json!(index));
    match obj.get("kind").and_then(Value::as_str) {
        Some(kind @ ("option" | "custom")) => {
            assert_exact_keys(obj, &["questionIndex", "kind", "answer"], "Question answer")?;
            let max = if kind == "custom" { ASK_USER_MAX_CUSTOM_ANSWER_LENGTH } else { ASK_USER_MAX_LABEL_LENGTH };
            out.insert("kind", kind.into());
            out.insert("answer", bounded_text(obj.get("answer"), "Question answer text", max, false)?.into());
        }
        Some("multi") => {
            assert_exact_keys(obj, &["questionIndex", "kind", "selected"], "Question answer")?;
            let selected = obj
                .get("selected")
                .and_then(Value::as_array)
                .filter(|selected| (1..=ASK_USER_MAX_OPTIONS).contains(&selected.len()))
                .filter(|selected| selected.iter().enumerate().all(|(i, entry)| !selected[..i].contains(entry)));
            let Some(selected) = selected else {
                return fail("Question answer selected must list unique options.");
            };
            let selected = selected
                .iter()
                .map(|entry| {
                    bounded_text(Some(entry), "Question answer selected option", ASK_USER_MAX_LABEL_LENGTH, false)
                        .map(Value::from)
                })
                .collect::<Result<Vec<_>, _>>()?;
            out.insert("kind", "multi".into());
            out.insert("selected", Value::Array(selected));
        }
        _ => return fail("Question answer kind is invalid."),
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotQuestionAnswerRequest` (`parseAidenRemoteQuestionRespondRequest`): the
/// shape only. The answers are checked against the waiting questions by the host.
pub fn parse_bot_question_answer_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Question respond request must be an object.");
    };
    assert_exact_keys(obj, &["cancelled", "answers"], "Question respond request")?;
    let Some(cancelled) = obj.get("cancelled").and_then(Value::as_bool) else {
        return fail("Question respond request cancelled must be boolean.");
    };
    let Some(answers) =
        obj.get("answers").and_then(Value::as_array).filter(|answers| answers.len() <= ASK_USER_MAX_QUESTIONS)
    else {
        return fail("Question respond request answers are invalid.");
    };
    let answers = answers.iter().map(parse_question_answer).collect::<Result<Vec<_>, _>>()?;
    Ok(aiden_json::json!({ "cancelled": cancelled, "answers": answers }))
}

/// `parseAidenRemoteBotQuestionAnswerReceipt`.
pub fn parse_bot_question_answer_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot question answer receipt must be an object.");
    };
    assert_exact_keys(obj, &["waitId"], "Bot question answer receipt")?;
    Ok(aiden_json::json!({ "waitId": bounded_wait_id(obj.get("waitId"), "Bot question answer receipt waitId")? }))
}

/// `parseAidenRemoteBotHandoffWaitId`: a wait id in a hand-off, question or access route.
pub fn parse_bot_handoff_wait_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    bounded_wait_id(value, label)
}

/// `parseAidenRemoteBotMessageReceipt`.
pub fn parse_bot_message_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot message receipt must be an object.");
    };
    assert_exact_keys(obj, &["submissionId", "deduped", "state", "interrupted", "blocked"], "Bot message receipt")?;
    let mut out = Object::new();
    out.insert("submissionId", bounded_text(obj.get("submissionId"), "Bot message submissionId", 64, false)?.into());
    out.insert("deduped", required_bool(obj.get("deduped"), "Bot message deduped")?.into());
    for (key, field) in &parse_bot_session_state_fields(obj, "Bot message receipt")? {
        out.insert(key.clone(), field.clone());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotRoutineNotificationList` — strict, verbatim port of
/// `main/services/aiden-remote-protocol.ts:7396` (per `Review-H1-bot-core.md` line 108).
pub fn parse_bot_routine_notification_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine notifications must be an object.");
    };
    assert_exact_keys(obj, &["notifications", "now"], "Bot routine notifications")?;
    let Some(arr) = obj.get("notifications").and_then(Value::as_array) else {
        return fail(format!("Bot routine notifications must contain at most {BOT_ROUTINE_NOTIFICATIONS_MAX} items."));
    };
    if arr.len() > BOT_ROUTINE_NOTIFICATIONS_MAX {
        return fail(format!("Bot routine notifications must contain at most {BOT_ROUTINE_NOTIFICATIONS_MAX} items."));
    }
    let mut notifications = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let Some(no) = item.as_object() else {
            return fail("Bot routine notification must be an object.");
        };
        assert_exact_keys(
            no,
            &["id", "kind", "botId", "botName", "routineId", "routineName", "status", "finishedAt", "preview"],
            "Bot routine notification",
        )?;
        let has_kind = has_own(no, "kind");
        let kind = if has_kind {
            enum_member(no.get("kind"), &BOT_ROUTINE_NOTIFICATION_KINDS, "Bot notification kind")?
        } else {
            "routine"
        };
        if matches!(kind, "issue" | "peer" | "message") {
            if has_own(no, "routineId") || has_own(no, "status") {
                return fail("Bot issue, peer and message notifications must not carry routineId or status.");
            }
        } else if !has_own(no, "routineId") || !has_own(no, "status") {
            return fail("Bot routine notification must carry routineId and status.");
        }
        let id = bounded_text(no.get("id"), "Bot routine notification id", 160, false)?;
        if !seen.insert(id.clone()) {
            return fail("Bot routine notification ids must be unique.");
        }
        let mut row = Object::new();
        row.insert("id", id.into());
        if has_kind {
            row.insert("kind", kind.into());
        }
        row.insert("botId", bounded_bot_id(no.get("botId"), "Bot routine notification botId")?.into());
        row.insert("botName", bounded_text(no.get("botName"), "Bot routine notification botName", 80, false)?.into());
        if has_own(no, "routineId") {
            row.insert(
                "routineId",
                bounded_text(no.get("routineId"), "Bot routine notification routineId", 160, false)?.into(),
            );
        }
        row.insert(
            "routineName",
            bounded_text(no.get("routineName"), "Bot routine notification routineName", 120, false)?.into(),
        );
        if has_own(no, "status") {
            row.insert(
                "status",
                enum_member(no.get("status"), &["succeeded", "failed"], "Bot routine notification status")?.into(),
            );
        }
        row.insert("finishedAt", date_time_value(no.get("finishedAt"), "Bot routine notification finishedAt")?.into());
        row.insert(
            "preview",
            bounded_text(
                no.get("preview"),
                "Bot routine notification preview",
                BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS,
                false,
            )?
            .into(),
        );
        notifications.push(Value::Object(row));
    }
    let now = date_time_value(obj.get("now"), "Bot routine notifications now")?;
    Ok(aiden_json::json!({ "notifications": notifications, "now": now }))
}
