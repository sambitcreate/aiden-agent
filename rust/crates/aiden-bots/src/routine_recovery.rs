//! Bot routine failure recovery (`main/services/bot-routine-recovery.ts`).
//!
//! Pure decisions (`fire_outcomes`, `failure_streak`, `retry_plan`) and effectful
//! recovery (`BotRoutineRecovery`): retries transient failures at 5m then 20m when
//! verified tool-free, raises immediate issues for person-fixable failures, and
//! auto-pauses after 3 consecutive failed fires of the same kind.

#![allow(clippy::type_complexity)]

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::health::{BotRoutineFailure, BotRoutineFailureKind};
use crate::issues::service::BotIssueRaise;
use crate::issues::store::{BotIssueAction, BotIssueKind, BotIssueResolution};

/// Retry delays for transient failures: 5 min, then 20 min (`BOT_ROUTINE_RETRY_DELAYS_MS`).
pub const BOT_ROUTINE_RETRY_DELAYS_MS: [i64; 2] = [5 * 60_000, 20 * 60_000];

/// Number of consecutive failed fires of the same kind before auto-pausing (`BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD`).
pub const BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD: usize = 3;

/// One fire and its retries, judged by its newest (final) attempt (`FireOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FireOutcome {
    /// Base fire key (with `:retry-[12]` stripped).
    pub fire_key: String,
    /// Whether the fire failed (error or claim-flagged `tool_error`).
    pub failed: bool,
    /// Failure kind when `failed == true`.
    pub kind: Option<BotRoutineFailureKind>,
}

/// Failure streak result (`failureStreak`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureStreak {
    /// Number of consecutive failed fires of the same kind from the newest fire.
    pub count: usize,
    /// The shared failure kind when `count > 0`.
    pub kind: Option<BotRoutineFailureKind>,
}

/// Retry schedule plan (`retryPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPlan {
    /// Target timestamp (ms) for the retry.
    pub at: i64,
    /// Retry attempt number (1 or 2).
    pub attempt: u8,
}

/// Claim-check metadata recorded on a run whose reply claimed a failed step succeeded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineClaimCheck {
    /// Step IDs that failed.
    pub step_ids: Vec<String>,
    /// Tool names that failed.
    pub tool_names: Vec<String>,
}

/// Minimal scheduled run record needed by routine recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryScheduledRun {
    /// Run ID (e.g. `routine:<taskId>:<fireTime>` or `:retry-1`).
    pub id: String,
    /// Task ID.
    pub task_id: String,
    /// Started timestamp (ms).
    pub started_at: i64,
    /// Finished timestamp (ms).
    pub finished_at: i64,
    /// `"success" | "error" | "skipped" | "silent" | "blocked"`.
    pub result: String,
    /// Output text.
    pub output: String,
    /// Optional error text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional structured failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<BotRoutineFailure>,
    /// Optional claim-check details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_check: Option<RoutineClaimCheck>,
}

/// Minimal scheduled task record needed by routine recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryScheduledTask {
    /// Task ID.
    pub id: String,
    /// Owning Bot ID.
    pub bot_id: Option<String>,
    /// Display name.
    pub name: Option<String>,
    /// Enabled flag.
    pub enabled: bool,
    /// Last enabled timestamp (ms), resetting failure streaks.
    pub enabled_at: Option<i64>,
    /// Next scheduled fire timestamp (ms).
    pub next_run_at: Option<i64>,
    /// True for one-time routines (`routineSchedule.kind === "once"`).
    pub is_once: bool,
}

/// Trigger that started a scheduled run (`ScheduledRunTrigger`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryRunTrigger {
    /// Scheduled automatic fire.
    Automatic {
        /// Fire timestamp (ms).
        fire_time: i64,
    },
    /// Explicit Run now.
    Manual {
        /// Manual key.
        key: String,
    },
    /// Durable retry of an earlier failed fire.
    Retry {
        /// Request ID (`<failedRunId>:retry-<attempt>`).
        request_id: String,
        /// Original failed run ID.
        failed_run_id: String,
        /// Attempt number (1 or 2).
        attempt: u8,
        /// Whether original attempt was verified tool-free.
        verified_tool_free: bool,
        /// Whether this retry is observe-only (paused/edited).
        observe_only: bool,
    },
    /// Catch-up of a missed automatic fire.
    CatchUp {
        /// Original missed run ID.
        missed_run_id: String,
    },
    /// Event-triggered fire.
    Event {
        /// Event ID.
        event_id: String,
    },
}

/// Retry entry added to the schedule store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddRoutineRetryInput {
    /// Original failed run ID.
    pub failed_run_id: String,
    /// Attempt number (1 or 2).
    pub attempt: u8,
    /// Scheduled retry timestamp (ms).
    pub at: i64,
    /// Verified tool-free flag.
    pub verified_tool_free: bool,
}

fn strip_retry_suffix(id: &str) -> String {
    if let Some(base) = id.strip_suffix(":retry-1").or_else(|| id.strip_suffix(":retry-2")) {
        base.to_owned()
    } else {
        id.to_owned()
    }
}

fn is_retryable(kind: BotRoutineFailureKind) -> bool {
    matches!(kind, BotRoutineFailureKind::Temporary | BotRoutineFailureKind::Stalled)
}

fn needs_person(kind: BotRoutineFailureKind) -> bool {
    matches!(
        kind,
        BotRoutineFailureKind::SignIn | BotRoutineFailureKind::AccessChanged | BotRoutineFailureKind::ModelSetup
    )
}

fn needs_person_body(kind: BotRoutineFailureKind) -> Option<&'static str> {
    match kind {
        BotRoutineFailureKind::SignIn => Some("Sign in to your AI provider again so it can run."),
        BotRoutineFailureKind::AccessChanged => Some("This Bot's model or access changed. Check its settings."),
        BotRoutineFailureKind::ModelSetup => Some("This Bot needs a working AI model."),
        _ => None,
    }
}

fn settings_section(kind: BotRoutineFailureKind) -> Option<&'static str> {
    match kind {
        BotRoutineFailureKind::SignIn => Some("providers"),
        BotRoutineFailureKind::AccessChanged => Some("access"),
        BotRoutineFailureKind::ModelSetup => Some("model"),
        _ => None,
    }
}

fn streak_sentence(kind: BotRoutineFailureKind) -> &'static str {
    match kind {
        BotRoutineFailureKind::Temporary => "The AI service wasn't reachable.",
        BotRoutineFailureKind::SignIn => "Its AI provider needs signing in again.",
        BotRoutineFailureKind::AccessChanged => "This Bot's model or access changed.",
        BotRoutineFailureKind::ModelSetup => "This Bot needs a working AI model.",
        BotRoutineFailureKind::ToolError => "A step it depends on didn't work.",
        BotRoutineFailureKind::Stalled => "It stopped making progress.",
        BotRoutineFailureKind::Other => "Something went wrong each time.",
    }
}

/// Dedupe key of the card for a routine whose run was stopped before its model was asked. A good run
/// answers it.
pub fn routine_blocked_key(task_id: &str) -> String {
    format!("execution:routine:{task_id}")
}

/// Issue key for routine failure (`routineFailedKey`).
pub fn routine_failed_key(task_id: &str) -> String {
    format!("routine_failed:{task_id}")
}

/// Issue key for routine auto-pause (`routinePausedKey`).
pub fn routine_paused_key(task_id: &str) -> String {
    format!("routine_paused:{task_id}")
}

/// Collapse newest-first run history into per-fire outcomes (`fireOutcomes`).
/// Skipped, silent, and blocked runs are omitted; a fire's retries share its key.
pub fn fire_outcomes(runs: &[RecoveryScheduledRun]) -> Vec<FireOutcome> {
    let mut seen = HashSet::new();
    let mut outcomes = Vec::new();
    for run in runs {
        if run.result != "success" && run.result != "error" {
            continue;
        }
        let fire_key = strip_retry_suffix(&run.id);
        if !seen.insert(fire_key.clone()) {
            continue;
        }
        let failed =
            run.result == "error" || run.failure.as_ref().is_some_and(|f| f.kind == BotRoutineFailureKind::ToolError);
        if failed {
            outcomes.push(FireOutcome {
                fire_key,
                failed: true,
                kind: Some(run.failure.as_ref().map_or(BotRoutineFailureKind::Other, |f| f.kind)),
            });
        } else {
            outcomes.push(FireOutcome { fire_key, failed: false, kind: None });
        }
    }
    outcomes
}

/// Count consecutive newest failed fires sharing the same failure kind (`failureStreak`).
pub fn failure_streak(outcomes: &[FireOutcome]) -> FailureStreak {
    let Some(first) = outcomes.first() else {
        return FailureStreak { count: 0, kind: None };
    };
    if !first.failed {
        return FailureStreak { count: 0, kind: None };
    }
    let mut count = 0usize;
    for outcome in outcomes {
        if !outcome.failed || outcome.kind != first.kind {
            break;
        }
        count += 1;
    }
    FailureStreak { count, kind: first.kind }
}

/// Decide when to retry a failed fire (`retryPlan`).
pub fn retry_plan(
    failure: &BotRoutineFailure,
    attempt: u8,
    finished_at: i64,
    next_run_at: Option<i64>,
) -> Option<RetryPlan> {
    if !is_retryable(failure.kind) || attempt >= 2 {
        return None;
    }
    let delay = BOT_ROUTINE_RETRY_DELAYS_MS.get(attempt as usize)?;
    let at = finished_at + *delay;
    if next_run_at.is_some_and(|next| next <= at) {
        return None;
    }
    Some(RetryPlan { at, attempt: attempt + 1 })
}

/// Dependencies for `BotRoutineRecovery` (`BotRoutineRecoveryDependencies`).
pub struct BotRoutineRecoveryDeps {
    /// Load runs for a task (newest first).
    pub runs: Arc<dyn Fn(&str) -> Result<Vec<RecoveryScheduledRun>, String> + Send + Sync>,
    /// Queue a durable retry on the task; returns `true` when queued.
    pub add_routine_retry: Arc<dyn Fn(&str, AddRoutineRetryInput) -> Result<bool, String> + Send + Sync>,
    /// Verify that a failed routine request had no tool side effects and can safely retry.
    pub can_retry_routine_request: Arc<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>,
    /// Pause the routine after a failed run while preserving `active_run_id` receipt.
    pub pause_after_failed_run: Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>,
    /// Raise an issue.
    pub raise_issue: Arc<dyn Fn(BotIssueRaise) -> Result<(), String> + Send + Sync>,
    /// Resolve an issue by `(bot_id, dedupe_key, resolution)`.
    pub resolve_issue: Arc<dyn Fn(&str, &str, BotIssueResolution) -> Result<bool, String> + Send + Sync>,
    /// Optional hook triggered after a person-fixable failure (`sign_in` or `access_changed`).
    pub after_person_failure: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
}

const RESOLVED_BY_SUCCESS: [&str; 3] = ["preflight:bot_state", "preflight:model", "preflight:provider_auth"];

fn trigger_is_retriable(trigger: &RecoveryRunTrigger) -> bool {
    matches!(
        trigger,
        RecoveryRunTrigger::Automatic { .. }
            | RecoveryRunTrigger::CatchUp { .. }
            | RecoveryRunTrigger::Retry { observe_only: false, .. }
    )
}

/// Routine recovery controller (`createBotRoutineRecovery`).
pub struct BotRoutineRecovery {
    deps: BotRoutineRecoveryDeps,
}

impl BotRoutineRecovery {
    /// Create a new routine recovery controller.
    pub fn new(deps: BotRoutineRecoveryDeps) -> Self {
        Self { deps }
    }

    /// Resolve the routine's pause card when the person resumes it (`resumed`).
    pub fn resumed(&self, bot_id: &str, routine_id: &str) -> Result<(), String> {
        let _ = (self.deps.resolve_issue)(bot_id, &routine_paused_key(routine_id), BotIssueResolution::Fixed)?;
        Ok(())
    }

    /// Evaluate a recorded run and perform retry / issue / auto-pause actions (`afterRun`).
    /// Returns `true` when a retry was queued (so this attempt should not be delivered).
    pub fn after_run(
        &self,
        task: &RecoveryScheduledTask,
        run: &RecoveryScheduledRun,
        trigger: &RecoveryRunTrigger,
    ) -> Result<bool, String> {
        let Some(ref bot_id) = task.bot_id else {
            return Ok(false);
        };
        let name = task.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("This routine");

        let is_tool_error = run.failure.as_ref().is_some_and(|f| f.kind == BotRoutineFailureKind::ToolError);
        if run.result == "success" && !is_tool_error {
            for key in [routine_failed_key(&task.id), routine_blocked_key(&task.id)] {
                let _ = (self.deps.resolve_issue)(bot_id, &key, BotIssueResolution::Fixed)?;
            }
            if task.enabled {
                let _ = (self.deps.resolve_issue)(bot_id, &routine_paused_key(&task.id), BotIssueResolution::Fixed)?;
            }
            for key in RESOLVED_BY_SUCCESS {
                let _ = (self.deps.resolve_issue)(bot_id, key, BotIssueResolution::Fixed)?;
            }
            return Ok(false);
        }
        if run.result != "error" && !is_tool_error {
            return Ok(false);
        }

        let failure = run.failure.clone().unwrap_or(BotRoutineFailure {
            kind: BotRoutineFailureKind::Other,
            code: "run_failed".into(),
            detail: None,
            tool_name: None,
        });

        let attempt = match trigger {
            RecoveryRunTrigger::Retry { attempt, .. } => *attempt,
            _ => 0,
        };
        let plan = if trigger_is_retriable(trigger) {
            retry_plan(&failure, attempt, run.finished_at, task.next_run_at)
        } else {
            None
        };

        if let Some(plan) = plan
            && (task.enabled || task.is_once)
            && (self.deps.can_retry_routine_request)(bot_id, &run.id).unwrap_or(false)
        {
            let (failed_run_id, orig_verified) = match trigger {
                RecoveryRunTrigger::Retry { failed_run_id, verified_tool_free, .. } => {
                    (failed_run_id.clone(), *verified_tool_free)
                }
                _ => (run.id.clone(), true),
            };
            let original_safe =
                orig_verified || (self.deps.can_retry_routine_request)(bot_id, &failed_run_id).unwrap_or(false);
            if original_safe
                && (self.deps.add_routine_retry)(
                    &task.id,
                    AddRoutineRetryInput {
                        failed_run_id,
                        attempt: plan.attempt,
                        at: plan.at,
                        verified_tool_free: true,
                    },
                )?
            {
                return Ok(true);
            }
        }

        if let (Some(section), Some(body)) = (settings_section(failure.kind), needs_person_body(failure.kind))
            && needs_person(failure.kind)
        {
            (self.deps.raise_issue)(BotIssueRaise {
                bot_id: bot_id.clone(),
                kind: BotIssueKind::RoutineFailed,
                dedupe_key: routine_failed_key(&task.id),
                title: format!("{name} needs you"),
                body: body.to_owned(),
                routine_id: Some(task.id.clone()),
                access: None,
                actions: vec![BotIssueAction::OpenSettings { section: section.to_owned() }],
                quiet: false,
            })?;
            let _ = (self.deps.resolve_issue)(bot_id, &routine_blocked_key(&task.id), BotIssueResolution::Superseded)?;
            if matches!(failure.kind, BotRoutineFailureKind::SignIn | BotRoutineFailureKind::AccessChanged)
                && let Some(ref cb) = self.deps.after_person_failure
            {
                cb(bot_id, &task.id);
            }
        }

        if !task.enabled {
            return Ok(false);
        }
        let since = task.enabled_at.unwrap_or(0);
        let all_runs = (self.deps.runs)(&task.id)?;
        let recent: Vec<RecoveryScheduledRun> = all_runs.into_iter().filter(|r| r.finished_at > since).collect();
        let streak = failure_streak(&fire_outcomes(&recent));
        if streak.count < BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD {
            return Ok(false);
        }
        let Some(streak_kind) = streak.kind else {
            return Ok(false);
        };
        (self.deps.pause_after_failed_run)(&task.id, &run.id)?;
        let _ = (self.deps.resolve_issue)(bot_id, &routine_failed_key(&task.id), BotIssueResolution::Superseded)?;
        (self.deps.raise_issue)(BotIssueRaise {
            bot_id: bot_id.clone(),
            kind: BotIssueKind::RoutinePaused,
            dedupe_key: routine_paused_key(&task.id),
            title: format!("Paused {name}"),
            body: format!(
                "It failed {} times in a row. {}",
                BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD,
                streak_sentence(streak_kind)
            ),
            routine_id: Some(task.id.clone()),
            access: None,
            actions: vec![BotIssueAction::ResumeRoutine { routine_id: task.id.clone() }],
            quiet: false,
        })?;
        Ok(false)
    }
}
