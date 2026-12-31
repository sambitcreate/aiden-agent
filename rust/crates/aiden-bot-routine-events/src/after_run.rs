//! Healing for event routines after a run completes (`main/services/bot-routine-events/after-run.ts`).

use std::sync::Arc;

use aiden_bots::health::BotRoutineFailureKind;
use aiden_bots::issues::{BotIssueAction, BotIssueKind, BotIssueRaise};
use aiden_bots::routine_recovery::{
    BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD, RecoveryScheduledRun, failure_streak, fire_outcomes, routine_blocked_key,
};
use aiden_bots::scheduled_routines::{ScheduledRun, ScheduledTask};

use crate::store::BotEventRoutineStore;
use crate::util::BoxFuture;

/// Ports for [`event_routine_after_run`].
pub struct EventRoutineAfterRunPorts {
    pub store: BotEventRoutineStore,
    pub runs: Arc<dyn Fn(String) -> BoxFuture<'static, Result<Vec<ScheduledRun>, String>> + Send + Sync>,
    pub raise_issue: Arc<dyn Fn(BotIssueRaise) -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    pub resolve_issue: Arc<dyn Fn(String, String, String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    pub changed: Arc<dyn Fn(String) + Send + Sync>,
}

fn to_recovery_run(run: &ScheduledRun) -> RecoveryScheduledRun {
    RecoveryScheduledRun {
        id: run.id.clone(),
        task_id: run.task_id.clone(),
        started_at: run.started_at,
        finished_at: run.finished_at,
        result: run.result.clone(),
        output: run.output.clone(),
        error: run.error.clone(),
        failure: run.failure.clone(),
        claim_check: run.claim_check.clone(),
    }
}

/// `eventRoutineAfterRun`.
pub async fn event_routine_after_run(
    task: &ScheduledTask,
    run: &ScheduledRun,
    ports: &EventRoutineAfterRunPorts,
) -> Result<(), String> {
    let Some(bot_id) = task.bot_id.as_deref() else {
        return Ok(());
    };
    let key = format!("event_failed:{}", task.id);
    let is_tool_error = run.failure.as_ref().is_some_and(|f| f.kind == BotRoutineFailureKind::ToolError);
    if run.result == "success" && !is_tool_error {
        for key in [key, routine_blocked_key(&task.id)] {
            (ports.resolve_issue)(bot_id.to_owned(), key, "fixed".to_owned()).await?;
        }
        return Ok(());
    }
    if run.result != "error" && !is_tool_error {
        return Ok(());
    }
    let recent = (ports.runs)(task.id.clone()).await?;
    let recovery_runs: Vec<RecoveryScheduledRun> = recent.iter().map(to_recovery_run).collect();
    let streak = failure_streak(&fire_outcomes(&recovery_runs));
    let kind = run.failure.as_ref().map(|f| f.kind);
    let needs_person = matches!(
        kind,
        Some(BotRoutineFailureKind::SignIn | BotRoutineFailureKind::AccessChanged | BotRoutineFailureKind::ModelSetup)
    );
    if streak.count >= BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD {
        ports.store.pause(bot_id, &task.id).await?;
        (ports.changed)(bot_id.to_owned());
        (ports.raise_issue)(BotIssueRaise {
            bot_id: bot_id.to_owned(),
            kind: BotIssueKind::RoutinePaused,
            dedupe_key: key,
            title: format!("Turned off {}", task.name),
            body: format!(
                "It failed {BOT_ROUTINE_FAILURE_PAUSE_THRESHOLD} times in a row. Turn it back on in the Bot's profile when it's fixed."
            ),
            routine_id: Some(task.id.clone()),
            access: None,
            actions: vec![],
            quiet: false,
        })
        .await?;
    } else if needs_person {
        let (body, section) = match kind {
            Some(BotRoutineFailureKind::SignIn) => ("Sign in to your AI provider again so it can run.", "providers"),
            Some(BotRoutineFailureKind::ModelSetup) => ("This Bot needs a working AI model.", "model"),
            _ => ("This Bot's model or access changed. Check its settings.", "access"),
        };
        (ports.raise_issue)(BotIssueRaise {
            bot_id: bot_id.to_owned(),
            kind: BotIssueKind::RoutineFailed,
            dedupe_key: key,
            title: format!("{} needs you", task.name),
            body: body.to_owned(),
            routine_id: Some(task.id.clone()),
            access: None,
            actions: vec![BotIssueAction::OpenSettings { section: section.to_owned() }],
            quiet: false,
        })
        .await?;
        (ports.resolve_issue)(bot_id.to_owned(), routine_blocked_key(&task.id), "superseded".to_owned()).await?;
    }
    Ok(())
}
