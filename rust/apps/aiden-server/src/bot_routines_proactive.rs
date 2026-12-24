//! Proactive Bot routines support for `aiden serve` (`packages/cli/src/{bot-durable,bots,schedules}.ts`).
//!
//! Enriches CLI Bot routine runs with saved `routine_notes` + matching `waits.json` entries and
//! `[SILENT]` instructions, collapses `[SILENT]` / `routine_no_update` turns to
//! [`ScheduledRunResult::Silent`], and cleans up routine waits/notes on removal or Bot deletion.

use std::path::Path;
use std::sync::Arc;

use aiden_bots::mcp_inventory::{BotMcpRemoteTool, bot_composio_service_descriptor};
use aiden_bots::proactive::{
    BotWaitStore, BotWaitStoreOptions, RoutineApprovedReadContext, RoutineNoUpdateTracker, render_active_bot_waits,
    routine_approved_read_call_allowed,
};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_schedule::bot_routine::{bot_routine_message, is_silent_bot_routine_reply};
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};
use serde_json::Value;

/// Unattended routine MCP refusal message (mirrors `packages/cli/src/bot-durable.ts:606`).
pub const CLI_ROUTINE_APPROVAL_REFUSED: &str =
    "This connection step needs the person to approve it, and nobody is watching a routine run.";

/// Unattended routine non-MCP approval refusal message.
pub const CLI_ROUTINE_STEP_APPROVAL_REFUSED: &str =
    "This step needs the person to approve it, and nobody is watching a routine run.";

/// Refusal message when a Bot routine fires while durable mode is disabled (`packages/cli/src/schedules.ts`).
pub const CLI_ROUTINE_DURABLE_REQUIRED: &str =
    "Durable Bot routines are not available on this computer. Run `aiden bots enable-durable` first.";

/// Set on `DurableBotToolExecutor` for a turn no person started: a routine, or another Bot's message.
/// Nobody answers an approval for it (`botTurnAttended`, bot-tool-policy.ts).
#[derive(Debug, Clone)]
pub struct CliRoutineTurnContext {
    pub task_id: Option<String>,
    pub approved_read_actions: Option<Vec<String>>,
}

/// Format the canonical `routine:<taskId>:<fireTime>` run/request id for `aiden serve` Bot routines
/// so per-run spending rules (`routineRunUsd`) and restart dedupe apply (`bot-routine-executor.ts`).
pub fn cli_bot_routine_request_id(
    task_id: &str,
    trigger: &ScheduledRunTrigger,
    started_at: i64,
    explicit_run_id: Option<&str>,
) -> String {
    if let Some(rid) = explicit_run_id.filter(|id| id.starts_with("routine:")) {
        return rid.to_owned();
    }
    let fire_time = match trigger {
        ScheduledRunTrigger::Automatic { fire_time } => *fire_time,
        ScheduledRunTrigger::Manual { .. } | ScheduledRunTrigger::Event { .. } => started_at,
    };
    format!("routine:{task_id}:{fire_time}")
}

fn routine_task_id_from_request(request_id: &str) -> Option<&str> {
    let rest = request_id.strip_prefix("routine:")?;
    if rest.starts_with("chatdone:") {
        return None;
    }
    let (task_id, _) = rest.split_once(':')?;
    (!task_id.is_empty()).then_some(task_id)
}

fn read_task_approved_read_actions(agent_dir: &Path, bot_id: &str, task_id: &str) -> Option<Vec<String>> {
    let raw = std::fs::read_to_string(agent_dir.join("schedules.json")).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let tasks_val = value.get("tasks").unwrap_or(&value);
    let tasks: Vec<ScheduledTask> = serde_json::from_value(tasks_val.clone()).ok()?;
    tasks
        .into_iter()
        .find(|task| task.id == task_id && task.bot_id.as_deref() == Some(bot_id))
        .and_then(|task| task.approved_read_actions)
}

/// The context for a turn no person started, or `None` for a message the person sent. Only a routine
/// has approved reads; a turn started by another Bot has none.
pub fn resolve_cli_routine_turn_context(
    agent_dir: &Path,
    bot_id: &str,
    request_id: Option<&str>,
) -> Option<CliRoutineTurnContext> {
    let req_id = request_id?;
    if !["routine:", "botreply:"].iter().any(|prefix| req_id.starts_with(prefix)) {
        return None;
    }
    let task_id = routine_task_id_from_request(req_id);
    let approved_read_actions = task_id.and_then(|tid| read_task_approved_read_actions(agent_dir, bot_id, tid));
    Some(CliRoutineTurnContext { task_id: task_id.map(str::to_owned), approved_read_actions })
}

/// Check whether an unattended serve routine MCP call is covered by the task's `approvedReadActions`.
/// Allows approved read-only actions immediately; refuses everything else without waiting for approval.
pub fn check_cli_routine_mcp_call(
    ctx: &CliRoutineTurnContext,
    server_id: &str,
    remote_descriptor: &BotMcpRemoteTool,
    args: &Value,
) -> Result<(), &'static str> {
    let is_composio_service = remote_descriptor == &bot_composio_service_descriptor();
    let destructive = remote_descriptor
        .annotations
        .as_ref()
        .and_then(|a| a.get("destructiveHint"))
        .and_then(aiden_json::Value::as_bool)
        == Some(true);
    let allowed = routine_approved_read_call_allowed(
        ctx.approved_read_actions.as_deref(),
        Some(args),
        &RoutineApprovedReadContext {
            is_composio_service,
            server_id: Some(server_id),
            remote_name: Some(remote_descriptor.name.as_str()),
            destructive,
        },
    );
    if allowed { Ok(()) } else { Err(CLI_ROUTINE_APPROVAL_REFUSED) }
}

/// The system prompt of a durable Bot turn (`packages/cli/src/bots.ts:711-716`, then
/// `bot-durable.ts:385-389`), followed by the Bot's memory.
pub fn durable_bot_system_prompt(name: &str, instructions: &str, working_dir: &Path, memory: &str) -> String {
    let mut parts = vec![
        format!(
            "You are {name}. Follow these Bot instructions within the granted tools and access:\n{}",
            instructions.trim()
        ),
        format!(
            "Working directory: {}. Use only the offered tools within their granted locations.",
            working_dir.display()
        ),
        // The server offers its Bots no `routines` tool.
        aiden_bots::system_prompt::bot_routine_guidance(&std::collections::HashSet::new()),
    ];
    if !memory.trim().is_empty() {
        parts.push(format!("Bot memory:\n{}", memory.trim()));
    }
    parts.join("\n\n")
}

/// Build the full prompt sent to a CLI Bot routine turn (notes + open waits + `[SILENT]` rule).
pub fn compose_cli_bot_routine_prompt(agent_dir: &Path, bot_id: &str, routine_id: &str, raw_prompt: &str) -> String {
    let dir_for_notes = agent_dir.to_path_buf();
    let notes_store = BotRoutineNotesStore::new(
        Arc::new(move || dir_for_notes.clone()),
        Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
    );
    let notes = notes_store.render(bot_id, routine_id).unwrap_or_default();

    let dir_for_waits = agent_dir.to_path_buf();
    let wait_store = BotWaitStore::new(BotWaitStoreOptions::new(move || dir_for_waits.clone()));
    let waits = wait_store
        .matching_for_routine(bot_id, routine_id)
        .map(|records| render_active_bot_waits(&records))
        .unwrap_or_default();

    let prefix = [notes, waits].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
    bot_routine_message(raw_prompt, &prefix, "")
}

/// A fire that never reached the Bot: it is paused, waits for Resume, or already ran this fire
/// (`paused_by_person`, `bot_paused`, `duplicate`; scheduled-bot-routines.ts:443-453, 535-537).
pub fn skipped_cli_bot_routine_run(
    task_id: String,
    run_id: String,
    started_at: i64,
    by_hand: bool,
    reason: &str,
) -> ScheduledRun {
    ScheduledRun {
        id: run_id,
        task_id,
        started_at,
        finished_at: started_at,
        result: ScheduledRunResult::Skipped,
        output: String::new(),
        error: None,
        chat_id: None,
        cancelled: None,
        skip_reason: Some(reason.to_owned()),
        by_hand: by_hand.then_some(true),
    }
}

/// Input to [`finalize_cli_bot_routine_run`].
pub struct FinalizeCliBotRoutineRun<'a> {
    pub task_id: String,
    pub run_id: String,
    pub bot_id: &'a str,
    pub started_at: i64,
    pub finished_at: i64,
    pub by_hand: bool,
    pub outcome: Result<String, String>,
    pub no_update: Option<&'a RoutineNoUpdateTracker>,
}

/// Build the final [`ScheduledRun`] for a CLI Bot routine turn, collapsing `[SILENT]` replies or
/// `routine_no_update` markers into [`ScheduledRunResult::Silent`].
pub fn finalize_cli_bot_routine_run(input: FinalizeCliBotRoutineRun<'_>) -> ScheduledRun {
    let FinalizeCliBotRoutineRun { task_id, run_id, bot_id, started_at, finished_at, by_hand, outcome, no_update } =
        input;
    match outcome {
        Ok(reply) => {
            let marked = no_update.is_some_and(|tracker| tracker.consume(bot_id, &run_id));
            if marked || is_silent_bot_routine_reply(&reply) {
                ScheduledRun {
                    id: run_id,
                    task_id,
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Silent,
                    output: String::new(),
                    error: None,
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                }
            } else {
                ScheduledRun {
                    id: run_id,
                    task_id,
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Success,
                    output: reply,
                    error: None,
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                }
            }
        }
        Err(err) => {
            if let Some(tracker) = no_update {
                tracker.consume(bot_id, &run_id);
            }
            ScheduledRun {
                id: run_id,
                task_id,
                started_at,
                finished_at,
                result: ScheduledRunResult::Error,
                output: String::new(),
                error: Some(err),
                chat_id: None,
                cancelled: None,
                skip_reason: None,
                by_hand: by_hand.then_some(true),
            }
        }
    }
}

/// Convenience wrapper for `aiden serve` when no in-memory `routine_no_update` tracker is mounted.
pub fn finalize_cli_bot_routine_outcome(
    task_id: String,
    run_id: String,
    started_at: i64,
    finished_at: i64,
    by_hand: bool,
    outcome: Result<String, String>,
) -> ScheduledRun {
    finalize_cli_bot_routine_run(FinalizeCliBotRoutineRun {
        task_id,
        run_id,
        bot_id: "",
        started_at,
        finished_at,
        by_hand,
        outcome,
        no_update: None,
    })
}

/// Clean up persisted routine waits and notes when a Bot routine is removed in `aiden serve`.
pub fn clear_cli_bot_routine_state(agent_dir: &Path, bot_id: &str, routine_id: &str) {
    let dir_for_waits = agent_dir.to_path_buf();
    let waits = BotWaitStore::new(BotWaitStoreOptions::new(move || dir_for_waits.clone()));
    waits.clear_for_routine(bot_id, routine_id).ok();

    let dir_for_notes = agent_dir.to_path_buf();
    let notes = BotRoutineNotesStore::new(
        Arc::new(move || dir_for_notes.clone()),
        Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
    );
    notes.clear(bot_id, routine_id).ok();
}

/// Fence and delete persisted waits when a Bot is deleted in `aiden serve`.
pub fn forget_cli_bot_waits(agent_dir: &Path, bot_id: &str) {
    let dir_for_waits = agent_dir.to_path_buf();
    let waits = BotWaitStore::new(BotWaitStoreOptions::new(move || dir_for_waits.clone()));
    waits.forget_bot(bot_id).ok();
}

#[cfg(test)]
mod tests {
    use aiden_bots::proactive::CreateBotWaitInput;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn only_a_message_the_person_sent_waits_for_an_approval() {
        let dir = tempdir().unwrap();
        let task = ScheduledTask {
            id: "r1".to_owned(),
            bot_id: Some("bot:cli".to_owned()),
            approved_read_actions: Some(vec!["cal:list_events".to_owned()]),
            ..ScheduledTask::default()
        };
        std::fs::write(dir.path().join("schedules.json"), serde_json::json!({ "tasks": [task] }).to_string()).unwrap();
        let context = |id: &str| resolve_cli_routine_turn_context(dir.path(), "bot:cli", Some(id));

        assert!(context("5e8a3f5c-6f0f-4a55-9a53-9a3a1f7f0c11").is_none());
        let routine = context("routine:r1:1700000000000").expect("nobody watches a routine");
        assert_eq!(routine.approved_read_actions, Some(vec!["cal:list_events".to_owned()]));
        let message = context("botreply:bmsg_1:1").expect("nobody watches a turn another Bot started");
        assert_eq!(message.approved_read_actions, None);
        // Another Bot's routine never lends its approved reads.
        let other = resolve_cli_routine_turn_context(dir.path(), "bot:other", Some("routine:r1:1700000000000"));
        assert_eq!(other.expect("still unattended").approved_read_actions, None);
    }

    #[test]
    fn cli_bot_routine_prompt_silence_and_cleanup() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let wait_store = BotWaitStore::new(BotWaitStoreOptions::new({
            let root = root.clone();
            move || root.clone()
        }));
        wait_store
            .open(
                "bot:cli",
                CreateBotWaitInput {
                    note: "Watch PR #42".to_owned(),
                    routine_id: Some("r1".to_owned()),
                    ttl_hours: Some(24.0),
                },
            )
            .unwrap();

        let composed = compose_cli_bot_routine_prompt(&root, "bot:cli", "r1", "Check PR status.");
        assert!(composed.contains("<open_waits>"));
        assert!(composed.contains("Watch PR #42"));
        assert!(composed.contains("[SILENT]"));

        // `[SILENT]` reply collapses to ScheduledRunResult::Silent.
        let silent = finalize_cli_bot_routine_run(FinalizeCliBotRoutineRun {
            task_id: "r1".to_owned(),
            run_id: "run-1".to_owned(),
            bot_id: "bot:cli",
            started_at: 10,
            finished_at: 20,
            by_hand: false,
            outcome: Ok("[SILENT]".to_owned()),
            no_update: None,
        });
        assert_eq!(silent.result, ScheduledRunResult::Silent);
        assert!(silent.output.is_empty());

        // `routine_no_update` tracker collapses filler reply to Silent.
        let tracker = RoutineNoUpdateTracker::new();
        tracker.mark("bot:cli", "run-2");
        let quiet = finalize_cli_bot_routine_run(FinalizeCliBotRoutineRun {
            task_id: "r1".to_owned(),
            run_id: "run-2".to_owned(),
            bot_id: "bot:cli",
            started_at: 10,
            finished_at: 20,
            by_hand: false,
            outcome: Ok("Nothing new.".to_owned()),
            no_update: Some(&tracker),
        });
        assert_eq!(quiet.result, ScheduledRunResult::Silent);

        // Cleanup removes waits bound to routine r1, and forget_cli_bot_waits removes Bot waits.
        clear_cli_bot_routine_state(&root, "bot:cli", "r1");
        assert!(wait_store.list("bot:cli").unwrap().is_empty());
        wait_store
            .open(
                "bot:cli",
                CreateBotWaitInput { note: "General wait".to_owned(), routine_id: None, ttl_hours: Some(24.0) },
            )
            .unwrap();
        forget_cli_bot_waits(&root, "bot:cli");
        assert!(wait_store.list("bot:cli").unwrap().is_empty());
    }
}
