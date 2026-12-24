//! Proactive Bot routines support for `aiden serve` (`packages/cli/src/{bot-durable,bots,schedules}.ts`).
//!
//! Enriches CLI Bot routine runs with saved `routine_notes` + matching `waits.json` entries and
//! `[SILENT]` instructions, collapses `[SILENT]` / `routine_no_update` turns to
//! [`ScheduledRunResult::Silent`], and cleans up routine waits/notes on removal or Bot deletion.

use std::path::Path;
use std::sync::Arc;

use aiden_bots::ingress::{bot_ingress_allows_tool, bot_ingress_refusal, bot_turn_attended};
use aiden_bots::mcp_inventory::{BotMcpRemoteTool, bot_composio_service_descriptor};
use aiden_bots::memory::tool::with_bot_memory_ingress;
use aiden_bots::proactive::{
    BotWaitStore, BotWaitStoreOptions, RoutineApprovedReadContext, render_active_bot_waits,
    routine_approved_read_call_allowed,
};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_schedule::bot_routine::{bot_routine_message, is_silent_bot_routine_reply};
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};
use serde_json::Value;

use crate::active_bot_turns::WAITS_FOR_RESUME;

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
    /// The input's request id, which says who started the turn.
    pub request_id: String,
    pub task_id: Option<String>,
    pub approved_read_actions: Option<Vec<String>>,
}

impl CliRoutineTurnContext {
    /// Why this turn may not use `name`, if it may not. The model is still offered the chat's usual
    /// tools; a call is refused (`withBotMemoryIngress(botIngressAllowsTool)`, bot-durable.ts:659).
    pub fn refusal(&self, name: &str) -> Option<String> {
        let input = [Some(self.request_id.as_str())];
        // `subagents` is the server's name for main's `subagent`.
        let known = if name == "subagents" { "subagent" } else { name };
        let allows = with_bot_memory_ingress(Arc::new(bot_ingress_allows_tool));
        (!allows(known, &input)).then(|| bot_ingress_refusal(name, &input))
    }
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
    let req_id = request_id.filter(|id| !bot_turn_attended(&[Some(id)]))?;
    let task_id = routine_task_id_from_request(req_id);
    let approved_read_actions = task_id.and_then(|tid| read_task_approved_read_actions(agent_dir, bot_id, tid));
    Some(CliRoutineTurnContext {
        request_id: req_id.to_owned(),
        task_id: task_id.map(str::to_owned),
        approved_read_actions,
    })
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

/// One fire of a Bot routine, and the run each way it ends is recorded as.
pub struct CliRoutineFire {
    pub task_id: String,
    pub run_id: String,
    pub started_at: i64,
    pub by_hand: bool,
}

impl CliRoutineFire {
    fn ended(self, result: ScheduledRunResult) -> ScheduledRun {
        ScheduledRun {
            id: self.run_id,
            task_id: self.task_id,
            started_at: self.started_at,
            finished_at: aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
            result,
            output: String::new(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: self.by_hand.then_some(true),
        }
    }

    /// The Bot is paused, waits for Resume, or already ran this fire (`paused_by_person`,
    /// `bot_paused`, `duplicate`; scheduled-bot-routines.ts:443-453, 535-537).
    pub fn skipped(self, reason: &str) -> ScheduledRun {
        ScheduledRun { skip_reason: Some(reason.to_owned()), ..self.ended(ScheduledRunResult::Skipped) }
    }

    /// The person stopped the run itself (scheduled-bot-routines.ts:730-733).
    pub fn cancelled(self) -> ScheduledRun {
        ScheduledRun {
            error: Some("Routine was cancelled.".to_owned()),
            cancelled: Some(true),
            ..self.ended(ScheduledRunResult::Blocked)
        }
    }

    /// What the Bot's turn came to. A turn that was cut short never counts as done
    /// (scheduled-bot-routines.ts:512-516, 566-589).
    pub fn finish(self, sent: Result<Value, String>, cancelled: bool, paused: bool) -> ScheduledRun {
        let failed =
            |fire: Self, error: String| ScheduledRun { error: Some(error), ..fire.ended(ScheduledRunResult::Error) };
        let answer = match sent {
            Ok(answer) => answer,
            Err(_) if cancelled => return self.cancelled(),
            // Paused or interrupted between the state check and the send.
            Err(error) if error.starts_with("paused_by_person:") => return self.skipped("paused_by_person"),
            Err(error) if error == WAITS_FOR_RESUME => return self.skipped("bot_paused"),
            Err(error) => return failed(self, error),
        };
        if answer.get("deduped").and_then(Value::as_bool) == Some(true) {
            return self.skipped("duplicate");
        }
        if answer.get("status").and_then(Value::as_str) == Some("interrupted") {
            if cancelled {
                return self.cancelled();
            }
            // The person paused the Bot mid-run on purpose, so nothing failed.
            if paused {
                return self.skipped("paused_by_person");
            }
            return failed(self, "The Bot was interrupted while working on this routine.".to_owned());
        }
        let reply = answer.get("reply").and_then(Value::as_str).unwrap_or_default();
        if is_silent_bot_routine_reply(reply) {
            return self.ended(ScheduledRunResult::Silent);
        }
        ScheduledRun { output: reply.to_owned(), ..self.ended(ScheduledRunResult::Success) }
    }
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

        let fire =
            || CliRoutineFire { task_id: "r1".to_owned(), run_id: "run-1".to_owned(), started_at: 10, by_hand: false };
        let silent = fire().finish(Ok(serde_json::json!({ "reply": "[SILENT]" })), false, false);
        assert_eq!((silent.result, silent.output.as_str()), (ScheduledRunResult::Silent, ""));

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
