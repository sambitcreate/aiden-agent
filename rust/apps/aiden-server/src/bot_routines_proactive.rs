//! What a routine's turn may do on `aiden serve` (`packages/cli/src/{bot-durable,bots,schedules}.ts`).

use aiden_bots::mcp_inventory::{BotMcpRemoteTool, bot_composio_service_descriptor};
use aiden_bots::proactive::{RoutineApprovedReadContext, routine_approved_read_call_allowed};
use aiden_schedule::service::ScheduledRunTrigger;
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

/// Check whether an unattended serve routine MCP call is covered by the routine's `approved_reads`.
/// Allows approved read-only actions immediately; refuses everything else without waiting for approval.
pub fn check_cli_routine_mcp_call(
    approved_reads: Option<&[String]>,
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
        approved_reads,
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
