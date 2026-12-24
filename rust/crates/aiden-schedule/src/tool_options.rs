//! `schedule_task` tool enhancements (`M12`): `run_at`, `expires_at`, `precheck`,
//! codemode watches (`every_seconds`), and `mcp_event` triggers (`main/services/schedule-tool.ts`).

use serde_json::{Map, Value, json};

use crate::codemode::{CodemodeAstScanResult, create_scheduled_codemode_binding, scan_scheduled_codemode_ast};
use crate::tool::{ScheduleToolDependencies, selected_mcp_servers};
use crate::trigger::{
    SCHEDULED_TASK_MAX_HORIZON_MS, ScheduledTaskCodemodePrecheck, ScheduledTaskTrigger, ScheduledTaskWatchSource,
    parse_scheduled_task_precheck,
};
use crate::types::{ScheduledCodemodeBinding, ScheduledTask, ScheduledTaskMode};

/// Resolved enhanced options produced for `schedule_task` create/update.
#[derive(Debug, Clone, Default)]
pub(crate) struct ResolvedToolEnhancements {
    pub run_at: Option<Option<i64>>,
    pub effective_run_at: Option<i64>,
    pub expires_at: Option<Option<i64>>,
    pub precheck: Option<Option<ScheduledTaskCodemodePrecheck>>,
    pub codemode_binding: Option<ScheduledCodemodeBinding>,
    pub precheck_binding: Option<ScheduledCodemodeBinding>,
}

/// Whether `args` specifies any enhanced schedule field in an `update` action.
pub(crate) fn has_enhanced_update_field(args: &Value) -> bool {
    ["run_at", "expires_at", "precheck"].iter().any(|k| args.get(*k).is_some())
}

fn duration_unit_ms(unit: &str) -> Option<f64> {
    match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1_000.0),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60_000.0),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3_600_000.0),
        "d" | "day" | "days" => Some(86_400_000.0),
        "w" | "wk" | "wks" | "week" | "weeks" => Some(7.0 * 86_400_000.0),
        _ => None,
    }
}

fn parse_relative_duration_ms(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    let body = trimmed
        .strip_prefix("in ")
        .or_else(|| trimmed.strip_prefix("IN "))
        .or_else(|| trimmed.strip_prefix("In "))
        .or_else(|| trimmed.strip_prefix('+'))
        .unwrap_or(trimmed)
        .trim();
    if body.is_empty() {
        return None;
    }
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut total_ms = 0.0f64;
    let mut matched = 0usize;
    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b',') {
            pos += 1;
        }
        if body[pos..].len() >= 4 && body[pos..pos + 3].eq_ignore_ascii_case("and") && bytes[pos + 3].is_ascii_whitespace()
        {
            pos += 4;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
        }
        if pos >= bytes.len() {
            break;
        }
        let num_start = pos;
        let mut saw_dot = false;
        while pos < bytes.len() && (bytes[pos].is_ascii_digit() || (!saw_dot && bytes[pos] == b'.')) {
            if bytes[pos] == b'.' {
                saw_dot = true;
            }
            pos += 1;
        }
        if pos == num_start {
            return None;
        }
        let amount: f64 = body[num_start..pos].parse().ok()?;
        if !amount.is_finite() || amount <= 0.0 {
            return None;
        }
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let unit_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
            pos += 1;
        }
        if pos == unit_start {
            return None;
        }
        let unit_ms = duration_unit_ms(&body[unit_start..pos])?;
        total_ms += amount * unit_ms;
        matched += 1;
    }
    if matched == 0 || !total_ms.is_finite() || total_ms <= 0.0 {
        return None;
    }
    Some(total_ms.round() as i64)
}

fn parse_iso8601_utc_ms(raw: &str) -> Option<i64> {
    let dt = time::OffsetDateTime::parse(raw.trim(), &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(dt.unix_timestamp_nanos() / 1_000_000).ok()
}

/// Port of `parseScheduleTimeSpec` (`main/services/schedule-tool.ts:357`):
/// accepts an epoch-ms integer, an ISO-8601 timestamp, or a relative duration like `"in 20 minutes"`.
pub fn parse_schedule_time_spec(value: &Value, label: &str, from_ms: i64) -> Result<i64, String> {
    let timestamp = if let Some(n) = value.as_i64() {
        if n < 0 {
            return Err(format!("{label} must be a valid timestamp."));
        }
        n
    } else if let Some(raw) = value.as_str() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("{label} must be an ISO timestamp or relative duration like \"in 20 minutes\"."));
        }
        if let Some(iso) = parse_iso8601_utc_ms(trimmed) {
            iso
        } else if let Some(rel) = parse_relative_duration_ms(trimmed) {
            from_ms.saturating_add(rel)
        } else {
            return Err(format!("{label} must be an ISO timestamp or relative duration like \"in 20 minutes\"."));
        }
    } else {
        return Err(format!("{label} must be an ISO timestamp or relative duration like \"in 20 minutes\"."));
    };
    if timestamp <= from_ms {
        return Err(format!("{label} must be in the future."));
    }
    if timestamp > from_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
        return Err(format!("{label} cannot be more than one year ahead."));
    }
    Ok(timestamp)
}

/// Resolve and validate `run_at`, `expires_at`, `precheck`, codemode bindings, and `mcp_event`
/// server scope for `schedule_task` create/update.
pub(crate) async fn resolve_tool_enhancements(
    args: &Value,
    existing: Option<&ScheduledTask>,
    mode: ScheduledTaskMode,
    effective_trigger: Option<&ScheduledTaskTrigger>,
    from_ms: i64,
    deps: &dyn ScheduleToolDependencies,
) -> Result<ResolvedToolEnhancements, String> {
    let run_at_input = match args.get("run_at") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(val) => Some(Some(parse_schedule_time_spec(val, "run_at", from_ms)?)),
    };
    let effective_run_at = match run_at_input {
        Some(None) => None,
        Some(Some(ts)) => Some(ts),
        None => existing.and_then(|t| t.run_at),
    };
    if effective_trigger.is_some() && effective_run_at.is_some() {
        return Err("A scheduled task cannot have both a trigger and run_at.".to_owned());
    }

    let expires_at_input = match args.get("expires_at") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(val) => Some(Some(parse_schedule_time_spec(val, "expires_at", from_ms)?)),
    };
    let effective_expires_at = match expires_at_input {
        Some(None) => None,
        Some(Some(ts)) => Some(ts),
        None => existing.and_then(|t| t.expires_at),
    };
    if let (Some(run_at), Some(expires_at)) = (effective_run_at, effective_expires_at)
        && expires_at < run_at
    {
        return Err("expires_at must be at or after run_at.".to_owned());
    }
    if let Some(ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode { .. },
        every_seconds: Some(secs),
        ..
    }) = effective_trigger
        && *secs < 60
        && effective_expires_at.is_none()
    {
        return Err(
            "A sub-minute codemode watch (every_seconds < 60) requires expires_at so it stops automatically."
                .to_owned(),
        );
    }

    let precheck_input = match args.get("precheck") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(val) => Some(Some(parse_scheduled_task_precheck(val)?)),
    };
    let effective_precheck = match &precheck_input {
        Some(None) => None,
        Some(Some(p)) => Some(p),
        None => existing.and_then(|t| t.precheck.as_ref()),
    };
    if effective_precheck.is_some() {
        if mode != ScheduledTaskMode::Llm {
            return Err("Only LLM scheduled tasks can use a codemode pre-check.".to_owned());
        }
        if effective_trigger.is_some() {
            return Err("A trigger task cannot use a codemode pre-check.".to_owned());
        }
        if effective_run_at.is_some() {
            return Err("A one-shot run_at task cannot use a codemode pre-check.".to_owned());
        }
    }

    let trigger_code = match effective_trigger {
        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. }) => {
            Some(code.as_str())
        }
        Some(ScheduledTaskTrigger::McpEvent { code: Some(code), .. }) => Some(code.as_str()),
        _ => None,
    };
    let codemode_binding = match trigger_code {
        Some(code) => {
            if let CodemodeAstScanResult::Err { error, .. } = scan_scheduled_codemode_ast(code) {
                return Err(error);
            }
            Some(create_scheduled_codemode_binding(code, from_ms)?)
        }
        None => None,
    };
    let precheck_binding = match effective_precheck {
        Some(pre) => {
            if let CodemodeAstScanResult::Err { error, .. } = scan_scheduled_codemode_ast(&pre.code) {
                return Err(error);
            }
            Some(create_scheduled_codemode_binding(&pre.code, from_ms)?)
        }
        None => None,
    };

    if let Some(ScheduledTaskTrigger::McpEvent { server_id, .. }) = effective_trigger {
        selected_mcp_servers(deps, std::slice::from_ref(server_id)).await?;
    }

    Ok(ResolvedToolEnhancements {
        run_at: run_at_input,
        effective_run_at,
        expires_at: expires_at_input,
        precheck: precheck_input,
        codemode_binding,
        precheck_binding,
    })
}

/// Append `runAt`, `expiresAt`, and `hasPrecheck` fields to `schedule_task` summaries.
pub(crate) fn append_enhanced_task_summary(task: &ScheduledTask, map: &mut Map<String, Value>) {
    if let Some(run_at) = task.run_at {
        map.insert("runAt".into(), json!(run_at));
    }
    if let Some(expires_at) = task.expires_at {
        map.insert("expiresAt".into(), json!(expires_at));
    }
    if task.precheck.is_some() {
        map.insert("hasPrecheck".into(), json!(true));
    }
}
