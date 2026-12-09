//! Remote scheduled-task approval card projection and wire validator (contract rev 39).
//!
//! 1:1 port of `main/services/aiden-remote-approval-schedule.ts`.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::presentation::{format_scheduled_task_cadence, scheduled_task_enabled_after_approval};

/// Longest instructions or script a phone card shows (UTF-16 code units, matching JS `.length`).
pub const AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT: usize = 2_000;
pub const AIDEN_REMOTE_APPROVAL_SCHEDULE_CADENCE_LIMIT: usize = 200;

const NAME_LIMIT: usize = 120;
const TIMEZONE_LIMIT: usize = 120;
const WORKSPACE_NAME_LIMIT: usize = 120;
const PROVIDER_NAME_LIMIT: usize = 120;
const MODEL_NAME_LIMIT: usize = 120;
const MCP_SERVER_LIMIT: usize = 16;
const MCP_SERVER_NAME_LIMIT: usize = 120;

const ACTIONS: [&str; 6] = ["create", "update", "pause", "resume", "remove", "run_now"];

/// Display-only facts for a scheduled-task approval card on a phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteApprovalSchedule {
    pub action: String,
    pub name: String,
    pub cadence: String,
    pub timezone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    pub mode: String,
    pub permission: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    pub connectors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    pub notify: bool,
    pub enabled: bool,
    pub scheduler_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

fn has_unsafe_approval_char(s: &str, multiline: bool) -> bool {
    s.chars().any(|ch| {
        let cp = ch as u32;
        if multiline && (ch == '\n' || ch == '\r' || ch == '\t') {
            return false;
        }
        cp <= 0x1f || (0x7f..=0x9f).contains(&cp) || (0x202a..=0x202e).contains(&cp) || (0x2066..=0x2069).contains(&cp)
    })
}

/// Safe non-empty approval text validator (mirrors `safeApprovalText` in `renderer/shared/assistant.ts`).
pub fn safe_approval_text(value: &Value, limit: usize, multiline: bool) -> Option<String> {
    let s = value.as_str()?;
    let trimmed = s.trim();
    if trimmed.is_empty() || s.encode_utf16().count() > limit || has_unsafe_approval_char(s, multiline) {
        return None;
    }
    Some(s.to_owned())
}

/// Shorten to UTF-16 code unit limit without splitting a surrogate pair.
fn shortened_utf16(value: &str) -> (String, bool) {
    let utf16_len = value.encode_utf16().count();
    if utf16_len <= AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT {
        return (value.to_owned(), false);
    }
    let mut count = 0usize;
    let mut out = String::new();
    for ch in value.chars() {
        let units = ch.len_utf16();
        if count + units > AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT {
            break;
        }
        out.push(ch);
        count += units;
    }
    (out.trim_end().to_owned(), true)
}

fn format_epoch_ms_rfc3339(ms: i64) -> Option<String> {
    let secs = ms.div_euclid(1_000);
    let rem_ms = ms.rem_euclid(1_000) as u32;
    let dt = OffsetDateTime::from_unix_timestamp(secs).ok()?;
    let y = dt.year();
    let m = dt.month() as u8;
    let d = dt.day();
    let hh = dt.hour();
    let mm = dt.minute();
    let ss = dt.second();
    Some(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{rem_ms:03}Z"))
}

fn valid_rfc3339_utc(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?Z$").expect("valid rfc3339 regex")
    });
    re.is_match(s) && OffsetDateTime::parse(s, &Rfc3339).is_ok()
}

/// Build the phone card for a scheduled-task or assistant-automation approval, or `None`.
pub fn approval_schedule_card(value: &Value) -> Option<AidenRemoteApprovalSchedule> {
    let obj = value.as_object()?;
    let kind = obj.get("kind")?.as_str()?;
    let action = obj.get("action")?.as_str()?;
    if kind == "assistant-automation" {
        if action != "create" {
            return None;
        }
    } else if kind != "scheduled-task" {
        return None;
    }
    if !ACTIONS.contains(&action) {
        return None;
    }

    let mode = obj.get("mode")?.as_str()?;
    if mode != "llm" && mode != "script" {
        return None;
    }
    let permission = obj.get("permission")?.as_str()?;
    if permission != "read-only" && permission != "full" {
        return None;
    }
    let name = safe_approval_text(obj.get("name")?, NAME_LIMIT, false)?;
    let cron = obj.get("cron")?.as_str()?;
    let timezone = safe_approval_text(obj.get("timezone")?, TIMEZONE_LIMIT, false)?;
    let notify = obj.get("notify")?.as_bool()?;
    let scheduler_enabled = obj.get("schedulerEnabled")?.as_bool()?;
    let raw_enabled =
        if kind == "assistant-automation" { Some(true) } else { obj.get("enabled").and_then(Value::as_bool) };
    let enabled = scheduled_task_enabled_after_approval(action, raw_enabled);

    let workspace_id = obj.get("workspaceId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let workspace_name = match obj.get("workspaceName") {
        None | Some(Value::Null) => None,
        Some(v) => Some(safe_approval_text(v, WORKSPACE_NAME_LIMIT, false)?),
    };
    let mcp_ids = obj.get("mcpServerIds").and_then(Value::as_array)?;
    let mcp_names_arr = obj.get("mcpServerNames").and_then(Value::as_array)?;
    if mcp_ids.len() != mcp_names_arr.len() || mcp_names_arr.len() > MCP_SERVER_LIMIT {
        return None;
    }
    // Project task and connectors are mutually exclusive.
    if workspace_id.is_some() && !mcp_ids.is_empty() {
        return None;
    }
    let mut connectors = Vec::with_capacity(mcp_names_arr.len());
    for item in mcp_names_arr {
        connectors.push(safe_approval_text(item, MCP_SERVER_NAME_LIMIT, false)?);
    }

    let provider_name = if mode == "llm" {
        match obj.get("providerName") {
            None | Some(Value::Null) => None,
            Some(v) => Some(safe_approval_text(v, PROVIDER_NAME_LIMIT, false)?),
        }
    } else {
        None
    };
    let model_name = if mode == "llm" {
        match obj.get("modelName") {
            None | Some(Value::Null) => None,
            Some(v) => Some(safe_approval_text(v, MODEL_NAME_LIMIT, false)?),
        }
    } else {
        None
    };

    let raw_body = if mode == "script" {
        obj.get("script").and_then(Value::as_str)
    } else {
        obj.get("prompt").and_then(Value::as_str)
    };
    if let Some(b) = raw_body
        && has_unsafe_approval_char(b, true)
    {
        return None;
    }
    let (body_text, truncated) = match raw_body.filter(|s| !s.trim().is_empty()) {
        Some(b) => {
            let (s, t) = shortened_utf16(b);
            (Some(s), if t { Some(true) } else { None })
        }
        None => (None, None),
    };

    let next_run_ms = obj.get("nextRunAt").and_then(Value::as_i64).unwrap_or(0);
    let runs_on_its_own = enabled && scheduler_enabled && action != "remove" && next_run_ms > 0;
    let next_run_at = if runs_on_its_own { format_epoch_ms_rfc3339(next_run_ms) } else { None };

    let raw_cadence = format_scheduled_task_cadence(cron, &timezone);
    let cadence: String = raw_cadence.trim().chars().take(AIDEN_REMOTE_APPROVAL_SCHEDULE_CADENCE_LIMIT).collect();
    let cadence = if cadence.is_empty() { "Custom schedule".to_owned() } else { cadence };

    let card = AidenRemoteApprovalSchedule {
        action: action.to_owned(),
        name,
        cadence,
        timezone,
        next_run_at,
        mode: mode.to_owned(),
        permission: permission.to_owned(),
        workspace_name,
        connectors,
        provider_name,
        model_name,
        notify,
        enabled,
        scheduler_enabled,
        prompt: if mode == "llm" { body_text.clone() } else { None },
        script: if mode == "script" { body_text } else { None },
        truncated,
    };

    let as_val = serde_json::to_value(&card).ok()?;
    parse_aiden_remote_approval_schedule(&as_val).ok()
}

/// Wire validator for `AidenRemoteApprovalSchedule`: exact keys, bounded safe text.
pub fn parse_aiden_remote_approval_schedule(value: &Value) -> Result<AidenRemoteApprovalSchedule, String> {
    let Some(record) = value.as_object() else {
        return Err("Approval schedule must be an object.".to_owned());
    };
    const KEYS: &[&str] = &[
        "action",
        "name",
        "cadence",
        "timezone",
        "nextRunAt",
        "mode",
        "permission",
        "workspaceName",
        "connectors",
        "providerName",
        "modelName",
        "notify",
        "enabled",
        "schedulerEnabled",
        "prompt",
        "script",
        "truncated",
    ];
    let allowed: HashSet<&str> = KEYS.iter().copied().collect();
    for key in record.keys() {
        if !allowed.contains(key.as_str()) {
            return Err(format!("Approval schedule has unknown key {key}."));
        }
    }

    let action = record
        .get("action")
        .and_then(Value::as_str)
        .filter(|a| ACTIONS.contains(a))
        .ok_or_else(|| "Approval schedule action is invalid.".to_owned())?
        .to_owned();
    let mode = record
        .get("mode")
        .and_then(Value::as_str)
        .filter(|m| *m == "llm" || *m == "script")
        .ok_or_else(|| "Approval schedule mode is invalid.".to_owned())?
        .to_owned();
    let permission = record
        .get("permission")
        .and_then(Value::as_str)
        .filter(|p| *p == "read-only" || *p == "full")
        .ok_or_else(|| "Approval schedule permission is invalid.".to_owned())?
        .to_owned();

    let connectors_arr = record
        .get("connectors")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MCP_SERVER_LIMIT)
        .ok_or_else(|| "Approval schedule connectors are invalid.".to_owned())?;
    let mut connectors = Vec::with_capacity(connectors_arr.len());
    for item in connectors_arr {
        connectors.push(
            safe_approval_text(item, MCP_SERVER_NAME_LIMIT, false)
                .ok_or_else(|| "Approval schedule connectors are invalid.".to_owned())?,
        );
    }

    let next_run_at = opt_text(record, "nextRunAt", 40, false)?;
    if let Some(ts) = &next_run_at
        && !valid_rfc3339_utc(ts)
    {
        return Err("Approval schedule nextRunAt must be an RFC 3339 UTC date-time.".to_owned());
    }

    let llm = mode == "llm";
    let provider_name = opt_text(record, "providerName", PROVIDER_NAME_LIMIT, false)?;
    let model_name = opt_text(record, "modelName", MODEL_NAME_LIMIT, false)?;
    let prompt = opt_text(record, "prompt", AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT, true)?;
    let script = opt_text(record, "script", AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT, true)?;

    if (llm && script.is_some()) || (!llm && (prompt.is_some() || provider_name.is_some() || model_name.is_some())) {
        return Err("Approval schedule content does not match its mode.".to_owned());
    }

    let truncated = match record.get("truncated") {
        None => None,
        Some(Value::Bool(true)) if prompt.is_some() || script.is_some() => Some(true),
        _ => {
            return Err("Approval schedule truncated must be true and mark shortened content.".to_owned());
        }
    };

    let workspace_name = opt_text(record, "workspaceName", WORKSPACE_NAME_LIMIT, false)?;
    let name = req_text(record, "name", NAME_LIMIT, false)?;
    let cadence = req_text(record, "cadence", AIDEN_REMOTE_APPROVAL_SCHEDULE_CADENCE_LIMIT, false)?;
    let timezone = req_text(record, "timezone", TIMEZONE_LIMIT, false)?;
    let notify = req_bool(record, "notify")?;
    let enabled = req_bool(record, "enabled")?;
    let scheduler_enabled = req_bool(record, "schedulerEnabled")?;

    Ok(AidenRemoteApprovalSchedule {
        action,
        name,
        cadence,
        timezone,
        next_run_at,
        mode,
        permission,
        workspace_name,
        connectors,
        provider_name,
        model_name,
        notify,
        enabled,
        scheduler_enabled,
        prompt,
        script,
        truncated,
    })
}

fn req_text(record: &Map<String, Value>, key: &str, limit: usize, multiline: bool) -> Result<String, String> {
    record
        .get(key)
        .and_then(|v| safe_approval_text(v, limit, multiline))
        .ok_or_else(|| format!("Approval schedule {key} is invalid."))
}

fn opt_text(record: &Map<String, Value>, key: &str, limit: usize, multiline: bool) -> Result<Option<String>, String> {
    match record.get(key) {
        None => Ok(None),
        Some(v) => safe_approval_text(v, limit, multiline)
            .map(Some)
            .ok_or_else(|| format!("Approval schedule {key} is invalid.")),
    }
}

fn req_bool(record: &Map<String, Value>, key: &str) -> Result<bool, String> {
    record.get(key).and_then(Value::as_bool).ok_or_else(|| format!("Approval schedule {key} must be boolean."))
}
