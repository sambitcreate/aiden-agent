//! Strict IPC input parser for scheduled task creation/updates.
//!
//! 1:1 port of `main/handlers/scheduled-tasks-parse.ts`.

use serde_json::Value;

use crate::guard::validate_scheduled_mcp_server_ids;
use crate::trigger::{parse_scheduled_task_precheck, parse_scheduled_task_trigger};
use crate::types::{ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};

fn parse_optional_timestamp(value: Option<&Value>, label: &str) -> Result<Option<Option<i64>>, String> {
    match value {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(raw) => match raw.as_i64() {
            Some(ts) if ts >= 0 => Ok(Some(Some(ts))),
            _ => Err(format!("{label} must be a valid timestamp.")),
        },
    }
}

/// Require a non-empty string field.
pub fn required_string(value: Option<&Value>, name: &str) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Ok(s.to_owned()),
        _ => Err(format!("Expected a non-empty string for \"{name}\".")),
    }
}

/// Optional non-empty string field.
pub fn optional_string(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

/// Strictly parse an untrusted renderer/IPC scheduled task payload.
/// Never accepts `executionProfile` or `originChatId` from the renderer.
pub fn parse_scheduled_task_input(value: &Value) -> Result<ScheduledTaskInput, String> {
    let empty = serde_json::Map::new();
    let input = value.as_object().unwrap_or(&empty);

    let mode = match input.get("mode").and_then(Value::as_str) {
        Some("script") => ScheduledTaskMode::Script,
        Some("llm") => ScheduledTaskMode::Llm,
        _ => return Err("Invalid scheduled task mode.".to_owned()),
    };

    if input.contains_key("originChatId") {
        return Err("The chat a scheduled task posts into can't be set here.".to_owned());
    }

    let permission = if let Some(raw_perm) = input.get("permission") {
        match raw_perm.as_str().and_then(ScheduledTaskPermission::parse) {
            Some(p) => Some(p),
            None => return Err("Invalid scheduled task permission.".to_owned()),
        }
    } else {
        None
    };

    let trigger = match input.get("trigger") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(raw_trigger) => Some(Some(parse_scheduled_task_trigger(raw_trigger)?)),
    };
    let precheck = match input.get("precheck") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(raw_precheck) => Some(Some(parse_scheduled_task_precheck(raw_precheck)?)),
    };
    let run_at = parse_optional_timestamp(input.get("runAt"), "runAt")?;
    let expires_at = parse_optional_timestamp(input.get("expiresAt"), "expiresAt")?;

    let has_active_trigger = matches!(trigger, Some(Some(_)));
    let has_run_at = matches!(run_at, Some(Some(_)));
    let cron = if has_active_trigger || has_run_at {
        input.get("cron").and_then(Value::as_str).unwrap_or("").to_owned()
    } else {
        required_string(input.get("cron"), "cron")?
    };

    let mcp_server_ids = match input.get("mcpServerIds") {
        None => None,
        Some(Value::Array(arr)) => {
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err("Scheduled task MCP server IDs must be strings.".to_owned());
                };
                ids.push(s.to_owned());
            }
            validate_scheduled_mcp_server_ids(Some(&ids))?
        }
        Some(_) => {
            return Err("Scheduled tasks may use at most 16 MCP servers.".to_owned());
        }
    };

    Ok(ScheduledTaskInput {
        id: optional_string(input.get("id")),
        name: required_string(input.get("name"), "name")?,
        enabled: input.get("enabled").and_then(Value::as_bool),
        mode: Some(mode),
        cron,
        run_at,
        expires_at,
        timezone: optional_string(input.get("timezone")),
        workspace_id: optional_string(input.get("workspaceId")),
        provider_id: optional_string(input.get("providerId")),
        model: optional_string(input.get("model")),
        provider_fingerprint: None,
        prompt: optional_string(input.get("prompt")),
        script: optional_string(input.get("script")),
        script_selection: optional_string(input.get("scriptSelection")),
        script_binding: None,
        permission,
        mcp_server_ids,
        mcp_server_bindings: None,
        // Renderer can NEVER forge main-owned executionProfile.
        execution_profile: None,
        web_search_enabled: input.get("webSearchEnabled").and_then(Value::as_bool),
        origin_chat_id: None,
        trigger,
        precheck,
        codemode_binding: None,
        precheck_binding: None,
        bot_id: None,
        routine_schedule: None,
        source_proposal_id: None,
        wake_up: None,
        notify: input.get("notify").and_then(Value::as_bool),
        ..ScheduledTaskInput::default()
    })
}
