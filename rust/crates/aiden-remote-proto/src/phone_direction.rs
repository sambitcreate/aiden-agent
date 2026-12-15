//! Revision 71 (`phoneDirection`): the phone direction batch — server host, Bot recency, memory
//! text, keep-awake, spend by Bot and workspace artifacts (`main/services/aiden-remote-protocol.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;

use aiden_json::{Object, Value};
use regex::Regex;

use crate::bot::session::parse_bot_session_entry;
use crate::bot::{parse_bot_spending_list, parse_bot_summary};
use crate::dto::ServerHost;
use crate::error::{ProtoError, fail};
use crate::fixture::fixture_record;
use crate::text::bounded_js_text;
use crate::time::{date_time_value, parse_rfc3339};

/// `AIDEN_REMOTE_SERVER_HOST_PLATFORMS`.
pub const SERVER_HOST_PLATFORMS: [&str; 3] = ["darwin", "linux", "other"];
/// `AIDEN_REMOTE_SERVER_HOST_KINDS`.
pub const SERVER_HOST_KINDS: [&str; 2] = ["desktop", "server"];
/// `AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS`.
pub const WORKSPACE_ARTIFACT_KINDS: [&str; 1] = ["page"];
/// `AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX`.
pub const WORKSPACE_ARTIFACT_LIST_MAX: usize = 100;
/// `AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS`.
pub const WORKSPACE_ARTIFACT_TITLE_MAX_CHARS: usize = 120;
/// `AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS`'s phone-direction companion value.
pub const BOT_MEMORY_TEXT_MAX_CHARS: usize = crate::bot::BOT_MEMORY_TEXT_MAX_CHARS;
/// `AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES` + `AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES`.
pub const PHONE_DIRECTION_CAPABILITIES: [&str; 2] = ["bot:last-active", "bot:memory-text"];

static WORKSPACE_ARTIFACT_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").ok());

fn required_text(value: Option<&Value>, label: &str, max: usize) -> Result<String, ProtoError> {
    Ok(bounded_js_text(value, label, max, false)?.to_owned())
}

fn bool_value(value: Option<&Value>, label: &str) -> Result<bool, ProtoError> {
    match value.and_then(Value::as_bool) {
        Some(value) => Ok(value),
        None => fail(format!("{label} must be boolean.")),
    }
}

fn enum_member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(value) if values.contains(&value) => Ok(value),
        _ => fail(format!("{label} is invalid.")),
    }
}

/// `aidenRemoteServerHost`: what kind of computer answers. Any platform but macOS and Linux reads `other`.
#[must_use]
pub fn aiden_remote_server_host(platform: &str, kind: &str) -> ServerHost {
    ServerHost {
        platform: match platform {
            "darwin" | "linux" => platform.to_owned(),
            _ => "other".to_owned(),
        },
        kind: kind.to_owned(),
    }
}

/// `parseAidenRemoteServerHost`.
pub fn parse_aiden_remote_server_host(value: &Value) -> Result<ServerHost, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Server host must be an object.");
    };
    if let Some(key) = record.keys().find(|key| !["platform", "kind"].contains(&key.as_str())) {
        return fail(format!("Server host contains unsupported field {key}."));
    }
    let platform = enum_member(record.get("platform"), &SERVER_HOST_PLATFORMS, "Server host platform")?;
    let kind = enum_member(record.get("kind"), &SERVER_HOST_KINDS, "Server host kind")?;
    Ok(ServerHost { platform: platform.to_owned(), kind: kind.to_owned() })
}

/// `parseAidenRemoteKeepAwakeStatus` (`GET /server/keep-awake`, revision 71).
pub fn parse_keep_awake_status(value: &Value) -> Result<Value, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Keep-awake status must be an object.");
    };
    if let Some(key) = record.keys().find(|key| !["revision", "supported", "enabled", "active"].contains(&key.as_str()))
    {
        return fail(format!("Keep-awake status contains unsupported field {key}."));
    }
    let supported = bool_value(record.get("supported"), "Keep-awake supported")?;
    let enabled = bool_value(record.get("enabled"), "Keep-awake enabled")?;
    if !supported && enabled {
        return fail("Keep-awake can't be on where it is unsupported.");
    }
    if !supported && record.contains_key("active") {
        return fail("Keep-awake active needs a supported host.");
    }
    let revision = required_text(record.get("revision"), "Keep-awake revision", 128)?;
    let mut out = Object::new();
    out.insert("revision", revision.into());
    out.insert("supported", supported.into());
    out.insert("enabled", enabled.into());
    if let Some(active) = record.get("active") {
        let active = bool_value(Some(active), "Keep-awake active")?;
        out.insert("active", active.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteWorkspaceArtifactList` (`GET /workspaces/{id}/artifacts`, revision 71).
pub fn parse_workspace_artifact_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Workspace artifact list must be an object.");
    };
    if let Some(key) = record.keys().find(|key| !["artifacts", "truncated"].contains(&key.as_str())) {
        return fail(format!("Workspace artifact list contains unsupported field {key}."));
    }
    let Some(entries) = record
        .get("artifacts")
        .and_then(Value::as_array)
        .filter(|entries| entries.len() <= WORKSPACE_ARTIFACT_LIST_MAX)
    else {
        return fail(format!("Workspace artifact list holds at most {WORKSPACE_ARTIFACT_LIST_MAX} artifacts."));
    };
    if record.contains_key("truncated") && record.get("truncated").and_then(Value::as_bool) != Some(true) {
        return fail("Workspace artifact list truncated is sent only as true.");
    }
    let mut seen = HashSet::new();
    let mut artifacts = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(artifact) = entry.as_object() else {
            return fail("Workspace artifact must be an object.");
        };
        if let Some(key) = artifact.keys().find(|key| !["id", "title", "kind", "updatedAt"].contains(&key.as_str())) {
            return fail(format!("Workspace artifact contains unsupported field {key}."));
        }
        let id = required_text(artifact.get("id"), "Workspace artifact id", 64)?;
        if !WORKSPACE_ARTIFACT_ID.as_ref().is_some_and(|regex| regex.is_match(&id)) {
            return fail("Workspace artifact id is invalid.");
        }
        if !seen.insert(id.clone()) {
            return fail("Workspace artifact list names an artifact twice.");
        }
        let title =
            required_text(artifact.get("title"), "Workspace artifact title", WORKSPACE_ARTIFACT_TITLE_MAX_CHARS)?;
        let kind = enum_member(artifact.get("kind"), &WORKSPACE_ARTIFACT_KINDS, "Workspace artifact kind")?;
        let updated_at = artifact
            .get("updatedAt")
            .and_then(Value::as_str)
            .ok_or_else(|| ProtoError::new("Workspace artifact updatedAt is invalid."))?;
        date_time_value(updated_at, "Workspace artifact updatedAt")?;
        let mut out = Object::new();
        out.insert("id", id.into());
        out.insert("title", title.into());
        out.insert("kind", kind.into());
        out.insert("updatedAt", updated_at.into());
        artifacts.push(Value::Object(out));
    }
    let mut out = Object::new();
    out.insert("artifacts", Value::Array(artifacts));
    if record.get("truncated").and_then(Value::as_bool) == Some(true) {
        out.insert("truncated", true.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemotePhoneDirectionFixture`: revision 71's `phoneDirection` section.
pub fn parse_phone_direction_fixture(value: &Value) -> Result<Value, ProtoError> {
    if !value.is_object() {
        return fail("Phone direction fixture must be an object.");
    }
    let record = fixture_record(
        Some(value),
        "Phone direction fixture",
        &[
            "capabilities",
            "botSummary",
            "memoryUpdate",
            "keepAwake",
            "keepAwakeUpdate",
            "keepAwakeUnsupported",
            "botSpending",
            "workspaceArtifacts",
        ],
        &[],
    )?;
    let capabilities_ok = record.get("capabilities").and_then(Value::as_array).is_some_and(|capabilities| {
        capabilities.len() == PHONE_DIRECTION_CAPABILITIES.len()
            && capabilities
                .iter()
                .zip(PHONE_DIRECTION_CAPABILITIES)
                .all(|(entry, expected)| entry.as_str() == Some(expected))
    });
    if !capabilities_ok {
        return fail("Phone direction fixture must name bot:last-active and bot:memory-text.");
    }
    let bot_summary = parse_bot_summary(record.get("botSummary").unwrap_or(&Value::Null))?;
    if bot_summary.get("lastActiveAt").is_none() {
        return fail("Phone direction Bot summary must carry lastActiveAt.");
    }
    let memory_update = parse_bot_session_entry(record.get("memoryUpdate").unwrap_or(&Value::Null))?;
    if memory_update.get("type").and_then(Value::as_str) != Some("memory_update") || memory_update.get("text").is_none()
    {
        return fail("Phone direction memoryUpdate must be a memory_update entry with text.");
    }
    let keep_awake = parse_keep_awake_status(record.get("keepAwake").unwrap_or(&Value::Null))?;
    if keep_awake.get("supported").and_then(Value::as_bool) != Some(true) {
        return fail("Phone direction keepAwake must be a supported host.");
    }
    let keep_awake_unsupported = parse_keep_awake_status(record.get("keepAwakeUnsupported").unwrap_or(&Value::Null))?;
    if keep_awake_unsupported.get("supported").and_then(Value::as_bool) != Some(false) {
        return fail("Phone direction keepAwakeUnsupported must be an unsupported host.");
    }
    let Some(update) = record.get("keepAwakeUpdate").and_then(Value::as_object) else {
        return fail("Phone direction keepAwakeUpdate must be an object.");
    };
    if let Some(key) = update.keys().find(|key| !["enabled", "confirmedForeground"].contains(&key.as_str())) {
        return fail(format!("Phone direction keepAwakeUpdate contains unsupported field {key}."));
    }
    if update.get("confirmedForeground").and_then(Value::as_bool) != Some(true) {
        return fail("Phone direction keepAwakeUpdate must confirm the foreground switch.");
    }
    let enabled = bool_value(update.get("enabled"), "Phone direction keepAwakeUpdate enabled")?;
    let mut keep_awake_update = Object::new();
    keep_awake_update.insert("enabled", enabled.into());
    keep_awake_update.insert("confirmedForeground", true.into());

    let bot_spending = parse_bot_spending_list(record.get("botSpending").unwrap_or(&Value::Null))?;
    let rows = bot_spending.get("bots").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let Some(period_start) = bot_spending.get("periodStart").and_then(Value::as_str) else {
        return fail("Phone direction botSpending must carry a period and at least one Bot.");
    };
    if rows.is_empty() {
        return fail("Phone direction botSpending must carry a period and at least one Bot.");
    }
    if rows.iter().any(|row| row.get("periodStart").and_then(Value::as_str) != Some(period_start)) {
        return fail("Phone direction botSpending rows share the list's period.");
    }
    let workspace_artifacts = parse_workspace_artifact_list(record.get("workspaceArtifacts").unwrap_or(&Value::Null))?;
    let artifacts = workspace_artifacts.get("artifacts").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    if artifacts.is_empty() {
        return fail("Phone direction workspaceArtifacts must list a page.");
    }
    let mut previous: Option<i64> = None;
    for artifact in artifacts {
        let updated_at = artifact.get("updatedAt").and_then(Value::as_str).unwrap_or_default();
        let time = parse_rfc3339(updated_at, "Workspace artifact updatedAt")?;
        if previous.is_some_and(|previous| time > previous) {
            return fail("Phone direction workspaceArtifacts are newest first.");
        }
        previous = Some(time);
    }

    let mut out = Object::new();
    out.insert("capabilities", aiden_json::json!(["bot:last-active", "bot:memory-text"]));
    out.insert("botSummary", bot_summary);
    out.insert("memoryUpdate", memory_update);
    out.insert("keepAwake", keep_awake);
    out.insert("keepAwakeUpdate", Value::Object(keep_awake_update));
    out.insert("keepAwakeUnsupported", keep_awake_unsupported);
    out.insert("botSpending", bot_spending);
    out.insert("workspaceArtifacts", workspace_artifacts);
    Ok(Value::Object(out))
}
