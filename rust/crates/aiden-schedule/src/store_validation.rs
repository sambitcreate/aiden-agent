//! Validation and scheduling-time helpers for `runAt`, `expiresAt`, `precheck`, and
//! `ScheduledCodemodeBinding` (`main/services/schedule-store-core.ts` #1084/#1154).

use std::collections::HashSet;

use crate::cron::next_scheduled_run;
use crate::guard::{ScheduledTaskExecutionBoundary, assert_assistant_schedule_execution_boundary};
use crate::store::{SCRIPT_REVIEW_REQUIRED, scheduled_task_script_name};
use crate::trigger::{
    SCHEDULED_TASK_MAX_HORIZON_MS, ScheduledTaskCodemodePrecheck, ScheduledTaskTrigger, ScheduledTaskWatchSource,
};
use crate::types::{
    ScheduledCodemodeBinding, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
};

/// Assert a trigger is valid for the task's ownership, mode, and permission.
pub(crate) fn assert_trigger_shape(
    trigger: &ScheduledTaskTrigger,
    bot_id: Option<&str>,
    mode: ScheduledTaskMode,
    permission: ScheduledTaskPermission,
) -> Result<(), String> {
    if bot_id.is_some() {
        return Err("A Bot routine can't have a task trigger.".to_owned());
    }
    if mode != ScheduledTaskMode::Llm {
        return Err(
            "A task that runs when something changes asks Aiden. Use a script watch to check with a script.".to_owned()
        );
    }
    if matches!(trigger, ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. })
        && permission != ScheduledTaskPermission::Full
    {
        return Err("A script watch runs a script unattended, so the task needs Full permission.".to_owned());
    }
    Ok(())
}

/// TS `normalizeStoredTask`: why a stored task cannot run as it is, if it can't (an invalid cron,
/// a task outside its approved boundary, or a script nobody reviewed).
pub(crate) fn check_stored_task(task: &ScheduledTask, now_ms: i64) -> Option<String> {
    if scheduled_task_script_name(task).is_some() && task.script_binding.is_none() {
        return Some(SCRIPT_REVIEW_REQUIRED.to_owned());
    }
    let boundary = assert_assistant_schedule_execution_boundary(&ScheduledTaskExecutionBoundary {
        execution_profile: task.execution_profile.as_deref(),
        mode: task.mode,
        permission: task.permission,
        script: task.script.as_deref(),
        workspace_id: task.workspace_id.as_deref(),
        mcp_server_ids: task.mcp_server_ids.as_deref(),
        mcp_server_bindings: task.mcp_server_bindings.as_deref(),
        provider_id: task.provider_id.as_deref(),
        model: task.model.as_deref(),
        provider_fingerprint: task.provider_fingerprint.as_deref(),
        web_search_enabled: task.web_search_enabled,
    });
    if let Err(problem) = boundary {
        return Some(problem);
    }
    if task.trigger.is_none()
        && task.run_at.is_none()
        && next_scheduled_run(&task.cron, &task.timezone, now_ms).is_err()
    {
        return Some("Invalid cron schedule.".to_owned());
    }
    None
}

const SUB_MINUTE_WATCH_MAX_EXPIRY_MS: i64 = 24 * 60 * 60_000;

/// Extract the JS codemode source code carried by a trigger, if any.
pub fn trigger_codemode_code(trigger: Option<&ScheduledTaskTrigger>) -> Option<&str> {
    match trigger {
        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. }) => {
            Some(code.as_str())
        }
        Some(ScheduledTaskTrigger::McpEvent { code: Some(code), .. }) => Some(code.as_str()),
        _ => None,
    }
}

/// Validate and normalize a [`ScheduledCodemodeBinding`].
pub fn normalize_scheduled_codemode_binding(binding: &ScheduledCodemodeBinding) -> Option<ScheduledCodemodeBinding> {
    let digest = binding.digest.trim();
    if digest.is_empty() || digest.len() > 128 || digest.contains('\0') {
        return None;
    }
    if binding.approved_tools.len() > 64 || binding.approved_at < 0 {
        return None;
    }
    let mut seen = HashSet::new();
    let mut tools = Vec::with_capacity(binding.approved_tools.len());
    for raw in &binding.approved_tools {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 200 || trimmed.contains('\0') {
            return None;
        }
        if seen.insert(trimmed.to_owned()) {
            tools.push(trimmed.to_owned());
        }
    }
    Some(ScheduledCodemodeBinding {
        digest: digest.to_owned(),
        approved_tools: tools,
        approved_at: binding.approved_at,
    })
}

/// Resolve and validate `runAt` and `expiresAt` against `trigger`, `bot_id`, `enabled`, and `now_ms`.
pub(crate) fn resolve_run_and_expiry(
    input: &ScheduledTaskInput,
    existing: Option<&ScheduledTask>,
    trigger: Option<&ScheduledTaskTrigger>,
    bot_id: Option<&str>,
    enabled: bool,
    now_ms: i64,
) -> Result<(Option<i64>, Option<i64>), String> {
    let run_at = match input.run_at {
        Some(None) => None,
        Some(Some(ts)) => {
            if ts < 0 {
                return Err("One-shot run time must be a valid timestamp.".to_owned());
            }
            Some(ts)
        }
        None => existing.and_then(|e| e.run_at),
    };
    if trigger.is_some() && run_at.is_some() {
        return Err("A scheduled task cannot have both a trigger and a one-shot run time.".to_owned());
    }
    if bot_id.is_some() && run_at.is_some() {
        return Err("A Bot routine uses routineSchedule instead of a one-shot run time.".to_owned());
    }

    let expires_at = match input.expires_at {
        Some(None) => None,
        Some(Some(ts)) => {
            if ts < 0 {
                return Err("Expiry time must be a valid timestamp.".to_owned());
            }
            Some(ts)
        }
        None => existing.and_then(|e| e.expires_at),
    };

    if let Some(run_at) = run_at {
        if run_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return Err("One-shot run time cannot be more than one year ahead.".to_owned());
        }
        let must_be_future = existing.is_none() || enabled || existing.and_then(|e| e.run_at) != Some(run_at);
        if must_be_future && run_at <= now_ms {
            return Err("One-shot run time must be in the future.".to_owned());
        }
    }

    if let Some(expires_at) = expires_at {
        if expires_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return Err("Expiry time cannot be more than one year ahead.".to_owned());
        }
        if enabled && expires_at <= now_ms {
            return Err("Expiry time must be in the future.".to_owned());
        }
        if let Some(run_at) = run_at
            && expires_at < run_at
        {
            return Err("Expiry time must be at or after the one-shot run time.".to_owned());
        }
    }

    if let Some(ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode { .. },
        every_seconds: Some(secs),
        ..
    }) = trigger
        && *secs < 60
    {
        let Some(expires_at) = expires_at else {
            return Err("A sub-minute codemode watch requires an expiresAt deadline.".to_owned());
        };
        if expires_at > now_ms.saturating_add(SUB_MINUTE_WATCH_MAX_EXPIRY_MS) {
            return Err("Sub-minute codemode watches must stop automatically within 24 hours.".to_owned());
        }
    }

    Ok((run_at, expires_at))
}

/// Resolve and validate an optional cron codemode `precheck`.
pub(crate) fn resolve_precheck(
    input: &ScheduledTaskInput,
    existing: Option<&ScheduledTask>,
    mode: ScheduledTaskMode,
    trigger: Option<&ScheduledTaskTrigger>,
) -> Result<Option<ScheduledTaskCodemodePrecheck>, String> {
    let precheck = match &input.precheck {
        Some(None) => None,
        Some(Some(p)) => {
            if p.code.trim().is_empty() || p.code.contains('\0') {
                return Err("Provide JavaScript code for the check.".to_owned());
            }
            Some(p.clone())
        }
        None => existing.and_then(|e| e.precheck.clone()),
    };
    if precheck.is_some() {
        if mode != ScheduledTaskMode::Llm {
            return Err("Only Ask Aiden tasks can use a codemode pre-check.".to_owned());
        }
        if trigger.is_some() {
            return Err("A trigger task cannot use a codemode pre-check.".to_owned());
        }
    }
    Ok(precheck)
}

/// Resolve persisted `codemode_binding` and `precheck_binding` on save.
pub(crate) fn resolve_codemode_bindings(
    input: &ScheduledTaskInput,
    existing: Option<&ScheduledTask>,
    trigger: Option<&ScheduledTaskTrigger>,
    precheck: Option<&ScheduledTaskCodemodePrecheck>,
) -> Result<(Option<ScheduledCodemodeBinding>, Option<ScheduledCodemodeBinding>), String> {
    let current_trigger_code = trigger_codemode_code(trigger);
    let existing_trigger_code = trigger_codemode_code(existing.and_then(|e| e.trigger.as_ref()));
    let codemode_binding = if let Some(code) = current_trigger_code {
        if let Some(raw) = &input.codemode_binding {
            Some(normalize_scheduled_codemode_binding(raw).ok_or_else(|| "Invalid codemode binding.".to_owned())?)
        } else if existing_trigger_code == Some(code) {
            existing.and_then(|e| e.codemode_binding.clone())
        } else {
            None
        }
    } else {
        None
    };

    let precheck_binding = if let Some(pre) = precheck {
        if let Some(raw) = &input.precheck_binding {
            Some(normalize_scheduled_codemode_binding(raw).ok_or_else(|| "Invalid pre-check binding.".to_owned())?)
        } else if existing.and_then(|e| e.precheck.as_ref()).is_some_and(|e| e.code == pre.code) {
            existing.and_then(|e| e.precheck_binding.clone())
        } else {
            None
        }
    } else {
        None
    };

    Ok((codemode_binding, precheck_binding))
}

/// Enforce `runAt` and `expiresAt` future/horizon guards before enabling a stored task (`changeEnabled`).
pub(crate) fn assert_can_enable_times(task: &ScheduledTask, now_ms: i64) -> Result<(), String> {
    if task.expires_at.is_some_and(|exp| exp <= now_ms) {
        return Err("Expiry time must be in the future.".to_owned());
    }
    if let Some(run_at) = task.run_at {
        if run_at <= now_ms {
            return Err("One-shot run time must be in the future.".to_owned());
        }
        if run_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return Err("One-shot run time cannot be more than one year ahead.".to_owned());
        }
    }
    Ok(())
}

/// Pure `nextRunAt` computation for saving or enabling a task (supports `trigger`, `runAt`,
/// `expiresAt`, and `cron`).
pub fn compute_next_run_for_fields(
    enabled: bool,
    has_trigger: bool,
    run_at: Option<i64>,
    expires_at: Option<i64>,
    cron: &str,
    timezone: &str,
    now_ms: i64,
) -> Result<Option<i64>, String> {
    if !enabled || has_trigger {
        return Ok(None);
    }
    if let Some(exp) = expires_at
        && now_ms >= exp
    {
        return Ok(None);
    }
    if let Some(run_at) = run_at {
        return Ok((run_at > now_ms).then_some(run_at));
    }
    let next = next_scheduled_run(cron, timezone, now_ms)?;
    if let Some(exp) = expires_at
        && next > exp
    {
        return Ok(None);
    }
    Ok(Some(next))
}

/// Pure `computeNextRun(task, afterMs)` used by the unified wall-clock scheduler and store.
pub fn compute_next_run(task: &ScheduledTask, after_ms: i64) -> Result<Option<i64>, String> {
    if task.trigger.is_some() {
        return Ok(None);
    }
    if let Some(exp) = task.expires_at
        && after_ms >= exp
    {
        return Ok(None);
    }
    if let Some(run_at) = task.run_at {
        if task.completed_at.is_some() {
            return Ok(None);
        }
        if let Some(exp) = task.expires_at
            && run_at > exp
        {
            return Ok(None);
        }
        return Ok((run_at > after_ms).then_some(run_at));
    }
    if task.cron.trim().is_empty() {
        return Ok(None);
    }
    let next = next_scheduled_run(&task.cron, &task.timezone, after_ms)?;
    if let Some(exp) = task.expires_at
        && next > exp
    {
        return Ok(None);
    }
    Ok(Some(next))
}
