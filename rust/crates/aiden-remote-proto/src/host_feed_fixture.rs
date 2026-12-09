//! The revision-19 fixture sections: `/health?detail=host`, the host feed, the messages window's
//! revision-23 metadata and the run-state row's revision-52 attention summary. Ported from
//! `parseRevision19Fixture` and the host-feed helpers in
//! `main/services/aiden-remote-protocol.ts`. The Bot summary payload is checked structurally here;
//! the full Bot DTO rules live in the Bot area (`parseAidenRemoteBotSummary`, v0.5).

use aiden_json::{Object, Value};

use crate::dto::parse_chat_projection_labelled;
use crate::error::{ProtoError, fail};
use crate::text::bounded_js_text;
use crate::time::parse_rfc3339;

/// `AIDEN_REMOTE_HOST_FEED_EVENT_TYPES`.
pub const HOST_FEED_EVENT_TYPES: [&str; 8] = [
    "snapshot",
    "chat.upsert",
    "chat.remove",
    "workspace.upsert",
    "workspace.remove",
    "bot.upsert",
    "bot.remove",
    "run.state",
];
/// `AIDEN_REMOTE_HOST_PLATFORMS`.
pub const HOST_PLATFORMS: [&str; 3] = ["mac", "linux", "windows"];
/// `AIDEN_REMOTE_RUN_STATES`.
pub const RUN_STATES: [&str; 6] = ["working", "needs_approval", "needs_input", "done", "failed", "cancelled"];
/// `AIDEN_REMOTE_ATTENTION_SUMMARY_MAX`.
pub const ATTENTION_SUMMARY_MAX: usize = 200;
/// `AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT`.
pub const MESSAGES_WINDOW_MAX_LIMIT: usize = 200;
/// `AIDEN_REMOTE_MESSAGES_WINDOW_METADATA_KEYS`.
pub const MESSAGES_WINDOW_METADATA_KEYS: [&str; 9] = [
    "workspaceId",
    "botId",
    "title",
    "providerId",
    "modelId",
    "thinkingLevel",
    "createdAt",
    "updatedAt",
    "titlePending",
];

fn exact_keys(record: &Object, required: &[&str], optional: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = record.keys().find(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    for key in required {
        if !record.contains_key(key) {
            return fail(format!("{label} is missing {key}."));
        }
    }
    Ok(())
}

/// `/health?detail=host` (`AidenRemoteHostHealth`), held to the fixture's own instance and
/// revision.
pub fn parse_host_health(value: &Value, instance_id: &str, contract_revision: u32) -> Result<(), ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Fixture host health response is invalid.");
    };
    if record.get("ok").and_then(Value::as_bool) != Some(true)
        || record.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
    {
        return fail("Fixture host health response is invalid.");
    }
    exact_keys(
        record,
        &["ok", "protocolVersion", "instanceId", "displayName", "contractRevision", "pairingRequests"],
        &["platform"],
        "Fixture host health response",
    )?;
    if record.get("instanceId").and_then(Value::as_str) != Some(instance_id) {
        return fail("Fixture host health names another instance.");
    }
    bounded_js_text(record.get("displayName"), "Fixture host health displayName", 80, false)?;
    if let Some(platform) = record.get("platform")
        && !platform.as_str().is_some_and(|platform| HOST_PLATFORMS.contains(&platform))
    {
        return fail("Fixture host health platform is invalid.");
    }
    if record.get("contractRevision").and_then(Value::as_f64) != Some(f64::from(contract_revision)) {
        return fail("Fixture host health contractRevision must match the fixture.");
    }
    if record.get("pairingRequests").and_then(Value::as_bool).is_none() {
        return fail("Fixture host health pairingRequests must be boolean.");
    }
    Ok(())
}

/// The `workspace.repository` hint: a credential-free `host/owner/name` key and a relative path
/// inside the repository.
fn parse_workspace_repository(workspace: &Value, label: &str) -> Result<(), ProtoError> {
    let Some(workspace) = workspace.as_object() else {
        return Ok(());
    };
    let Some(repository) = workspace.get("repository") else {
        return Ok(());
    };
    let Some(repository) = repository.as_object() else {
        return fail(format!("{label} repository must be an object."));
    };
    exact_keys(repository, &["canonicalKey", "relativePath"], &[], &format!("{label} repository"))?;
    let canonical =
        bounded_js_text(repository.get("canonicalKey"), &format!("{label} repository canonicalKey"), 512, false)?;
    let credential_free = !canonical.contains("://") && {
        let segments: Vec<&str> = canonical.split('/').collect();
        segments.len() >= 3 && segments.iter().all(|segment| !segment.is_empty())
    };
    if !credential_free {
        return fail(format!("{label} repository canonicalKey is not a credential-free host/owner/name key."));
    }
    let relative =
        bounded_js_text(repository.get("relativePath"), &format!("{label} repository relativePath"), 1_024, true)?;
    if relative.starts_with('/') || relative.split('/').any(|part| part == "..") {
        return fail(format!("{label} repository relativePath must stay inside the repository."));
    }
    Ok(())
}

/// `parseAidenRemoteHostFeedBot`'s structural half: the host-feed allowlist, the true-only flags,
/// a strict time and one plain trimmed preview line. The Bot DTO's own fields are the Bot area's.
fn parse_host_feed_bot(value: &Value, label: &str) -> Result<(), ProtoError> {
    let Some(bot) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    if bot.contains_key("issueCount") {
        return fail(format!("{label} carries no issueCount."));
    }
    exact_keys(
        bot,
        &["id", "name", "purpose", "avatar", "health", "createdAt", "updatedAt", "revision", "sessionState"],
        &["paused", "needsYou", "failed", "lastReplyAt", "preview", "summarized"],
        label,
    )?;
    bounded_js_text(bot.get("id"), &format!("{label} id"), 128, false)?;
    bounded_js_text(bot.get("name"), &format!("{label} name"), 80, false)?;
    bounded_js_text(bot.get("purpose"), &format!("{label} purpose"), 280, true)?;
    for key in ["health", "sessionState", "revision"] {
        bounded_js_text(bot.get(key), &format!("{label} {key}"), 128, false)?;
    }
    for key in ["createdAt", "updatedAt"] {
        let text = bounded_js_text(bot.get(key), &format!("{label} {key}"), 80, false)?;
        parse_rfc3339(text, &format!("{label} {key}"))?;
    }
    for key in ["needsYou", "failed", "summarized"] {
        if bot.get(key).is_some_and(|value| value.as_bool() != Some(true)) {
            return fail(format!("{label} {key} must be true when present."));
        }
    }
    if let Some(last_reply) = bot.get("lastReplyAt") {
        let text = bounded_js_text(Some(last_reply), &format!("{label} lastReplyAt"), 80, false)?;
        parse_rfc3339(text, &format!("{label} lastReplyAt"))?;
    }
    if let Some(preview) = bot.get("preview") {
        let text = bounded_js_text(Some(preview), &format!("{label} preview"), 200, false)?;
        if text.trim() != text || text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
            return fail(format!("{label} preview must be one trimmed plain line."));
        }
    }
    Ok(())
}

/// `Host feed run state` (revision 52's attention summary included).
pub fn parse_run_state(payload: &Value) -> Result<(), ProtoError> {
    let Some(payload) = payload.as_object() else {
        return fail("Host feed run state must be an object.");
    };
    let with_summary = payload.contains_key("attentionSummary");
    exact_keys(
        payload,
        &["chatId", "runId", "state", "unread"],
        if with_summary { &["attentionSummary"] } else { &[] },
        "Host feed run state",
    )?;
    let state = bounded_js_text(payload.get("state"), "Host feed run state", 80, false)?;
    if with_summary {
        // Revision 52: only a waiting run's, for `runs:observe` devices.
        if state != "needs_approval" && state != "needs_input" {
            return fail("Host feed run attentionSummary belongs to a waiting run.");
        }
        let summary = bounded_js_text(
            payload.get("attentionSummary"),
            "Host feed run attentionSummary",
            ATTENTION_SUMMARY_MAX,
            false,
        )?;
        if summary.trim() != summary {
            return fail("Host feed run attentionSummary must be trimmed.");
        }
    }
    bounded_js_text(payload.get("chatId"), "Host feed run chatId", 128, false)?;
    bounded_js_text(payload.get("runId"), "Host feed runId", 128, false)?;
    if !RUN_STATES.contains(&state) {
        return fail("Host feed run state is invalid.");
    }
    if payload.get("unread").and_then(Value::as_bool).is_none() {
        return fail("Host feed run unread must be boolean.");
    }
    Ok(())
}

/// The host feed's revision-19 events: contiguous, one `host` stream that never ends, opening with
/// a snapshot.
pub fn parse_host_feed_events(value: &Value) -> Result<(), ProtoError> {
    let Some(events) = value.as_array().filter(|events| !events.is_empty()) else {
        return fail("Fixture host feed events must be a non-empty array.");
    };
    let mut feed_sequence: i64 = -1;
    for (index, entry) in events.iter().enumerate() {
        let Some(record) = entry.as_object() else {
            return fail(format!("Host feed event {index} must be an object."));
        };
        exact_keys(
            record,
            &["protocolVersion", "streamId", "sequence", "timestamp", "type", "terminal", "payload"],
            &[],
            &format!("Host feed event {index}"),
        )?;
        if record.get("protocolVersion").and_then(Value::as_f64) != Some(1.0) {
            return fail(format!("Host feed event {index} protocolVersion must be 1."));
        }
        let stream = bounded_js_text(record.get("streamId"), &format!("Host feed event {index} streamId"), 128, false)?;
        let sequence = record
            .get("sequence")
            .and_then(Value::as_f64)
            .filter(|sequence| sequence.is_finite() && sequence.fract() == 0.0 && *sequence >= 0.0)
            .ok_or_else(|| ProtoError::new(format!("Host feed event {index} sequence must not be negative.")))?;
        let timestamp =
            bounded_js_text(record.get("timestamp"), &format!("Host feed event {index} timestamp"), 80, false)?;
        parse_rfc3339(timestamp, &format!("Host feed event {index} timestamp"))?;
        let event_type = bounded_js_text(record.get("type"), &format!("Host feed event {index} type"), 80, false)?;
        if !HOST_FEED_EVENT_TYPES.contains(&event_type) {
            return fail(format!("Host feed event {index} has unknown type {event_type}."));
        }
        let terminal = record.get("terminal").and_then(Value::as_bool);
        let Some(payload) = record.get("payload").and_then(Value::as_object) else {
            return fail(format!("Host feed event {index} payload must be an object."));
        };
        if stream != "host" || terminal != Some(false) {
            return fail("Host feed events use stream host and never end.");
        }
        if (index == 0 && event_type != "snapshot") || (index > 0 && sequence != f64::from((feed_sequence + 1) as u32))
        {
            return fail("Host feed fixture must open with a snapshot and then advance one sequence at a time.");
        }
        feed_sequence = sequence as i64;
        match event_type {
            "snapshot" => {
                let payload = Value::Object(payload.clone());
                let Some(snapshot) = payload.as_object() else { unreachable!("object") };
                exact_keys(
                    snapshot,
                    &["epoch", "sequence", "summaries", "workspaces", "bots"],
                    &[],
                    "Host feed snapshot",
                )?;
                bounded_js_text(snapshot.get("epoch"), "Host feed epoch", 64, false)?;
                if snapshot.get("sequence").and_then(Value::as_f64) != Some(sequence) {
                    return fail("Host feed snapshot sequence must match its envelope.");
                }
                for key in ["summaries", "workspaces", "bots"] {
                    if snapshot.get(key).and_then(Value::as_array).is_none() {
                        return fail("Host feed snapshot lists must be arrays.");
                    }
                }
                let Some(workspaces) = snapshot.get("workspaces").and_then(Value::as_array) else {
                    return fail("Host feed snapshot lists must be arrays.");
                };
                for workspace in workspaces {
                    parse_workspace_repository(workspace, "Host feed workspace")?;
                }
                let Some(bots) = snapshot.get("bots").and_then(Value::as_array) else {
                    return fail("Host feed snapshot lists must be arrays.");
                };
                for bot in bots {
                    parse_host_feed_bot(bot, "Host feed Bot")?;
                }
            }
            "workspace.upsert" => parse_workspace_repository(&Value::Object(payload.clone()), "Host feed workspace")?,
            "bot.upsert" => parse_host_feed_bot(&Value::Object(payload.clone()), "Host feed Bot")?,
            "run.state" => parse_run_state(&Value::Object(payload.clone()))?,
            other if other.ends_with(".remove") => {
                let removal = Value::Object(payload.clone());
                let Some(removal_object) = removal.as_object() else {
                    return fail("Host feed removal must be an object.");
                };
                exact_keys(removal_object, &["id"], &[], "Host feed removal")?;
                bounded_js_text(removal.get("id"), "Host feed removal id", 128, false)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The messages window's revision-23 metadata, held to the chat projection's rules.
pub fn parse_messages_window(value: &Value, contract_revision: u32) -> Result<(), ProtoError> {
    let Some(window) = value.as_object() else {
        return fail("Fixture messages window is invalid.");
    };
    let with_metadata = contract_revision >= 23;
    exact_keys(
        window,
        &["chatId", "revision", "messages", "hasOlder"],
        if with_metadata { &MESSAGES_WINDOW_METADATA_KEYS } else { &[] },
        "Fixture messages window",
    )?;
    let chat_id = bounded_js_text(window.get("chatId"), "Messages window chatId", 128, false)?;
    // `boundedRevision`: any bounded revision string (chats use `chat_revision_*`).
    bounded_js_text(window.get("revision"), "Messages window revision", 128, false)?;
    if window
        .get("messages")
        .and_then(Value::as_array)
        .is_none_or(|messages| messages.len() > MESSAGES_WINDOW_MAX_LIMIT)
    {
        return fail("Messages window messages must be a bounded array.");
    }
    if window.get("hasOlder").and_then(Value::as_bool).is_none() {
        return fail("Messages window hasOlder must be boolean.");
    }
    if with_metadata {
        let mut projection = window.clone();
        projection.remove("chatId");
        projection.remove("hasOlder");
        projection.insert("id", chat_id.into());
        parse_chat_projection_labelled(&Value::Object(projection), "Fixture messages window")?;
    }
    Ok(())
}
