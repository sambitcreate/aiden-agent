//! Port of `main/services/peer-operation.ts` and `main/services/peer-response.ts`: closed
//! peer-operation request builder, raw image upload conversion, query encoding, and lazy OpenAPI
//! JSON-schema response validation.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock, PoisonError};

use aiden_json::{Object, Value, json};
use aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES;
use base64::Engine as _;

use crate::pairing::{peer_record, peer_text};
use crate::transport::{MAX_PEER_BINARY_BYTES, MAX_PEER_UPLOAD_BYTES, PeerRawBody, PeerRequest};
use crate::types::host_identifier;

/// Max fork summary instruction chars (`MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS`).
const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;
/// Max Bot handoff answer note chars (`BOT_HANDOFF_NOTE_MAX_CHARS`).
const BOT_HANDOFF_NOTE_MAX_CHARS: usize = 4_000;
/// Max encoded attachment name length (`AIDEN_REMOTE_MAX_ENCODED_ATTACHMENT_NAME`).
const MAX_ENCODED_ATTACHMENT_NAME: usize = 512;

/// Operations whose answer is bounded image bytes, not JSON.
pub const PEER_BINARY_OPERATIONS: &[&str] = &["attachmentContent", "botSessionImage", "botAvatar"];
/// Run-control operations reconciled from the host feed's run state.
pub const PEER_RUN_OPERATIONS: &[&str] = &["runCancel", "runRespondApproval", "runRespondQuestion", "runInputs"];
/// Chat-scoped mutations reconciled with `GET /chats/{chatId}`.
pub const PEER_CHAT_MUTATIONS: &[&str] = &[
    "send",
    "renameChat",
    "deleteChat",
    "markRead",
    "interruptAgent",
    "forkSummaryRetry",
    "forkSummarySkip",
    "forkSummaryCancel",
];
/// Bot session mutations reconciled with `GET /bots/{botId}/session`.
pub const PEER_BOT_SESSION_MUTATIONS: &[&str] = &[
    "botSend",
    "botResume",
    "botDismiss",
    "botStop",
    "botAnswerQuestion",
    "botAnswerHandoff",
    "botPause",
    "botUnpause",
    "botRespondPlan",
    "botAnswerAccessRequest",
    "botRespondRoutineProposal",
    "botWithdrawQueued",
];

fn is_public_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_attachment_id(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_staged_attachment_id(value: &str) -> bool {
    value.len() == 47
        && value.starts_with("att_")
        && value[4..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_bot_wait_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_bot_routine_proposal_id(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, &c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn is_bot_submission_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn bot_handoff_answer_body(value: Option<&Value>) -> Result<Value, String> {
    let body = value
        .ok_or_else(|| "Bot hand-off answer must be an object.".to_owned())
        .and_then(|v| peer_record(v).map_err(|_| "Bot hand-off answer must be an object.".to_owned()))?;
    if body.keys().any(|k| !matches!(k.as_str(), "outcome" | "note")) {
        return Err("Bot hand-off answer has unexpected fields.".to_owned());
    }
    let outcome = body
        .get("outcome")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "done" | "skipped"))
        .ok_or_else(|| "Bot hand-off answer outcome is invalid.".to_owned())?;
    let mut out = Object::new();
    out.insert("outcome", outcome.into());
    if let Some(note_val) = body.get("note") {
        let note = note_val.as_str().ok_or_else(|| "Bot hand-off answer note is invalid.".to_owned())?;
        if note.trim().is_empty() || note.chars().count() > BOT_HANDOFF_NOTE_MAX_CHARS || note.contains('\0') {
            return Err("Bot hand-off answer note must not be blank.".to_owned());
        }
        out.insert("note", note.into());
    }
    Ok(Value::Object(out))
}

fn bot_plan_respond_body(value: Option<&Value>) -> Result<Value, String> {
    let body = value
        .ok_or_else(|| "Bot plan response must be an object.".to_owned())
        .and_then(|v| peer_record(v).map_err(|_| "Bot plan response must be an object.".to_owned()))?;
    if body.keys().any(|k| k != "decision") {
        return Err("Bot plan response has unexpected fields.".to_owned());
    }
    let decision = body
        .get("decision")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "approve" | "not_now" | "stop"))
        .ok_or_else(|| "Bot plan decision is invalid.".to_owned())?;
    Ok(json!({ "decision": decision }))
}

fn bot_access_answer_body(value: Option<&Value>) -> Result<Value, String> {
    let body = value
        .ok_or_else(|| "Bot access answer must be an object.".to_owned())
        .and_then(|v| peer_record(v).map_err(|_| "Bot access answer must be an object.".to_owned()))?;
    if body.keys().any(|k| k != "choice") {
        return Err("Bot access answer has unexpected fields.".to_owned());
    }
    let choice = body
        .get("choice")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "once" | "always" | "not_now"))
        .ok_or_else(|| "Bot access choice is invalid.".to_owned())?;
    Ok(json!({ "choice": choice }))
}

fn bot_routine_proposal_respond_body(value: Option<&Value>) -> Result<Value, String> {
    let body = value
        .ok_or_else(|| "Bot routine proposal response must be an object.".to_owned())
        .and_then(|v| peer_record(v).map_err(|_| "Bot routine proposal response must be an object.".to_owned()))?;
    if body.keys().any(|k| k != "decision") {
        return Err("Bot routine proposal response has unexpected fields.".to_owned());
    }
    let decision = body
        .get("decision")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "accept" | "dismiss"))
        .ok_or_else(|| "Bot routine proposal decision is invalid.".to_owned())?;
    Ok(json!({ "decision": decision }))
}

fn is_context_model_id(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'.' | b'_' | b'~' | b':' | b'@' | b'/' | b'!' | b'$' | b'(' | b')' | b'*' | b',' | b';' | b'-'
                )
        })
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        let unescaped = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if unescaped {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ignored = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Encodes an attachment name for `Aiden-Attachment-Name` (`encodeAidenRemoteAttachmentName`).
pub fn encode_attachment_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        let unescaped = byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-');
        if unescaped {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ignored = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Encodes a query value matching TS `hostQueryValue`.
pub fn host_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b' ' => out.push('+'),
            b'\'' => out.push_str("%27"),
            b if b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'-' | b'_'
                        | b'.'
                        | b'!'
                        | b'~'
                        | b'*'
                        | b'('
                        | b')'
                        | b':'
                        | b'@'
                        | b'/'
                        | b'$'
                        | b','
                        | b';'
                        | b'='
                ) =>
            {
                out.push(b as char);
            }
            b => {
                use std::fmt::Write as _;
                let _ignored = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn build_query(entries: &[(&str, Option<String>)]) -> String {
    let parts: Vec<String> =
        entries.iter().filter_map(|(k, v)| v.as_ref().map(|val| format!("{k}={}", host_query_value(val)))).collect();
    if parts.is_empty() { String::new() } else { format!("?{}", parts.join("&")) }
}

fn fork_body(value: Option<&Value>) -> Result<Value, String> {
    let body = value.ok_or_else(|| "Invalid peer fork request.".to_owned()).and_then(peer_record)?;
    if body.keys().any(|k| !matches!(k.as_str(), "messageId" | "position" | "summary")) {
        return Err("Invalid peer fork request.".to_owned());
    }
    let message_id = body
        .get("messageId")
        .and_then(Value::as_str)
        .filter(|s| is_public_id(s))
        .ok_or_else(|| "Invalid peer fork request.".to_owned())?;
    let position = body
        .get("position")
        .and_then(Value::as_str)
        .filter(|p| matches!(*p, "after" | "before"))
        .ok_or_else(|| "Invalid peer fork request.".to_owned())?;
    let mut out = Object::new();
    out.insert("messageId", message_id.into());
    out.insert("position", position.into());
    if let Some(summary_val) = body.get("summary") {
        let summary = peer_record(summary_val).map_err(|_| "Invalid peer fork request.".to_owned())?;
        if summary.keys().any(|k| k != "focus") {
            return Err("Invalid peer fork request.".to_owned());
        }
        let mut s_out = Object::new();
        if let Some(focus_val) = summary.get("focus") {
            let focus = focus_val.as_str().ok_or_else(|| "Invalid peer fork request.".to_owned())?;
            if focus.trim().is_empty() || focus.chars().count() > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS {
                return Err("Invalid peer fork request.".to_owned());
            }
            s_out.insert("focus", focus.into());
        }
        out.insert("summary", Value::Object(s_out));
    }
    Ok(Value::Object(out))
}

fn require_optional_empty_body(value: Option<&Value>, err: &str) -> Result<Value, String> {
    if let Some(v) = value {
        let obj = v.as_object().ok_or_else(|| err.to_owned())?;
        if !obj.is_empty() {
            return Err(err.to_owned());
        }
    }
    Ok(json!({}))
}

fn token_field(value: Option<&Value>, min: usize) -> Result<String, String> {
    let text = peer_text(value, 128)?;
    if text.len() < min || !text.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("Invalid peer operation token.".to_owned());
    }
    Ok(text)
}

/// Converts a closed peer operation descriptor into a [`PeerRequest`] (`peerOperationRequest`).
pub fn peer_operation_request(value: &Value) -> Result<PeerRequest, String> {
    let input = peer_record(value)?;
    for key in input.keys() {
        if !matches!(
            key.as_str(),
            "operation"
                | "resourceId"
                | "itemId"
                | "workspaceId"
                | "filePath"
                | "cursor"
                | "before"
                | "limit"
                | "query"
                | "botId"
                | "turnId"
                | "providerId"
                | "modelId"
                | "body"
                | "idempotencyKey"
                | "revision"
        ) {
            return Err("Unknown peer operation field.".to_owned());
        }
    }
    let op = peer_text(input.get("operation"), 40)?;
    let id = || -> Result<String, String> {
        let raw = input.get("resourceId").and_then(Value::as_str).unwrap_or_default();
        Ok(encode_uri_component(&host_identifier(raw)?))
    };
    let pattern = |key: &str, check: fn(&str) -> bool| -> Result<String, String> {
        let raw = input
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| check(s))
            .ok_or_else(|| "Invalid peer operation identifier.".to_owned())?;
        Ok(encode_uri_component(raw))
    };
    let raw_pattern = |key: &str, check: fn(&str) -> bool| -> Result<String, String> {
        let raw = input
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| check(s))
            .ok_or_else(|| "Invalid peer operation identifier.".to_owned())?;
        Ok(raw.to_owned())
    };
    let cursor = || -> Result<String, String> { Ok(encode_uri_component(&peer_text(input.get("cursor"), 512)?)) };
    let limit = |max: u64| -> Result<Option<String>, String> {
        match input.get("limit") {
            None => Ok(None),
            Some(v) => {
                let n = v.as_f64().ok_or_else(|| "Invalid peer operation limit.".to_owned())?;
                if !n.is_finite() || n.fract() != 0.0 || n < 1.0 || n > max as f64 {
                    return Err("Invalid peer operation limit.".to_owned());
                }
                Ok(Some((n as u64).to_string()))
            }
        }
    };

    let mut method = "GET";
    let mut needs_key = false;
    let mut needs_revision = false;
    let mut max_body_bytes: Option<usize> = None;
    let mut body = input.get("body").cloned();
    let mut timeout_ms: Option<u64> = None;

    let path = match op.as_str() {
        "server" => "/server".to_owned(),
        "summaries" => {
            if input.get("cursor").is_some() {
                format!("/chat-summaries?cursor={}", cursor()?)
            } else {
                "/chat-summaries".to_owned()
            }
        }
        "workspaces" => "/workspaces".to_owned(),
        "models" => "/models".to_owned(),
        "chat" => format!("/chats/{}", id()?),
        "roots" => "/workspace-browser/roots".to_owned(),
        "children" => {
            let loc = id()?;
            if input.get("cursor").is_some() {
                format!("/workspace-browser/children?location={loc}&cursor={}", cursor()?)
            } else {
                format!("/workspace-browser/children?location={loc}")
            }
        }
        "stream" => format!("/streams/{}", id()?),
        "approval" => format!("/streams/{}/approval", id()?),
        "files" => format!("/workspaces/{}/files", id()?),
        "file" => {
            let ws_raw = input.get("workspaceId").and_then(Value::as_str).unwrap_or_default();
            let ws = encode_uri_component(&host_identifier(ws_raw)?);
            format!("/workspaces/{ws}/files/{}", id()?)
        }
        // Revision 77. An older host answers 404 `not_found`; its files are listed instead.
        "fileByPath" => {
            let workspace = input.get("workspaceId").and_then(Value::as_str).unwrap_or_default();
            let workspace = encode_uri_component(&host_identifier(workspace)?);
            let path = encode_uri_component(&peer_text(input.get("filePath"), 1_024)?);
            format!("/workspaces/{workspace}/files/by-path?path={path}")
        }
        "git" => format!("/workspaces/{}/git/review", id()?),
        "messagesWindow" => {
            let before = match input.get("before") {
                None => None,
                Some(_) => Some(raw_pattern("before", is_public_id)?),
            };
            let lim = limit(200)?;
            format!("/chats/{}/messages{}", id()?, build_query(&[("before", before), ("limit", lim)]))
        }
        "attachmentContent" => {
            format!("/chats/{}/attachments/{}/content", id()?, pattern("itemId", is_attachment_id)?)
        }
        "skills" => format!("/chats/{}/skills", id()?),
        "contextPressure" => {
            let has_p = input.get("providerId").is_some();
            let has_m = input.get("modelId").is_some();
            if has_p != has_m {
                return Err("Invalid peer context model.".to_owned());
            }
            let mut p = format!("/chats/{}/context", id()?);
            if has_p {
                let provider = input
                    .get("providerId")
                    .and_then(Value::as_str)
                    .filter(|s| is_context_model_id(s))
                    .ok_or_else(|| "Invalid peer context model.".to_owned())?;
                let model = input
                    .get("modelId")
                    .and_then(Value::as_str)
                    .filter(|s| is_context_model_id(s))
                    .ok_or_else(|| "Invalid peer context model.".to_owned())?;
                p.push_str(&format!("?providerId={provider}&modelId={model}"));
            }
            p
        }
        "tasks" => format!("/chats/{}/tasks", id()?),
        "agents" => {
            let turn_id = match input.get("turnId") {
                None => None,
                Some(_) => Some(raw_pattern("turnId", is_public_id)?),
            };
            format!("/chats/{}/agents{}", id()?, build_query(&[("turnId", turn_id)]))
        }
        "streamQuestion" => format!("/streams/{}/question", id()?),
        "bots" => "/bots".to_owned(),
        "bot" => format!("/bots/{}", id()?),
        "botConversations" => {
            let cur = match input.get("cursor") {
                None => None,
                Some(v) => Some(peer_text(Some(v), 128)?),
            };
            let q = match input.get("query") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or_else(|| "Invalid peer operation query.".to_owned())?;
                    if s.len() > 200 {
                        return Err("Invalid peer operation query.".to_owned());
                    }
                    Some(s.to_owned())
                }
            };
            let bot = match input.get("botId") {
                None => None,
                Some(v) => Some(host_identifier(v.as_str().unwrap_or_default())?),
            };
            let lim = limit(50)?;
            format!(
                "/bot-conversations{}",
                build_query(&[("cursor", cur), ("query", q), ("botId", bot), ("limit", lim)])
            )
        }
        "botCapabilities" => {
            let bot = match input.get("botId") {
                None => None,
                Some(v) => Some(host_identifier(v.as_str().unwrap_or_default())?),
            };
            format!("/bot-capabilities{}", build_query(&[("botId", bot)]))
        }
        "botSession" => format!("/bots/{}/session", id()?),
        "botSessionImage" => format!("/bots/{}/session/images/{}", id()?, pattern("itemId", is_public_id)?),
        "botAvatar" => format!("/bots/{}/avatar/{}", id()?, pattern("itemId", is_public_id)?),
        "botSessionEntries" => {
            let before = raw_pattern("before", is_public_id)?;
            let lim = limit(100)?;
            format!("/bots/{}/session/entries{}", id()?, build_query(&[("before", Some(before)), ("limit", lim)]))
        }
        "createChat" => {
            method = "POST";
            needs_key = true;
            "/chats".to_owned()
        }
        "send" => {
            method = "POST";
            needs_key = true;
            format!("/chats/{}/turns", id()?)
        }
        "renameChat" => {
            method = "PATCH";
            needs_revision = true;
            format!("/chats/{}", id()?)
        }
        "deleteChat" => {
            method = "DELETE";
            needs_revision = true;
            format!("/chats/{}", id()?)
        }
        "cancel" => {
            method = "POST";
            needs_key = true;
            format!("/streams/{}/cancel", id()?)
        }
        "respondApproval" => {
            method = "POST";
            needs_key = true;
            format!("/approvals/{}/respond", id()?)
        }
        "selectFolder" => {
            method = "POST";
            "/workspace-browser/selections".to_owned()
        }
        "cloneWorkspace" => {
            method = "POST";
            needs_key = true;
            timeout_ms = Some(115_000);
            "/workspaces".to_owned()
        }
        "createWorkspace" => {
            method = "POST";
            needs_key = true;
            "/workspaces".to_owned()
        }
        "markRead" => {
            method = "POST";
            needs_key = true;
            format!("/chats/{}/read", id()?)
        }
        "setTriage" => {
            method = "POST";
            needs_key = true;
            format!("/chats/{}/triage", id()?)
        }
        "interruptAgent" => {
            method = "POST";
            needs_key = true;
            format!("/chats/{}/agents/{}/interrupt", id()?, pattern("itemId", is_public_id)?)
        }
        "respondQuestion" => {
            method = "POST";
            needs_key = true;
            format!("/questions/{}/respond", id()?)
        }
        "inputs" => {
            method = "POST";
            needs_key = true;
            format!("/streams/{}/inputs", id()?)
        }
        "runCancel" => {
            method = "POST";
            needs_key = true;
            format!("/runs/{}/cancel", pattern("resourceId", is_public_id)?)
        }
        "runRespondApproval" => {
            method = "POST";
            needs_key = true;
            format!(
                "/runs/{}/approvals/{}/respond",
                pattern("resourceId", is_public_id)?,
                pattern("itemId", is_public_id)?
            )
        }
        "runRespondQuestion" => {
            method = "POST";
            needs_key = true;
            format!(
                "/runs/{}/questions/{}/respond",
                pattern("resourceId", is_public_id)?,
                pattern("itemId", is_public_id)?
            )
        }
        "runInputs" => {
            method = "POST";
            needs_key = true;
            format!("/runs/{}/inputs", pattern("resourceId", is_public_id)?)
        }
        "createBotChat" => {
            method = "POST";
            needs_key = true;
            format!("/bots/{}/chats", id()?)
        }
        "uploadAttachment" => {
            method = "POST";
            max_body_bytes = Some(MAX_PEER_UPLOAD_BYTES);
            format!("/chats/{}/attachments", id()?)
        }
        "removeAttachment" => {
            method = "DELETE";
            format!("/chats/{}/attachments/{}", id()?, pattern("itemId", is_staged_attachment_id)?)
        }
        "forkChat" => {
            method = "POST";
            needs_key = true;
            needs_revision = true;
            body = Some(fork_body(input.get("body"))?);
            format!("/chats/{}/fork", id()?)
        }
        "forkSummaryRetry" | "forkSummarySkip" | "forkSummaryCancel" => {
            method = "POST";
            body = Some(require_optional_empty_body(input.get("body"), "Invalid peer fork summary request.")?);
            let suffix = match op.as_str() {
                "forkSummaryRetry" => "retry",
                "forkSummarySkip" => "skip",
                _ => "cancel",
            };
            format!("/chats/{}/fork-summary/{suffix}", id()?)
        }
        "botSend" => {
            method = "POST";
            needs_key = true;
            format!("/bots/{}/messages", id()?)
        }
        "botResume" | "botDismiss" | "botStop" => {
            method = "POST";
            needs_key = true;
            body = Some(require_optional_empty_body(input.get("body"), "Invalid peer Bot session request.")?);
            let suffix = match op.as_str() {
                "botResume" => "resume",
                "botDismiss" => "dismiss",
                _ => "stop",
            };
            format!("/bots/{}/{suffix}", id()?)
        }
        "botAnswerQuestion" => {
            method = "POST";
            needs_key = true;
            format!("/bots/{}/questions/{}/answer", id()?, pattern("itemId", is_bot_wait_id)?)
        }
        "botAnswerHandoff" => {
            method = "POST";
            needs_key = true;
            body = Some(bot_handoff_answer_body(input.get("body"))?);
            format!("/bots/{}/handoffs/{}/answer", id()?, pattern("itemId", is_bot_wait_id)?)
        }
        "botHandoffOpenOnMac" => {
            method = "POST";
            needs_key = true;
            body = Some(require_optional_empty_body(input.get("body"), "Invalid peer Bot session request.")?);
            format!("/bots/{}/handoffs/{}/open-on-mac", id()?, pattern("itemId", is_bot_wait_id)?)
        }
        "botPause" | "botUnpause" => {
            method = if op == "botPause" { "POST" } else { "DELETE" };
            needs_key = true;
            body = Some(require_optional_empty_body(input.get("body"), "Invalid peer Bot session request.")?);
            format!("/bots/{}/pause", id()?)
        }
        "botConnectionRequest" => {
            method = "POST";
            needs_key = true;
            format!("/bots/{}/connection-requests", id()?)
        }
        "botRespondPlan" => {
            method = "POST";
            needs_key = true;
            body = Some(bot_plan_respond_body(input.get("body"))?);
            format!("/bots/{}/plans/{}/respond", id()?, pattern("itemId", is_bot_wait_id)?)
        }
        "botAnswerAccessRequest" => {
            method = "POST";
            needs_key = true;
            body = Some(bot_access_answer_body(input.get("body"))?);
            format!("/bots/{}/access-requests/{}/answer", id()?, pattern("itemId", is_bot_wait_id)?)
        }
        "botRespondRoutineProposal" => {
            method = "POST";
            needs_key = true;
            let prop_id = input
                .get("itemId")
                .and_then(Value::as_str)
                .filter(|s| is_bot_routine_proposal_id(s))
                .ok_or_else(|| "Bot routine proposal id is invalid.".to_owned())?;
            body = Some(bot_routine_proposal_respond_body(input.get("body"))?);
            format!("/bots/{}/routine-proposals/{prop_id}/respond", id()?)
        }
        "botWithdrawQueued" => {
            method = "POST";
            needs_key = true;
            let sub_id = input
                .get("itemId")
                .and_then(Value::as_str)
                .filter(|s| is_bot_submission_id(s))
                .ok_or_else(|| "Bot submissionId is invalid.".to_owned())?;
            body = Some(require_optional_empty_body(input.get("body"), "Invalid peer Bot session request.")?);
            format!("/bots/{}/queued/{sub_id}/withdraw", id()?)
        }
        "uploadBotAttachment" => {
            method = "POST";
            max_body_bytes = Some(MAX_PEER_UPLOAD_BYTES);
            format!("/bots/{}/attachments", id()?)
        }
        "removeBotAttachment" => {
            method = "DELETE";
            format!("/bots/{}/attachments/{}", id()?, pattern("itemId", is_staged_attachment_id)?)
        }
        _ => return Err("Unsupported peer operation.".to_owned()),
    };

    let idempotency_key = if needs_key { Some(token_field(input.get("idempotencyKey"), 16)?) } else { None };
    let revision = if needs_revision { Some(token_field(input.get("revision"), 1)?) } else { None };
    let final_body = if method != "GET" && method != "DELETE" { Some(body.unwrap_or_else(|| json!({}))) } else { None };

    Ok(PeerRequest {
        method: Some(method.to_owned()),
        path,
        body: final_body,
        idempotency_key,
        revision,
        max_body_bytes,
        timeout_ms,
        ..PeerRequest::default()
    })
}

/// Converts a PNG/JPEG upload operation into a raw binary upload when eligible (`peerRawUploadRequest`).
pub fn peer_raw_upload_request(operation: &Value, request: PeerRequest) -> PeerRequest {
    let Ok(input) = peer_record(operation) else {
        return request;
    };
    let op = input.get("operation").and_then(Value::as_str).unwrap_or_default();
    if op != "uploadAttachment" && op != "uploadBotAttachment" {
        return request;
    }
    let Some(body) = request.body.as_ref().and_then(Value::as_object) else {
        return request;
    };
    let kind = body.get("kind").and_then(Value::as_str).unwrap_or_default();
    let mime = body.get("mimeType").and_then(Value::as_str).unwrap_or_default();
    let name = body.get("name").and_then(Value::as_str);
    let data = body.get("data").and_then(Value::as_str);
    if kind != "image" || !matches!(mime, "image/png" | "image/jpeg") {
        return request;
    }
    let (Some(name), Some(data)) = (name, data) else {
        return request;
    };
    // `encodeURIComponent` throws on a lone surrogate, so TS keeps the JSON envelope; the UTF-8
    // view here would hold U+FFFD instead and quietly rename the file.
    if matches!(body.get("name"), Some(Value::String(s)) if s.has_lone_surrogates()) {
        return request;
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return request;
    };
    if bytes.is_empty()
        || bytes.len() > MAX_INLINE_IMAGE_BYTES as usize
        || base64::engine::general_purpose::STANDARD.encode(&bytes) != data
    {
        return request;
    }
    let encoded_name = encode_attachment_name(name);
    if encoded_name.is_empty() || encoded_name.len() > MAX_ENCODED_ATTACHMENT_NAME {
        return request;
    }
    PeerRequest {
        body: None,
        raw_body: Some(PeerRawBody { content_type: mime.to_owned(), encoded_name, data: bytes }),
        ..request
    }
}

fn operation_id_for(op: &str) -> Option<&'static str> {
    Some(match op {
        "server" => "getServer",
        "summaries" => "listChatSummaries",
        "workspaces" => "listWorkspaces",
        "models" => "listModels",
        "chat" => "getChat",
        "roots" => "listWorkspaceBrowserRoots",
        "children" => "listWorkspaceBrowserChildren",
        "stream" => "getStream",
        "approval" => "getStreamApproval",
        "files" => "listWorkspaceFiles",
        "file" => "readWorkspaceFile",
        "fileByPath" => "readWorkspaceFileByPath",
        "git" => "reviewGitWorkspace",
        "createChat" => "createChat",
        "send" => "startTurn",
        "renameChat" => "updateChat",
        "deleteChat" => "deleteChat",
        "cancel" => "cancelStream",
        "respondApproval" => "respondApproval",
        "selectFolder" => "createWorkspaceSelection",
        "createWorkspace" | "cloneWorkspace" => "createWorkspace",
        "messagesWindow" => "chatMessagesWindow",
        "attachmentContent" => "getChatAttachmentContent",
        "skills" => "getChatSkills",
        "contextPressure" => "getChatContextPressure",
        "tasks" => "getChatTasks",
        "agents" => "getChatAgents",
        "streamQuestion" => "getStreamQuestion",
        "bots" => "listBots",
        "bot" => "getBot",
        "botConversations" => "listBotConversations",
        "botCapabilities" => "getBotCapabilityCatalog",
        "markRead" => "markChatRead",
        "setTriage" => "setChatTriage",
        "interruptAgent" => "interruptChatAgent",
        "respondQuestion" => "respondQuestion",
        "inputs" => "submitStreamInput",
        "runCancel" => "cancelRun",
        "runRespondApproval" => "respondRunApproval",
        "runRespondQuestion" => "respondRunQuestion",
        "runInputs" => "submitRunInput",
        "createBotChat" => "createBotChat",
        "uploadAttachment" => "uploadChatAttachment",
        "removeAttachment" => "removeChatAttachment",
        "forkChat" => "forkChat",
        "forkSummaryRetry" | "forkSummarySkip" | "forkSummaryCancel" => "chatForkSummaryAction",
        "botSession" => "getBotSession",
        "botSessionImage" => "getBotSessionImage",
        "botAvatar" => "getBotAvatarContent",
        "botSessionEntries" => "getBotSessionEntries",
        "botSend" => "sendBotMessage",
        "botResume" => "resumeBotSession",
        "botDismiss" => "dismissBotSession",
        "botStop" => "stopBotSession",
        "botAnswerQuestion" => "answerBotQuestion",
        "botAnswerHandoff" => "answerBotHandoff",
        "botHandoffOpenOnMac" => "openBotHandoffOnMac",
        "botPause" => "pauseBot",
        "botUnpause" => "unpauseBot",
        "botConnectionRequest" => "requestBotConnection",
        "botRespondPlan" => "respondBotPlan",
        "botAnswerAccessRequest" => "answerBotAccessRequest",
        "botRespondRoutineProposal" => "respondBotRoutineProposal",
        "botWithdrawQueued" => "withdrawBotQueuedMessage",
        "uploadBotAttachment" => "uploadBotAttachment",
        "removeBotAttachment" => "removeBotAttachment",
        _ => return None,
    })
}

struct OpenApiContract {
    document: serde_json::Value,
    validators: Mutex<HashMap<String, Option<std::sync::Arc<jsonschema::Validator>>>>,
}

fn openapi_contract() -> &'static OpenApiContract {
    static CONTRACT: OnceLock<OpenApiContract> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        let raw = include_str!("../../../../protocol/aiden-remote/v1/openapi.json");
        let mut doc: serde_json::Value =
            serde_json::from_str(raw).unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
        // Match TS `peer-response.ts`: relax `ChatSummary.inboxBucket`/`inboxSortAt` so newer hosts
        // adding buckets stay compatible.
        if let Some(props) =
            doc.pointer_mut("/components/schemas/ChatSummary/properties").and_then(serde_json::Value::as_object_mut)
        {
            props.insert("inboxBucket".to_owned(), serde_json::json!({}));
            props.insert("inboxSortAt".to_owned(), serde_json::json!({}));
        }
        OpenApiContract { document: doc, validators: Mutex::new(HashMap::new()) }
    })
}

fn validator_for(operation: &str) -> Result<Option<std::sync::Arc<jsonschema::Validator>>, String> {
    let op_id = operation_id_for(operation).ok_or_else(|| "Unsupported peer operation.".to_owned())?;
    let contract = openapi_contract();
    if let Some(cached) = contract.validators.lock().unwrap_or_else(PoisonError::into_inner).get(operation) {
        return Ok(cached.clone());
    }
    let paths = contract
        .document
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "Missing peer response contract.".to_owned())?;
    let mut found_schema: Option<Option<serde_json::Value>> = None;
    'outer: for (_path_key, methods) in paths {
        let Some(methods_obj) = methods.as_object() else { continue };
        for (_method_key, endpoint) in methods_obj {
            if endpoint.get("operationId").and_then(serde_json::Value::as_str) != Some(op_id) {
                continue;
            }
            let Some(responses) = endpoint.get("responses").and_then(serde_json::Value::as_object) else {
                break;
            };
            let status = responses
                .keys()
                .find(|code| code.len() == 3 && code.starts_with('2') && code.bytes().all(|b| b.is_ascii_digit()));
            let Some(status) = status else { break };
            if status == "204" {
                found_schema = Some(None);
                break 'outer;
            }
            let Some(resp_schema) = responses
                .get(status)
                .and_then(|r| r.get("content"))
                .and_then(|c| c.get("application/json"))
                .and_then(|j| j.get("schema"))
            else {
                return Err("Missing peer response contract.".to_owned());
            };
            let mut root = resp_schema.clone();
            if let Some(obj) = root.as_object_mut()
                && let Some(components) = contract.document.get("components")
            {
                obj.insert("components".to_owned(), components.clone());
            }
            found_schema = Some(Some(root));
            break 'outer;
        }
    }
    let Some(schema_opt) = found_schema else {
        return Err("Missing peer response contract.".to_owned());
    };
    let compiled = match schema_opt {
        None => None,
        Some(schema) => {
            let validator = jsonschema::options()
                .with_draft(jsonschema::Draft::Draft202012)
                .should_validate_formats(true)
                .build(&schema)
                .map_err(|_| "Missing peer response contract.".to_owned())?;
            Some(std::sync::Arc::new(validator))
        }
    };
    contract.validators.lock().unwrap_or_else(PoisonError::into_inner).insert(operation.to_owned(), compiled.clone());
    Ok(compiled)
}

fn check_structural_limits(value: &Value) -> Result<(), String> {
    let mut nodes: usize = 0;
    let mut bytes: usize = 0;
    fn visit(node: &Value, depth: usize, nodes: &mut usize, bytes: &mut usize) -> Result<(), String> {
        *nodes += 1;
        if *nodes > 50_000 || depth > 64 {
            return Err("Peer response exceeds structural limits.".to_owned());
        }
        match node {
            Value::String(s) => *bytes += s.as_str().len(),
            Value::Array(arr) => {
                if arr.len() > 4000 {
                    return Err("Peer response array exceeds its limit.".to_owned());
                }
                for child in arr {
                    visit(child, depth + 1, nodes, bytes)?;
                }
            }
            Value::Object(obj) => {
                if obj.len() > 256 {
                    return Err("Peer response object exceeds its limit.".to_owned());
                }
                for (k, child) in obj {
                    *bytes += k.len();
                    visit(child, depth + 1, nodes, bytes)?;
                }
            }
            _ => {}
        }
        if *bytes > 1_048_576 {
            return Err("Peer response exceeds its byte limit.".to_owned());
        }
        Ok(())
    }
    visit(value, 0, &mut nodes, &mut bytes)
}

/// Validates a peer response against structural limits and the OpenAPI response schema
/// (`validatePeerResponse`).
pub fn validate_peer_response(operation: &str, value: Option<&Value>) -> Result<(), String> {
    if let Some(v) = value {
        check_structural_limits(v)?;
    }
    let check = validator_for(operation)?;
    match check {
        None => {
            if value.is_some_and(|v| !v.is_null()) {
                return Err("Invalid peer response contract.".to_owned());
            }
            Ok(())
        }
        Some(validator) => {
            let v = value.ok_or_else(|| "Invalid peer response contract.".to_owned())?;
            let serde_val: serde_json::Value = serde_json::from_str(&aiden_json::to_string(v))
                .map_err(|_| "Invalid peer response contract.".to_owned())?;
            if !validator.is_valid(&serde_val) {
                return Err("Invalid peer response contract.".to_owned());
            }
            Ok(())
        }
    }
}

/// Validates and projects an operation response for renderer callers (`peerOperationResult`).
/// Strips `peerRoutes` from `server` responses so route trust never crosses to the renderer.
pub fn peer_operation_result(operation: &Value, value: Option<Value>) -> Result<Option<Value>, String> {
    let input = peer_record(operation)?;
    let name = peer_text(input.get("operation"), 40)?;
    if PEER_BINARY_OPERATIONS.contains(&name.as_str()) {
        // TS `binaryContent`: `{ mimeType, data: Uint8Array }` in, a plain `{ mimeType, bytes }` copy out.
        let invalid = || "Invalid peer attachment content.".to_owned();
        let val = value.ok_or_else(invalid)?;
        let rec = peer_record(&val)?;
        let mime = rec.get("mimeType").and_then(Value::as_str).unwrap_or_default();
        let bytes: Vec<u8> = rec
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?
            .iter()
            .map(|b| b.as_i64().and_then(|n| u8::try_from(n).ok()))
            .collect::<Option<Vec<u8>>>()
            .ok_or_else(invalid)?;
        if !matches!(mime, "image/png" | "image/jpeg") || bytes.is_empty() || bytes.len() > MAX_PEER_BINARY_BYTES {
            return Err(invalid());
        }
        let mut out = aiden_json::Object::new();
        out.insert("mimeType".to_owned(), Value::from(mime));
        out.insert("bytes".to_owned(), Value::Array(bytes.into_iter().map(|b| Value::from(u32::from(b))).collect()));
        return Ok(Some(Value::Object(out)));
    }
    if name == "server" {
        let mut rec =
            value.as_ref().ok_or_else(|| "Invalid peer response contract.".to_owned()).and_then(peer_record)?.clone();
        rec.remove("peerRoutes");
        let projected = Value::Object(rec);
        validate_peer_response(&name, Some(&projected))?;
        return Ok(Some(projected));
    }
    if name == "botSession" {
        let compat = bot_session_compat(value.as_ref().ok_or_else(|| "Invalid peer response contract.".to_owned())?)?;
        validate_peer_response(&name, Some(&compat))?;
        return Ok(Some(compat));
    }
    if name == "botSessionEntries" {
        let raw = value.as_ref().ok_or_else(|| "Invalid peer response contract.".to_owned())?;
        let raw_entries = peer_record(raw)?
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| "Invalid peer response contract.".to_owned())?;
        let older_cursor = raw_entries
            .first()
            .and_then(Value::as_object)
            .and_then(|e| e.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let host_count = raw_entries.len() as i64;
        let compat = bot_session_page_compat(raw)?;
        validate_peer_response(&name, Some(&compat))?;
        let mut out = compat.as_object().cloned().unwrap_or_default();
        if let Some(cur) = older_cursor {
            out.insert("olderCursor".to_owned(), Value::from(cur));
        }
        out.insert("hostCount".to_owned(), Value::from(host_count));
        return Ok(Some(Value::Object(out)));
    }
    validate_peer_response(&name, value.as_ref())?;
    if name == "summaries" {
        return Ok(Some(sanitize_summaries_page(value.ok_or_else(|| "Invalid peer response contract.".to_owned())?)?));
    }
    if name == "forkChat" {
        let val = value.ok_or_else(|| "Invalid peer chat fork.".to_owned())?;
        let has_lineage = peer_record(&val)?
            .get("chat")
            .and_then(Value::as_object)
            .and_then(|c| c.get("forkedFrom"))
            .is_some_and(Value::is_object);
        if !has_lineage {
            return Err("Invalid peer chat fork.".to_owned());
        }
        return Ok(Some(val));
    }
    if name == "forkSummaryCancel" {
        let rec = value.as_ref().ok_or_else(|| "Invalid peer fork summary answer.".to_owned()).and_then(peer_record)?;
        let cancelled = rec
            .get("cancelled")
            .and_then(Value::as_bool)
            .ok_or_else(|| "Invalid peer fork summary answer.".to_owned())?;
        return Ok(Some(json!({ "cancelled": cancelled })));
    }
    Ok(value)
}

fn is_known_bot_session_state(state: &str) -> bool {
    matches!(state, "idle" | "running" | "interrupted" | "needs_model" | "unavailable" | "paused")
}

fn is_known_bot_blocked_reason(reason: &str) -> bool {
    matches!(reason, "access_changed" | "bot_missing")
}

fn is_known_bot_entry_type(kind: &str) -> bool {
    matches!(
        kind,
        "message"
            | "tool"
            | "notice"
            | "error"
            | "question"
            | "approval"
            | "routine_proposal"
            | "memory"
            | "plan"
            | "access_request"
            | "image"
            | "attachment"
            | "handoff"
    )
}

fn is_known_bot_plan_status(status: &str) -> bool {
    matches!(status, "pending" | "active" | "finished" | "stopped" | "expired")
}

const KNOWN_BOT_SESSION_KEYS: &[&str] = &[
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

fn bot_session_compat(value: &Value) -> Result<Value, String> {
    let rec = peer_record(value)?;
    let mut out = aiden_json::Object::new();
    for (k, v) in rec {
        if !KNOWN_BOT_SESSION_KEYS.contains(&k.as_str()) {
            continue;
        }
        if k == "entries" {
            let arr = v.as_array().ok_or_else(|| "Invalid peer response contract.".to_owned())?;
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|item| {
                    item.as_object()
                        .and_then(|o| o.get("type"))
                        .and_then(Value::as_str)
                        .is_some_and(is_known_bot_entry_type)
                })
                .cloned()
                .collect();
            out.insert(k.clone(), Value::Array(filtered));
        } else if k == "plan" {
            if let Some(obj) = v.as_object() {
                let status_ok = obj.get("status").and_then(Value::as_str).is_some_and(is_known_bot_plan_status);
                if status_ok {
                    out.insert(k.clone(), v.clone());
                } else {
                    out.insert(k.clone(), Value::Null);
                }
            } else {
                out.insert(k.clone(), v.clone());
            }
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    let state_known = out.get("state").and_then(Value::as_str).is_some_and(is_known_bot_session_state);
    if !state_known {
        out.insert("state".to_owned(), Value::from("unavailable"));
        out.insert("interrupted".to_owned(), Value::from(false));
        out.remove("blocked");
    } else if let Some(blocked) = out.get("blocked")
        && !blocked.as_str().is_some_and(is_known_bot_blocked_reason)
    {
        out.remove("blocked");
    }
    Ok(Value::Object(out))
}

fn bot_session_page_compat(value: &Value) -> Result<Value, String> {
    let rec = peer_record(value)?;
    let mut out = aiden_json::Object::new();
    for (k, v) in rec {
        if !matches!(k.as_str(), "botId" | "epoch" | "entries" | "hasOlder") {
            continue;
        }
        if k == "entries" {
            let arr = v.as_array().ok_or_else(|| "Invalid peer response contract.".to_owned())?;
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|item| {
                    item.as_object()
                        .and_then(|o| o.get("type"))
                        .and_then(Value::as_str)
                        .is_some_and(is_known_bot_entry_type)
                })
                .cloned()
                .collect();
            out.insert(k.clone(), Value::Array(filtered));
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Ok(Value::Object(out))
}

fn sanitize_summaries_page(value: Value) -> Result<Value, String> {
    let mut rec = peer_record(&value)?.clone();
    if let Some(Value::Array(summaries)) = rec.get_mut("summaries") {
        for item in summaries.iter_mut() {
            if let Some(obj) = item.as_object_mut() {
                let bucket_ok = obj
                    .get("inboxBucket")
                    .and_then(Value::as_str)
                    .is_some_and(|b| matches!(b, "needs_you" | "working" | "unread" | "done"));
                let sort_ok =
                    obj.get("inboxSortAt").and_then(Value::as_str).and_then(crate::pairing::parse_iso_ms).is_some();
                if !bucket_ok || !sort_ok {
                    obj.remove("inboxBucket");
                    obj.remove("inboxSortAt");
                }
            }
        }
    }
    Ok(Value::Object(rec))
}

/// Helper to check whether `operation` is in a known set.
pub fn is_known_operation_set(list: &[&str], op: &str) -> bool {
    let _set: HashSet<&str> = list.iter().copied().collect();
    list.contains(&op)
}
