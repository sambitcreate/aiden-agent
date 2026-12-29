//! `aiden serve`'s scheduled tasks beyond the service they share with the desktop app
//! (`packages/cli/src/schedules.ts`): its timer, JavaScript checks and watches, and what
//! `aiden schedule save` and `validate` accept.

pub(crate) mod checks;
pub(crate) mod execution;
mod state;
pub(crate) mod watches;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_schedule::codemode::{CodemodeAstScanResult, create_scheduled_codemode_binding, scan_scheduled_codemode_ast};
use aiden_schedule::cron::next_scheduled_runs;
use aiden_schedule::service::ScheduleServiceCore;
use aiden_schedule::trigger::{
    SCHEDULED_TASK_MAX_HORIZON_MS, ScheduledTaskTrigger, ScheduledTaskWatchSource, parse_scheduled_task_precheck,
    parse_scheduled_task_trigger,
};
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode};
use aiden_schedule::tz::system_timezone;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub(crate) use state::CliCodemodeState;

pub const DESKTOP_ONLY_TRIGGER_ERROR: &str =
    "Tasks that run when a page or script changes, from a link or from a connected app run in the desktop app only.";

fn is_codemode_watch_trigger(trigger: &ScheduledTaskTrigger) -> bool {
    matches!(trigger, ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. })
}

/// Parameters for [`drive_cli_wall_clock`].
pub(crate) struct CliWallClockContext {
    pub(crate) service: Arc<ScheduleServiceCore>,
    pub(crate) watches: Arc<watches::CliWatches>,
    pub(crate) rearm: Arc<Notify>,
    pub(crate) cancel: CancellationToken,
}

/// `aiden serve`'s one timer: due tasks, missed runs, and which JavaScript watches run.
pub(crate) async fn drive_cli_wall_clock(ctx: CliWallClockContext) {
    loop {
        let _due = ctx.service.process_due(false).await;
        let _started = ctx.service.pump_catch_up(SystemClock::new().now_ms());
        ctx.watches.sync().await;
        let now = SystemClock::new().now_ms();
        let delay = ctx.service.next_wall_clock_delay_ms(now).map_or(Duration::from_secs(60), Duration::from_millis);
        tokio::select! {
            () = ctx.cancel.cancelled() => break,
            () = tokio::time::sleep(delay) => {}
            () = ctx.rearm.notified() => {}
        }
    }
    ctx.watches.stop().await;
}

/// Validate a JSON task file for `aiden schedule validate <json-file>` (`validateCliTaskFile`).
pub fn validate_cli_task_file(file_path: &str) -> Value {
    validate_cli_task_file_at(file_path, SystemClock::new().now_ms())
}

/// Deterministic variant of [`validate_cli_task_file`] taking `now_ms`.
pub fn validate_cli_task_file_at(file_path: &str, now_ms: i64) -> Value {
    let text = match std::fs::read_to_string(file_path) {
        Ok(text) => text,
        Err(err) => return json!({ "valid": false, "error": err.to_string() }),
    };
    let raw: Value = match serde_json::from_str(&text) {
        Ok(val) => val,
        Err(err) => return json!({ "valid": false, "error": err.to_string() }),
    };
    validate_cli_task_value(&raw, now_ms)
}

/// Validate a parsed JSON `ScheduledTaskInput` value (`validateCliTaskFile` core).
pub fn validate_cli_task_value(raw: &Value, now_ms: i64) -> Value {
    let Some(input) = raw.as_object() else {
        return json!({ "valid": false, "error": "Task file must contain a JSON object." });
    };
    let has_trigger = input.get("trigger").is_some_and(|v| !v.is_null());
    let has_precheck = input.get("precheck").is_some_and(|v| !v.is_null());
    let has_run_at = input.get("runAt").is_some_and(|v| !v.is_null());
    let has_expires_at = input.get("expiresAt").is_some_and(|v| !v.is_null());
    let enabled = input.get("enabled").and_then(Value::as_bool) != Some(false);

    if let Some(mode) = input.get("mode")
        && !matches!(mode.as_str(), Some("llm" | "script"))
    {
        return json!({ "valid": false, "error": "Task mode must be \"llm\" or \"script\"." });
    }
    let mut parsed_run_at: Option<i64> = None;
    if has_run_at {
        let Some(run_at) = input.get("runAt").and_then(Value::as_i64) else {
            return json!({ "valid": false, "error": "runAt must be a finite epoch-millisecond integer." });
        };
        if has_trigger {
            return json!({ "valid": false, "error": "runAt cannot be combined with a trigger." });
        }
        if enabled && run_at <= now_ms {
            return json!({ "valid": false, "error": "runAt must be in the future." });
        }
        if run_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return json!({ "valid": false, "error": "runAt cannot be more than one year ahead." });
        }
        parsed_run_at = Some(run_at);
    }
    if has_expires_at {
        let Some(expires_at) = input.get("expiresAt").and_then(Value::as_i64) else {
            return json!({ "valid": false, "error": "expiresAt must be a finite epoch-millisecond integer." });
        };
        if enabled && expires_at <= now_ms {
            return json!({ "valid": false, "error": "expiresAt must be in the future." });
        }
        if expires_at > now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS) {
            return json!({ "valid": false, "error": "expiresAt cannot be more than one year ahead." });
        }
        if let Some(run_at) = parsed_run_at
            && expires_at < run_at
        {
            return json!({ "valid": false, "error": "expiresAt must be at or after runAt." });
        }
    }

    let mut approved_tools: Option<Vec<String>> = None;
    let mut digest: Option<String> = None;

    if has_trigger {
        let trigger = match parse_scheduled_task_trigger(input.get("trigger").unwrap_or(&Value::Null)) {
            Ok(t) => t,
            Err(err) => return json!({ "valid": false, "error": err }),
        };
        if !is_codemode_watch_trigger(&trigger) {
            return json!({ "valid": false, "error": DESKTOP_ONLY_TRIGGER_ERROR });
        }
        if input.get("mode").and_then(Value::as_str).is_some_and(|m| m != "llm") {
            return json!({ "valid": false, "error": "Codemode watches require Ask Aiden (llm) mode." });
        }
        if let ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code, .. },
            every_seconds,
            ..
        } = &trigger
        {
            if every_seconds.is_some_and(|s| s < 60) && !has_expires_at {
                return json!({
                    "valid": false,
                    "error": "Sub-minute codemode watches require an expiration time (expiresAt)."
                });
            }
            match scan_scheduled_codemode_ast(code) {
                CodemodeAstScanResult::Ok { tools, digest: d } => {
                    approved_tools = Some(tools);
                    digest = Some(d);
                }
                CodemodeAstScanResult::Err { error, .. } => {
                    return json!({ "valid": false, "error": error });
                }
            }
        }
    }

    if has_precheck {
        if has_trigger {
            return json!({ "valid": false, "error": "Pre-checks cannot be combined with a trigger." });
        }
        if input.get("mode").and_then(Value::as_str).is_some_and(|m| m != "llm") {
            return json!({ "valid": false, "error": "Pre-checks require Ask Aiden (llm) mode." });
        }
        let precheck = match parse_scheduled_task_precheck(input.get("precheck").unwrap_or(&Value::Null)) {
            Ok(p) => p,
            Err(err) => return json!({ "valid": false, "error": err }),
        };
        match scan_scheduled_codemode_ast(&precheck.code) {
            CodemodeAstScanResult::Ok { tools, digest: d } => {
                approved_tools = Some(tools);
                digest = Some(d);
            }
            CodemodeAstScanResult::Err { error, .. } => {
                return json!({ "valid": false, "error": error });
            }
        }
    }

    if !has_trigger && !has_run_at {
        let Some(cron) = input.get("cron").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            return json!({ "valid": false, "error": "Provide a cron expression, runAt timestamp, or trigger." });
        };
        let tz = input
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(system_timezone);
        if let Err(err) = next_scheduled_runs(cron, &tz, 1, now_ms) {
            return json!({ "valid": false, "error": err });
        }
    }

    let mut out = Map::new();
    out.insert("valid".to_owned(), Value::Bool(true));
    if let Some(tools) = approved_tools {
        out.insert("approvedTools".to_owned(), json!(tools));
    }
    if let Some(d) = digest {
        out.insert("digest".to_owned(), Value::String(d));
    }
    Value::Object(out)
}

/// The task file `aiden schedule save` saves. What runs without a model is read as `validate` reads
/// it, before a key this server doesn't know is lost, and approved from the code itself.
pub(crate) fn read_cli_task_file(file: Option<&str>) -> Result<ScheduledTaskInput, String> {
    let raw: Value =
        crate::serve_lifetime::require_json_file(file, "Provide a JSON file containing ScheduledTaskInput.")?;
    if let Some(trigger) = raw.get("trigger").filter(|trigger| !trigger.is_null()) {
        parse_scheduled_task_trigger(trigger)?;
    }
    if let Some(precheck) = raw.get("precheck").filter(|precheck| !precheck.is_null()) {
        parse_scheduled_task_precheck(precheck)?;
    }
    let mut input: ScheduledTaskInput =
        serde_json::from_value(raw).map_err(|error| format!("The task file can't be saved: {error}"))?;
    input.script_binding = None;
    input.codemode_binding = None;
    input.precheck_binding = None;
    Ok(input)
}

/// `saveInput`'s checks of when and how a task runs: this server runs JavaScript watches and leaves
/// every other trigger to the desktop app. The code's binding is what was scanned here, never what
/// the caller sent.
pub(crate) fn prepare_cli_save_input(input: &mut ScheduledTaskInput) -> Result<(), String> {
    let now_ms = SystemClock::new().now_ms();
    let latest = now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS);
    let expires_at = input.expires_at.flatten();
    let run_at = input.run_at.flatten();
    input.codemode_binding = None;
    input.precheck_binding = None;
    if let Some(Some(trigger)) = &input.trigger {
        let ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code, .. }, every_seconds, ..
        } = trigger
        else {
            return Err(DESKTOP_ONLY_TRIGGER_ERROR.to_owned());
        };
        if input.mode != Some(ScheduledTaskMode::Llm) {
            return Err("Codemode watches require Ask Aiden (llm) mode.".to_owned());
        }
        if every_seconds.is_some_and(|seconds| seconds < 60) && expires_at.is_none() {
            return Err("Sub-minute codemode watches require an expiration time (expiresAt).".to_owned());
        }
        input.codemode_binding = Some(create_scheduled_codemode_binding(code, now_ms)?);
    }
    let has_trigger = input.codemode_binding.is_some();
    if let Some(Some(precheck)) = &input.precheck {
        if input.mode != Some(ScheduledTaskMode::Llm) {
            return Err("Pre-checks require Ask Aiden (llm) mode.".to_owned());
        }
        if has_trigger {
            return Err("Pre-checks cannot be combined with a trigger.".to_owned());
        }
        input.precheck_binding = Some(create_scheduled_codemode_binding(&precheck.code, now_ms)?);
    }
    if run_at.is_some() && has_trigger {
        return Err("runAt cannot be combined with a trigger.".to_owned());
    }
    if run_at.is_some_and(|at| at > latest) {
        return Err("runAt cannot be more than one year ahead.".to_owned());
    }
    if expires_at.is_some_and(|at| at > latest) {
        return Err("expiresAt cannot be more than one year ahead.".to_owned());
    }
    if let (Some(run_at), Some(expires_at)) = (run_at, expires_at)
        && expires_at < run_at
    {
        return Err("expiresAt must be at or after runAt.".to_owned());
    }
    Ok(())
}

/// `providerFingerprint`: what "the same provider connection" means for an unattended task.
pub(crate) fn provider_fingerprint(
    agent_dir: &Path,
    env: &EnvSnapshot,
    provider_id: &str,
    model_id: &str,
) -> Result<String, String> {
    let runtime = crate::daemon_turns::CliModelRuntime::open_with_env(agent_dir, env.clone())?;
    let (model, _) = runtime.get_model(provider_id, model_id).ok_or_else(|| {
        let review = "The scheduled model is unavailable. Review the task's provider selection.";
        crate::daemon_turns::unavailable(provider_id, || review.to_owned())
    })?;
    let identity = aiden_json::Object::from_iter([
        ("providerId", aiden_json::Value::from(provider_id)),
        ("modelId", aiden_json::Value::from(model_id)),
        ("api", aiden_json::Value::from(model.api)),
        ("baseUrl", aiden_json::Value::from(model.base_url)),
        ("headers", aiden_json::Value::Object(model.headers.unwrap_or_default())),
    ]);
    let digest = Sha256::digest(aiden_json::to_string(&aiden_json::Value::Object(identity)).as_bytes());
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests;
