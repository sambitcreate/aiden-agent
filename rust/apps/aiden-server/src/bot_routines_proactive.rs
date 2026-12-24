//! What a routine's turn may do on `aiden serve`, and what every durable Bot is told
//! (`packages/cli/src/{bot-durable,bots,schedules}.ts`).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use aiden_bots::ingress::{bot_ingress_allows_tool, bot_ingress_refusal, bot_turn_attended};
use aiden_bots::mcp_inventory::{BotMcpRemoteTool, bot_composio_service_descriptor};
use aiden_bots::memory::tool::with_bot_memory_ingress;
use aiden_bots::memory::{BotMemoryTarget, bot_memory_claims_no_reach_out};
use aiden_bots::proactive::{RoutineApprovedReadContext, routine_approved_read_call_allowed};
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::ScheduledTask;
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

pub(crate) fn routine_task_id_from_request(request_id: &str) -> Option<&str> {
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
        .find(|task| task.id == task_id && task.bot_id.as_deref() == Some(bot_id) && task.wake_up.is_none())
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
pub fn durable_bot_system_prompt(
    name: &str,
    instructions: &str,
    working_dir: &Path,
    memory: &str,
    offered: &HashSet<String>,
) -> String {
    let mut parts = vec![
        format!(
            "You are {name}. Follow these Bot instructions within the granted tools and access:\n{}",
            instructions.trim()
        ),
        format!(
            "Working directory: {}. Use only the offered tools within their granted locations.",
            working_dir.display()
        ),
        aiden_bots::system_prompt::bot_routine_guidance(offered),
    ];
    if !memory.trim().is_empty() {
        parts.push(format!("Bot memory:\n{}", memory.trim()));
    }
    parts.join("\n\n")
}

/// A Bot's memory without the lines that say it can't write first, when this turn lets it plan
/// routines (`renderBotMemorySection` with `canSchedule`).
pub fn usable_memory(memory: &str, offered: &HashSet<String>) -> String {
    if !offered.contains(aiden_bots::system_prompt::BOT_ROUTINES_TOOL_NAME) {
        return memory.to_owned();
    }
    let kept = |line: &&str| !bot_memory_claims_no_reach_out(line, BotMemoryTarget::Memory);
    memory.split_inclusive('\n').filter(kept).collect()
}

#[cfg(test)]
mod tests {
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
    fn old_notes_never_say_a_bot_that_plans_routines_cannot() {
        let memory = "- Likes tea.\n- I can't message you first.\n";
        assert_eq!(usable_memory(memory, &HashSet::new()), memory);
        assert_eq!(usable_memory(memory, &HashSet::from(["routines".to_owned()])), "- Likes tea.\n");
    }
}
