//! `schedule_task`'s one-shot times, expiry, pre-checks, JavaScript watches and MCP push events, and
//! what the standard tool tells a model about them (`main/services/schedule-tool.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::codemode::{CodemodeAstScanResult, create_scheduled_codemode_binding, scan_scheduled_codemode_ast};
use crate::tool::{NAME_LIMIT, ScheduleToolDependencies, selected_mcp_servers};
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

/// The names a model gives a trigger's fields (`every_seconds`, `server_id`) as the stored ones, with
/// a seconds-only check's minutes filled in (`normalizeToolTriggerInput`).
pub(crate) fn normalize_trigger_input(value: &Value) -> Value {
    let Some(record) = value.as_object() else { return value.clone() };
    let mut next = record.clone();
    let mut rename = |from: &str, to: &str| {
        if !next.contains_key(to)
            && let Some(value) = next.remove(from)
        {
            next.insert(to.to_owned(), value);
        }
    };
    match record.get("kind").and_then(Value::as_str) {
        Some("watch") => {
            rename("every_seconds", "everySeconds");
            rename("every_minutes", "everyMinutes");
            let codemode = next.get("source").and_then(|source| source.get("type")) == Some(&json!("codemode"));
            if codemode
                && !next.contains_key("everyMinutes")
                && let Some(seconds) = next.get("everySeconds").and_then(Value::as_i64)
            {
                next.insert("everyMinutes".to_owned(), json!(seconds.saturating_add(59).div_euclid(60).max(1)));
            }
        }
        Some("mcp_event") => {
            rename("server_id", "serverId");
            rename("resource_uri", "resourceUri");
        }
        _ => {}
    }
    Value::Object(next)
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

static DURATION_TOKEN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*(seconds?|secs?|s|minutes?|mins?|m|hours?|hrs?|h|days?|d|weeks?|wks?|w)\b").ok()
});
static LEADING_IN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^in\s+").ok());
static ISO_DATE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(\d{4})-(\d{2})-(\d{2})(?:([T ])(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,6}))?)?(Z|[+-]\d{2}:?\d{2})?)?$",
    )
    .ok()
});

/// `20 minutes`, `1 hour and 30 minutes`, `2h, 5m`: one length after another and nothing else.
fn relative_duration_ms(input: &str) -> Option<i64> {
    let body = LEADING_IN.as_ref()?.replace(input.trim(), "").trim().to_owned();
    let mut end = 0;
    let mut total = 0.0;
    for token in DURATION_TOKEN.as_ref()?.captures_iter(&body) {
        let whole = token.get(0)?;
        let between = body[end..whole.start()].trim();
        if !(between.is_empty() || between == "," || between.eq_ignore_ascii_case("and")) {
            return None;
        }
        let amount: f64 = token.get(1)?.as_str().parse().ok().filter(|amount| *amount > 0.0)?;
        total += amount * duration_unit_ms(token.get(2)?.as_str())?;
        end = whole.end();
    }
    (total > 0.0 && total.is_finite() && body[end..].trim().is_empty()).then(|| total.round() as i64)
}

/// `Date.parse`: a date alone is midnight UTC; a date and time without an offset is this computer's.
fn iso_date_ms(input: &str) -> Option<i64> {
    let parts = ISO_DATE.as_ref()?.captures(input)?;
    let number = |index: usize| parts.get(index).map_or(Some(0), |part| part.as_str().parse::<u32>().ok());
    let small = |index: usize| number(index).and_then(|value| u8::try_from(value).ok());
    let year = i32::try_from(number(1)?).ok()?;
    let local = crate::tz::make_local(year, small(2)?, small(3)?, small(5)?, small(6)?, small(7)?)?;
    let as_utc = local.assume_utc().unix_timestamp();
    let seconds = match (parts.get(4), parts.get(9)) {
        (None, _) => as_utc,
        (Some(_), None) => crate::tz::from_local_datetime(&crate::tz::system_timezone(), local)?,
        (Some(_), Some(offset)) if offset.as_str().eq_ignore_ascii_case("z") => as_utc,
        (Some(_), Some(offset)) => {
            let digits: String = offset.as_str()[1..].chars().filter(char::is_ascii_digit).collect();
            let ahead = digits[..2].parse::<i64>().ok()? * 3_600 + digits[2..].parse::<i64>().ok()? * 60;
            if offset.as_str().starts_with('-') { as_utc + ahead } else { as_utc - ahead }
        }
    };
    let fraction = parts.get(8).map_or("", |part| part.as_str());
    let millis: i64 = format!("{fraction:0<3}")[..3].parse().ok()?;
    Some(seconds * 1_000 + millis)
}

/// `parseScheduleTimeSpec`: epoch milliseconds, an ISO-8601 time or `in 20 minutes`, from now to a
/// year ahead.
pub fn parse_schedule_time_spec(value: &Value, label: &str, from_ms: i64) -> Result<i64, String> {
    let timestamp = match value {
        Value::Number(number) => {
            const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
            let whole = number.as_i64().or_else(|| {
                let float =
                    number.as_f64().filter(|float| float.fract() == 0.0 && float.abs() <= MAX_SAFE_INTEGER as f64);
                float.map(|float| float as i64)
            });
            let timestamp = whole.filter(|at| (0..=MAX_SAFE_INTEGER).contains(at));
            Some(timestamp.ok_or_else(|| format!("{label} must be a valid timestamp."))?)
        }
        Value::String(text) if text.trim().is_empty() => {
            return Err(format!("{label} must be an ISO timestamp or relative duration like \"in 20 minutes\"."));
        }
        Value::String(text) => {
            let text = text.trim();
            if ISO_DATE.as_ref().is_some_and(|iso| iso.is_match(text)) {
                iso_date_ms(text)
            } else {
                relative_duration_ms(text).map(|ahead| from_ms.saturating_add(ahead))
            }
        }
        _ => None,
    };
    let timestamp = timestamp.ok_or_else(|| {
        format!("{label} must be an ISO-8601 timestamp or relative duration like \"in 20 minutes\" or \"in 2 hours\".")
    })?;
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
        return Err("A sub-minute codemode watch (every_seconds < 60) requires expires_at so it stops automatically."
            .to_owned());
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
    if let Some(completed_at) = task.completed_at {
        map.insert("completedAt".into(), json!(completed_at));
    }
    if task.precheck.is_some() {
        map.insert("hasPrecheck".into(), json!(true));
    }
}

/// `createScheduleTaskTool`'s description for an ordinary chat.
pub const SCHEDULE_TOOL_DESCRIPTION: &str = "Manage Aiden scheduled tasks. Actions: create, update, list, pause, resume, remove, run_now. List tasks immediately before any existing-task action, then pass its exact id, taskName, and updatedAt revision so stale changes and runs fail closed. Create requires name and one of cron, run_at (one-shot ISO or relative time like 'in 20 minutes'), or trigger (a URL/script/codemode watch, an MCP push event, or a link) plus prompt for llm mode or script for script mode. Cron LLM tasks may also include a zero-token JS precheck, and any task may include expires_at (required for sub-minute codemode watches). Tasks default to read-only; use full only when the task clearly needs unattended writes or commands. Scheduled runs cannot call this tool.";

const TRIGGER_DESCRIPTION: &str = r#"Create only, instead of cron or run_at: run when something happens. Watch: {kind:"watch", source:{type:"url", url} | {type:"script", script} | {type:"codemode", code, args?}, everyMinutes 5-1440 (or 1-1440 for codemode; codemode also accepts every_seconds 15-3600, requiring expires_at when < 60)}. MCP push event: {kind:"mcp_event", server_id, event, resource_uri?, args?, code?}. Link: {kind:"webhook", gapMinutes 1-60, optional filters [{path, equals}], dedupePath, includeFields, signatureHeader}. What happened reaches the run as data."#;

const PRECHECK_DESCRIPTION: &str = "Optional zero-token JS codemode pre-check for cron LLM tasks: {code, args?}. Runs in QuickJS before invoking the model; only wakes the LLM when it returns {wake:{prompt, summary?}}.";

/// The standard tool's parameters.
pub fn schedule_tool_parameters() -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let flag = |description: &str| json!({ "type": "boolean", "description": description });
    let one_of = |values: &[&str]| {
        let values: Vec<Value> = values.iter().map(|value| json!({ "const": value, "type": "string" })).collect();
        json!({ "anyOf": values })
    };
    let described = |mut schema: Value, description: &str| {
        schema["description"] = json!(description);
        schema
    };
    json!({
        "type": "object",
        "required": ["action"],
        "properties": {
            "action": one_of(&["create", "update", "list", "pause", "resume", "remove", "run_now"]),
            "id": text("Exact task ID for update, pause, resume, remove, or run_now."),
            "taskName": {
                "type": "string",
                "maxLength": NAME_LIMIT,
                "description": "Exact task name returned by list. Required for update, pause, resume, remove, or run_now so the confirmation is understandable."
            },
            "expectedUpdatedAt": {
                "type": "number",
                "description": "Exact updatedAt revision returned by list. Required for update, pause, resume, remove, and run_now so stale changes fail closed."
            },
            "name": text("Task name. Required for create."),
            "cron": text("Five- or six-part cron expression. Required for create unless run_at or trigger is set."),
            "run_at": text("One-shot run time instead of cron or trigger: ISO-8601 timestamp or relative string like \"in 20 minutes\" or \"in 2 hours\" (up to 1 year ahead)."),
            "expires_at": text("Auto-stop deadline: ISO-8601 timestamp or relative string like \"in 2 hours\" (up to 1 year ahead). Required for sub-minute codemode watches (every_seconds < 60)."),
            "timezone": text("IANA timezone. Defaults to the device timezone."),
            "mode": described(one_of(&["llm", "script"]), "Execution mode. Defaults to llm."),
            "prompt": text("LLM instruction. Required for llm mode."),
            "script": text("File name from the workspace or global .aiden/scripts folder."),
            "workspaceId": text("Workspace ID. Defaults to the current chat workspace on create and preserves the current workspace on update."),
            "clearWorkspace": flag("Set true to use global scope instead of the current/default workspace. Do not combine with workspaceId."),
            "permission": described(one_of(&["read-only", "full"]), "LLM task permission. Defaults to read-only."),
            "mcpServerIds": {
                "type": "array",
                "items": { "type": "string" },
                "maxItems": 16,
                "description": "Exact configured MCP server IDs approved for unattended use."
            },
            "notify": flag("Show a desktop notification after non-silent runs."),
            "trigger": { "type": "object", "description": TRIGGER_DESCRIPTION },
            "precheck": { "type": "object", "description": PRECHECK_DESCRIPTION },
            "post_in_chat": flag("Create only. Post each run into the chat you are in (the default when the task uses this chat's workspace); such a task can run at most every 15 minutes. Set false to run it in its own chat."),
        }
    })
}
