//! Scheduled task trigger parsing, validation, formatting, and private-address checks.
//!
//! 1:1 port of `renderer/shared/scheduled-task-trigger.ts`.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::tz::validate_timezone;

/// Codemode zero-token check bounds (`SCHEDULED_TASK_CODEMODE_LIMITS`).
pub const CODEMODE_MAX_CODE_CHARS: usize = 32_000;
pub const CODEMODE_MAX_ARGS_BYTES: usize = 16 * 1024;
pub const CODEMODE_MAX_STATE_BYTES: usize = 32 * 1024;
pub const CODEMODE_MAX_OUTPUT_BYTES: usize = 32 * 1024;
pub const CODEMODE_MAX_WAKE_PROMPT_CHARS: usize = 24_000;
pub const CODEMODE_MAX_TOOL_CALLS: usize = 32;
pub const CODEMODE_TIMEOUT_MS: u64 = 30_000;
pub const CODEMODE_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
pub const CODEMODE_MIN_EVERY_SECONDS: u32 = 15;
pub const CODEMODE_MAX_EVERY_SECONDS: u32 = 3_600;
pub const CODEMODE_MIN_EVERY_MINUTES: u32 = 1;

/// One-shot and expiry horizon limits (`SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs`, up to 1 year ahead).
pub const SCHEDULED_TASK_MAX_HORIZON_MS: i64 = 366 * 24 * 60 * 60_000;

/// What a connected-app task without a bound source shows.
pub const TASK_CONNECTOR_NEEDS_SOURCE: &str = "Needs its source: open the task, choose Find sources and save it.";

/// Watch intervals offered by the editor (minutes).
pub const SCHEDULED_TASK_WATCH_INTERVALS: [u32; 9] = [5, 10, 15, 30, 60, 120, 360, 720, 1_440];
/// Allowed intervals for connected-app checks (minutes).
pub const SCHEDULED_TASK_CONNECTOR_INTERVALS: [u32; 3] = [15, 30, 60];

pub const WATCH_MIN_MINUTES: u32 = 5;
pub const WATCH_MAX_MINUTES: u32 = 1_440;
pub const LINK_MIN_GAP_MINUTES: u32 = 1;
pub const LINK_MAX_GAP_MINUTES: u32 = 60;
pub const LINK_MAX_FILTERS: usize = 5;
pub const LINK_MAX_INCLUDE_FIELDS: usize = 10;
pub const LINK_MAX_PATH_CHARS: usize = 200;
pub const LINK_BODY_BYTES: usize = 256 * 1024;
pub const LINK_CALLS_PER_MINUTE: usize = 60;
pub const LINK_BATCH: usize = 20;
pub const LINK_LOG_LIMIT: usize = 50;
pub const LINK_PREVIEW_BYTES: usize = 2 * 1024;
pub const LINK_PAYLOAD_CHARS: usize = 4_000;
pub const TRIGGER_MIN_GAP_MS: i64 = 5 * 60_000;
pub const TRIGGER_PER_DAY_LIMIT: usize = 48;
pub const TRIGGER_RUNNING_OVERALL_LIMIT: usize = 4;
pub const TRIGGER_CHECK_STATE_BYTES: usize = 8 * 1024;
pub const TRIGGER_EVENT_TEXT_CHARS: usize = 24_000;

/// Watch trigger source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ScheduledTaskWatchSource {
    Url {
        url: String,
    },
    Script {
        script: String,
    },
    Codemode {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Value>,
    },
}

/// Optional zero-token JS codemode pre-check gate attached to a cron LLM task or Bot cron routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskCodemodePrecheck {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
}

/// Result of a dry-run test of a codemode watch check, MCP event filter, or pre-check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskCodemodeTestResult {
    pub ok: bool,
    pub would_wake: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    pub logs: Vec<String>,
    pub tool_calls: Vec<String>,
    pub approved_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ScheduledTaskCodemodeTestResult {
    /// A check that never ran.
    pub(crate) fn refused(error: String) -> Self {
        Self {
            ok: false,
            would_wake: false,
            wake_prompt: None,
            wake_summary: None,
            next_state: None,
            done: None,
            logs: Vec::new(),
            tool_calls: Vec::new(),
            approved_tools: Vec::new(),
            digest: None,
            duration_ms: 0,
            error: Some(error),
        }
    }
}

/// Filter on a webhook/link trigger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskLinkFilter {
    pub path: String,
    pub equals: String,
}

/// Display labels for a connected-app trigger source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskConnectorSourceLabels {
    pub provider_label: String,
    pub account_label: String,
    pub resource_label: String,
}

/// Condition for a connected-app trigger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ConnectorWatchCondition {
    #[serde(rename_all = "camelCase")]
    Email {
        unread_only: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Calendar { look_ahead_minutes: u32, timezone: String },
}

/// Trigger that starts a scheduled task without a cron schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ScheduledTaskTrigger {
    #[serde(rename_all = "camelCase")]
    Watch {
        source: ScheduledTaskWatchSource,
        every_minutes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_seconds: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_proposed: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Webhook {
        gap_minutes: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        signature_header: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        filters: Option<Vec<ScheduledTaskLinkFilter>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dedupe_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        include_fields: Option<Vec<String>>,
    },
    #[serde(rename_all = "camelCase")]
    Connector {
        every_minutes: u32,
        condition: ConnectorWatchCondition,
        source: ScheduledTaskConnectorSourceLabels,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_choice_id: Option<String>,
    },
    #[serde(rename = "mcp_event", rename_all = "camelCase")]
    McpEvent {
        server_id: String,
        event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource_uri: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Map<String, Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

/// Validate a single `.aiden/scripts` script filename.
pub fn validate_script_name(script: &str) -> Result<String, String> {
    let has_ctrl = script.chars().any(|c| (c as u32) < 32 || (c as u32) == 127);
    let lower = script.to_ascii_lowercase();
    let secret_ext = [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"].iter().any(|ext| lower.ends_with(ext));
    if script.is_empty()
        || script != script.trim()
        || has_ctrl
        || script.starts_with('.')
        || secret_ext
        || script.len() > 255
        || script == "."
        || script == ".."
        || script.contains('/')
        || script.contains('\\')
        || script.contains('\0')
    {
        return Err("Script must be a single file name from an allowed .aiden/scripts folder.".to_owned());
    }
    Ok(script.to_owned())
}

fn valid_json_path(value: &Value) -> Option<String> {
    let raw = value.as_str()?.trim();
    if raw.is_empty() || raw.len() > LINK_MAX_PATH_CHARS {
        return None;
    }
    for part in raw.split('.') {
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'@' | b'-'))
            || matches!(part, "__proto__" | "constructor" | "prototype")
        {
            return None;
        }
    }
    Some(raw.to_owned())
}

fn valid_label(value: Option<&Value>, limit: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.is_empty() || aiden_core::utf16_len(text) > limit || text.contains('\0') {
        return None;
    }
    Some(text.to_owned())
}

fn is_choice_uuid(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r"(?i)^[a-f0-9]{8}-[a-f0-9]{4}-[1-8][a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$")
            .expect("valid uuid regex")
    });
    re.is_match(s)
}

/// Validate a watch URL (`https:` anywhere, `http:` only for loopback).
pub fn parse_watch_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2_048 {
        return None;
    }
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "https" && scheme_lower != "http" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| format!("{h}]"))?
    } else {
        authority.split(':').next().unwrap_or("").to_owned()
    };
    if host.is_empty() {
        return None;
    }
    if scheme_lower == "http" {
        let host_lower = host.to_ascii_lowercase();
        let loopback = host_lower == "localhost"
            || host_lower == "127.0.0.1"
            || host_lower == "[::1]"
            || host_lower.starts_with("127.");
        if !loopback {
            return None;
        }
    }
    Some(trimmed.to_owned())
}

/// Strictly parse and validate a [`ScheduledTaskTrigger`] from JSON.
pub fn parse_scheduled_task_trigger(value: &Value) -> Result<ScheduledTaskTrigger, String> {
    let Some(record) = value.as_object() else {
        return Err("Invalid task trigger.".to_owned());
    };
    match record.get("kind").and_then(Value::as_str) {
        Some("webhook") => parse_link_trigger(record),
        Some("connector") => parse_connector_trigger(record),
        Some("mcp_event") => parse_mcp_event_trigger(record),
        Some("watch") => parse_watch_trigger(record),
        _ => Err("Invalid task trigger.".to_owned()),
    }
}

fn bounded_json_args(value: Option<&Value>, limit_bytes: usize, error_message: &str) -> Result<Option<Value>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let encoded = serde_json::to_string(value).map_err(|_| error_message.to_owned())?;
    if encoded.len() > limit_bytes {
        return Err(error_message.to_owned());
    }
    let cloned: Value = serde_json::from_str(&encoded).map_err(|_| error_message.to_owned())?;
    Ok(Some(cloned))
}

fn validate_codemode_code(value: Option<&Value>) -> Result<String, String> {
    let Some(code) = value.and_then(Value::as_str) else {
        return Err("Provide JavaScript code for the check.".to_owned());
    };
    if code.trim().is_empty() || aiden_core::utf16_len(code) > CODEMODE_MAX_CODE_CHARS {
        return Err(format!("Check code must be between 1 and {CODEMODE_MAX_CODE_CHARS} characters."));
    }
    if code.contains('\0') {
        return Err("Check code cannot contain null bytes.".to_owned());
    }
    Ok(code.to_owned())
}

/// Strict parser for an optional zero-token codemode pre-check attached to a cron task.
pub fn parse_scheduled_task_precheck(value: &Value) -> Result<ScheduledTaskCodemodePrecheck, String> {
    let Some(record) = value.as_object() else {
        return Err("Invalid task trigger.".to_owned());
    };
    if !record.keys().all(|k| matches!(k.as_str(), "code" | "args")) {
        return Err("Invalid task trigger.".to_owned());
    }
    let code = validate_codemode_code(record.get("code"))?;
    let args =
        bounded_json_args(record.get("args"), CODEMODE_MAX_ARGS_BYTES, "Check arguments must be JSON under 16 KB.")?;
    Ok(ScheduledTaskCodemodePrecheck { code, args })
}

fn parse_mcp_event_trigger(record: &serde_json::Map<String, Value>) -> Result<ScheduledTaskTrigger, String> {
    const ALLOWED: &[&str] = &["kind", "serverId", "event", "resourceUri", "args", "code"];
    if !record.keys().all(|k| ALLOWED.contains(&k.as_str())) {
        return Err("Invalid task trigger.".to_owned());
    }
    let server_id = valid_label(record.get("serverId"), 160)
        .ok_or_else(|| "Choose a connected MCP server for this event trigger.".to_owned())?;
    let event = valid_label(record.get("event"), 200)
        .ok_or_else(|| "Name the MCP event or notification to listen for.".to_owned())?;
    let resource_uri = match record.get("resourceUri") {
        None => None,
        Some(v) => Some(
            valid_label(Some(v), 2_000)
                .ok_or_else(|| "Resource URI must be a non-empty string under 2,000 characters.".to_owned())?,
        ),
    };
    let args = match record.get("args") {
        None => None,
        Some(v) => {
            let parsed = bounded_json_args(
                Some(v),
                CODEMODE_MAX_ARGS_BYTES,
                "Event trigger arguments must be a JSON object under 16 KB.",
            )?;
            match parsed {
                Some(Value::Object(map)) => Some(map),
                _ => return Err("Event trigger arguments must be a JSON object.".to_owned()),
            }
        }
    };
    let code = match record.get("code") {
        None => None,
        Some(v) => Some(validate_codemode_code(Some(v))?),
    };
    Ok(ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, args, code })
}

fn parse_link_trigger(record: &serde_json::Map<String, Value>) -> Result<ScheduledTaskTrigger, String> {
    const ALLOWED: &[&str] = &["kind", "gapMinutes", "signatureHeader", "filters", "dedupePath", "includeFields"];
    if !record.keys().all(|k| ALLOWED.contains(&k.as_str())) {
        return Err("Invalid task trigger.".to_owned());
    }
    let gap = record
        .get("gapMinutes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&g| (LINK_MIN_GAP_MINUTES..=LINK_MAX_GAP_MINUTES).contains(&g))
        .ok_or_else(|| "A link runs the task at most once every 1 to 60 minutes.".to_owned())?;

    let signature_header = match record.get("signatureHeader") {
        None => None,
        Some(v) => {
            let h = v.as_str().unwrap_or("").trim().to_ascii_lowercase();
            let ok = !h.is_empty()
                && h.len() <= 64
                && h.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !matches!(h.as_str(), "host" | "content-type" | "content-length" | "authorization" | "cookie");
            if !ok {
                return Err("Name the header that carries the signature, like x-signature-256.".to_owned());
            }
            Some(h)
        }
    };

    let filters = match record.get("filters") {
        None => None,
        Some(v) => {
            let Some(arr) = v.as_array() else {
                return Err(format!("A link has at most {LINK_MAX_FILTERS} filters."));
            };
            if arr.len() > LINK_MAX_FILTERS {
                return Err(format!("A link has at most {LINK_MAX_FILTERS} filters."));
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(row) = item.as_object() else {
                    return Err("Invalid task trigger.".to_owned());
                };
                if row.len() != 2 {
                    return Err("Invalid task trigger.".to_owned());
                }
                let Some(equals) = row.get("equals").and_then(Value::as_str) else {
                    return Err("Invalid task trigger.".to_owned());
                };
                if aiden_core::utf16_len(equals) > 500 {
                    return Err("Invalid task trigger.".to_owned());
                }
                let path = row
                    .get("path")
                    .and_then(valid_json_path)
                    .ok_or_else(|| "A filter names a field like action or pull_request.state.".to_owned())?;
                out.push(ScheduledTaskLinkFilter { path, equals: equals.to_owned() });
            }
            if out.is_empty() { None } else { Some(out) }
        }
    };

    let dedupe_path = match record.get("dedupePath") {
        None => None,
        Some(v) => {
            Some(valid_json_path(v).ok_or_else(|| "The repeat check names a field like delivery.id.".to_owned())?)
        }
    };

    let include_fields = match record.get("includeFields") {
        None => None,
        Some(v) => {
            let Some(arr) = v.as_array() else {
                return Err(format!("A link passes at most {LINK_MAX_INCLUDE_FIELDS} fields."));
            };
            if arr.len() > LINK_MAX_INCLUDE_FIELDS {
                return Err(format!("A link passes at most {LINK_MAX_INCLUDE_FIELDS} fields."));
            }
            let mut seen = HashSet::new();
            let mut fields = Vec::new();
            for item in arr {
                let f = valid_json_path(item).ok_or_else(|| "Invalid task trigger.".to_owned())?;
                if seen.insert(f.clone()) {
                    fields.push(f);
                }
            }
            if fields.is_empty() { None } else { Some(fields) }
        }
    };

    Ok(ScheduledTaskTrigger::Webhook { gap_minutes: gap, signature_header, filters, dedupe_path, include_fields })
}

fn parse_connector_trigger(record: &serde_json::Map<String, Value>) -> Result<ScheduledTaskTrigger, String> {
    const ALLOWED: &[&str] = &["kind", "everyMinutes", "condition", "source", "sourceChoiceId"];
    if !record.keys().all(|k| ALLOWED.contains(&k.as_str())) {
        return Err("Invalid task trigger.".to_owned());
    }
    let every_minutes = record
        .get("everyMinutes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|m| SCHEDULED_TASK_CONNECTOR_INTERVALS.contains(m))
        .ok_or_else(|| "A connected app is checked every 15, 30 or 60 minutes.".to_owned())?;

    let cond_obj =
        record.get("condition").and_then(Value::as_object).ok_or_else(|| "Invalid task trigger.".to_owned())?;
    let condition = match cond_obj.get("kind").and_then(Value::as_str) {
        Some("email") => {
            if !cond_obj.keys().all(|k| matches!(k.as_str(), "kind" | "unreadOnly" | "sender" | "subject")) {
                return Err("Invalid task trigger.".to_owned());
            }
            let unread_only = cond_obj
                .get("unreadOnly")
                .and_then(Value::as_bool)
                .ok_or_else(|| "Invalid task trigger.".to_owned())?;
            let sender = match cond_obj.get("sender") {
                None => None,
                Some(Value::String(s)) if s.is_empty() => None,
                Some(v) => Some(
                    valid_label(Some(v), 200).ok_or_else(|| "A Mail filter is at most 200 characters.".to_owned())?,
                ),
            };
            let subject = match cond_obj.get("subject") {
                None => None,
                Some(Value::String(s)) if s.is_empty() => None,
                Some(v) => Some(
                    valid_label(Some(v), 200).ok_or_else(|| "A Mail filter is at most 200 characters.".to_owned())?,
                ),
            };
            ConnectorWatchCondition::Email { unread_only, sender, subject }
        }
        Some("calendar") => {
            let mut keys: Vec<&str> = cond_obj.keys().map(String::as_str).collect();
            keys.sort_unstable();
            if keys != ["kind", "lookAheadMinutes", "timezone"] {
                return Err("Invalid task trigger.".to_owned());
            }
            let ahead = cond_obj
                .get("lookAheadMinutes")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&m| (15..=1_440).contains(&m))
                .ok_or_else(|| "Look ahead between 15 minutes and one day.".to_owned())?;
            let tz_raw = valid_label(cond_obj.get("timezone"), 120)
                .ok_or_else(|| "Choose a valid time zone for the calendar.".to_owned())?;
            let timezone =
                validate_timezone(&tz_raw).map_err(|_| "Choose a valid time zone for the calendar.".to_owned())?;
            ConnectorWatchCondition::Calendar { look_ahead_minutes: ahead, timezone }
        }
        _ => return Err("Invalid task trigger.".to_owned()),
    };

    let src_obj = record
        .get("source")
        .and_then(Value::as_object)
        .ok_or_else(|| "Find a source for this task first.".to_owned())?;
    let mut src_keys: Vec<&str> = src_obj.keys().map(String::as_str).collect();
    src_keys.sort_unstable();
    if src_keys != ["accountLabel", "providerLabel", "resourceLabel"] {
        return Err("Invalid task trigger.".to_owned());
    }
    let provider_label =
        valid_label(src_obj.get("providerLabel"), 120).ok_or_else(|| "Invalid task trigger.".to_owned())?;
    let account_label =
        valid_label(src_obj.get("accountLabel"), 120).ok_or_else(|| "Invalid task trigger.".to_owned())?;
    let resource_label =
        valid_label(src_obj.get("resourceLabel"), 120).ok_or_else(|| "Invalid task trigger.".to_owned())?;

    let source_choice_id = match record.get("sourceChoiceId") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or_else(|| "Invalid task trigger.".to_owned())?;
            if !is_choice_uuid(s) {
                return Err("Invalid task trigger.".to_owned());
            }
            Some(s.to_ascii_lowercase())
        }
    };

    Ok(ScheduledTaskTrigger::Connector {
        every_minutes,
        condition,
        source: ScheduledTaskConnectorSourceLabels { provider_label, account_label, resource_label },
        source_choice_id,
    })
}

fn parse_watch_trigger(record: &serde_json::Map<String, Value>) -> Result<ScheduledTaskTrigger, String> {
    if !record
        .keys()
        .all(|k| matches!(k.as_str(), "kind" | "source" | "everyMinutes" | "everySeconds" | "agentProposed"))
    {
        return Err("Invalid task trigger.".to_owned());
    }
    let agent_proposed = match record.get("agentProposed") {
        None => None,
        Some(Value::Bool(true)) => Some(true),
        _ => return Err("Invalid task trigger.".to_owned()),
    };
    let src = record.get("source").and_then(Value::as_object).ok_or_else(|| "Invalid task trigger.".to_owned())?;
    if src.get("type").and_then(Value::as_str) == Some("codemode") {
        if !src.keys().all(|k| matches!(k.as_str(), "type" | "code" | "args")) {
            return Err("Invalid task trigger.".to_owned());
        }
        let code = validate_codemode_code(src.get("code"))?;
        let args =
            bounded_json_args(src.get("args"), CODEMODE_MAX_ARGS_BYTES, "Check arguments must be JSON under 16 KB.")?;
        let every_seconds = match record.get("everySeconds") {
            None => None,
            Some(v) => {
                let secs = v
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&s| (CODEMODE_MIN_EVERY_SECONDS..=CODEMODE_MAX_EVERY_SECONDS).contains(&s))
                    .ok_or_else(|| {
                        format!(
                            "A codemode watch interval in seconds must be between {CODEMODE_MIN_EVERY_SECONDS} and {CODEMODE_MAX_EVERY_SECONDS}."
                        )
                    })?;
                Some(secs)
            }
        };
        let every_minutes = record
            .get("everyMinutes")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&m| (CODEMODE_MIN_EVERY_MINUTES..=WATCH_MAX_MINUTES).contains(&m))
            .ok_or_else(|| {
                format!("A codemode watch checks every {CODEMODE_MIN_EVERY_MINUTES} to {WATCH_MAX_MINUTES} minutes.")
            })?;
        return Ok(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code, args },
            every_minutes,
            every_seconds,
            agent_proposed: None,
        });
    }
    if record.contains_key("everySeconds") {
        return Err("Sub-minute intervals are only supported for zero-token codemode watches.".to_owned());
    }
    let every_minutes = record
        .get("everyMinutes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&m| (WATCH_MIN_MINUTES..=WATCH_MAX_MINUTES).contains(&m))
        .ok_or_else(|| format!("A watch checks every {WATCH_MIN_MINUTES} to {WATCH_MAX_MINUTES} minutes."))?;
    if src.len() != 2 {
        return Err("Invalid task trigger.".to_owned());
    }
    match src.get("type").and_then(Value::as_str) {
        Some("url") => {
            let url = src
                .get("url")
                .and_then(Value::as_str)
                .and_then(parse_watch_url)
                .ok_or_else(|| "Watch an https address, or http only on this computer.".to_owned())?;
            Ok(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Url { url },
                every_minutes,
                every_seconds: None,
                agent_proposed,
            })
        }
        Some("script") => {
            let raw = src
                .get("script")
                .and_then(Value::as_str)
                .ok_or_else(|| "Choose one script file from an .aiden/scripts folder.".to_owned())?;
            let script = validate_script_name(raw)
                .map_err(|_| "Choose one script file from an .aiden/scripts folder.".to_owned())?;
            Ok(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Script { script },
                every_minutes,
                every_seconds: None,
                agent_proposed: None,
            })
        }
        _ => Err("Invalid task trigger.".to_owned()),
    }
}

/// Format a watch interval in minutes as human text (`"15 min"`, `"1 hour"`, `"2 hours"`, `"1 day"`).
pub fn format_watch_interval(minutes: u32) -> String {
    if minutes == 1_440 {
        return "day".to_owned();
    }
    if minutes >= 60 && minutes.is_multiple_of(60) {
        let hours = minutes / 60;
        return if hours == 1 { "hour".to_owned() } else { format!("{hours} hours") };
    }
    format!("{minutes} min")
}

fn shortened(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(limit.saturating_sub(1)).collect();
        s.push('\u{2026}');
        s
    }
}

/// `watchAddressLabel(url, { scheme: false, query: false, pathChars })`: the whole host (so a
/// look-alike name can't hide behind a cut), then the path shortened.
fn watch_address_label(value: &str, path_chars: usize) -> String {
    let Some((scheme, rest)) = value.split_once("://") else {
        return shortened(value, 120);
    };
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return shortened(value, 120);
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host).to_ascii_lowercase();
    if host.is_empty() {
        return shortened(value, 120);
    }
    let after = &rest[end..];
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    let path = &after[..path_end];
    let path = if path.is_empty() || path == "/" { "" } else { path };
    format!("{host}{}", shortened(path, path_chars))
}

/// Human-readable trigger summary shown on a task row instead of its cron cadence.
pub fn format_scheduled_task_trigger_label(trigger: &ScheduledTaskTrigger) -> String {
    match trigger {
        ScheduledTaskTrigger::Webhook { gap_minutes, filters, .. } => {
            let filtered = if filters.as_ref().is_some_and(|f| !f.is_empty()) { ", when it matches" } else { "" };
            format!("When its link is called{filtered} (at most every {})", format_watch_interval(*gap_minutes))
        }
        ScheduledTaskTrigger::Connector { every_minutes, condition, source, .. } => {
            let every = format_watch_interval(*every_minutes);
            let where_label = shortened(&source.resource_label, 60);
            match condition {
                ConnectorWatchCondition::Email { .. } => {
                    format!("Every {every}, when {where_label} gets new mail")
                }
                ConnectorWatchCondition::Calendar { .. } => {
                    format!("Every {every}, when {where_label} has events coming up")
                }
            }
        }
        ScheduledTaskTrigger::McpEvent { server_id, event, code, .. } => {
            let target = shortened(&format!("{server_id} ({event})"), 60);
            if code.is_some() {
                format!("On MCP event {target} (JS filtered)")
            } else {
                format!("On MCP event {target}")
            }
        }
        ScheduledTaskTrigger::Watch { source, every_minutes, every_seconds, .. } => {
            if matches!(source, ScheduledTaskWatchSource::Codemode { .. }) {
                let every = match *every_seconds {
                    Some(secs) if secs < 60 => format!("{secs}s"),
                    Some(secs) if secs.is_multiple_of(60) => format_watch_interval(secs / 60),
                    Some(secs) => format!("{secs}s"),
                    None => format_watch_interval(*every_minutes),
                };
                return format!("Every {every}, via JS codemode check");
            }
            let every = format_watch_interval(*every_minutes);
            match source {
                ScheduledTaskWatchSource::Url { url } => {
                    format!("Every {every}, when {} changes", watch_address_label(url, 40))
                }
                ScheduledTaskWatchSource::Script { script } => {
                    format!("Every {every}, when {} prints something", shortened(script, 60))
                }
                ScheduledTaskWatchSource::Codemode { .. } => unreachable!(),
            }
        }
    }
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_ipv4(v4);
    }
    let segs = ip.segments();
    // IPv4-compatible ::a.b.c.d
    if segs[0..6] == [0, 0, 0, 0, 0, 0] {
        let v4 =
            Ipv4Addr::new((segs[6] >> 8) as u8, (segs[6] & 0xff) as u8, (segs[7] >> 8) as u8, (segs[7] & 0xff) as u8);
        return is_private_ipv4(v4);
    }
    // NAT64 64:ff9b::/96 and local-use 64:ff9b:1::/48
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        if segs[2] == 1 {
            return true;
        }
        if segs[2..6] == [0, 0, 0, 0] {
            let v4 = Ipv4Addr::new(
                (segs[6] >> 8) as u8,
                (segs[6] & 0xff) as u8,
                (segs[7] >> 8) as u8,
                (segs[7] & 0xff) as u8,
            );
            return is_private_ipv4(v4);
        }
    }
    // ULA fc00::/7, link-local fe80::/10, site-local fec0::/10, multicast ff00::/8, docs 2001:db8::/32
    (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || (segs[0] & 0xff00) == 0xff00
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
}

/// Whether an IP address string is loopback, private, link-local, reserved, or multicast.
pub fn is_private_ip_address(value: &str) -> bool {
    let trimmed = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(value);
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => is_private_ipv4(v4),
        Ok(IpAddr::V6(v6)) => is_private_ipv6(v6),
        Err(_) => trimmed.contains(':'),
    }
}

/// Whether a watch URL targets this computer or a private network.
pub fn is_private_watch_address(value: &str) -> bool {
    let Some((_, rest)) = value.split_once("://") else {
        return true;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_raw = if authority.starts_with('[') {
        match authority.split(']').next() {
            Some(h) => format!("{h}]"),
            None => return true,
        }
    } else {
        authority.split(':').next().unwrap_or("").to_owned()
    };
    let host = host_raw.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host.is_empty() || host == "localhost" {
        return true;
    }
    static LOCAL_RE: OnceLock<Regex> = OnceLock::new();
    let local_re = LOCAL_RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r"\.(?:localhost|local|internal|home\.arpa|lan|home|corp|intranet|private|localdomain|box|router)$")
            .expect("valid local-name regex")
    });
    if local_re.is_match(host) {
        return true;
    }
    if host.starts_with('[') && host.ends_with(']') {
        return is_private_ip_address(host);
    }
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return match host.parse::<Ipv4Addr>() {
            Ok(v4) => is_private_ipv4(v4),
            Err(_) => true,
        };
    }
    !host.contains('.')
}
