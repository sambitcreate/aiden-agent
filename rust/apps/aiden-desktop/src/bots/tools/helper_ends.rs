//! What a Bot's helper leaves behind when it ends.

use aiden_hooks::{SubagentStop, SurfaceHooks, observe_subagent_stop};
use aiden_subagents::contracts::SubagentTaskStatus;
use aiden_subagents::wire::SubagentRole;
use serde_json::{Value, json};

/// Tells the person's SubagentStop hooks, and returns the helper's line in the Bot's answer. `ids` are
/// the turn's and the run's.
pub(super) fn ended(
    hooks: Option<&SurfaceHooks>,
    [generation_id, run_id]: [&str; 2],
    role: SubagentRole,
    label: &str,
    status: SubagentTaskStatus,
    summary: &str,
) -> Value {
    let status = match status {
        SubagentTaskStatus::Completed => "completed",
        SubagentTaskStatus::Failed => "failed",
        SubagentTaskStatus::TimedOut => "timed_out",
        SubagentTaskStatus::Interrupted => "interrupted",
    };
    if let Some(hooks) = hooks {
        let ended = SubagentStop { generation_id, run_id, role: role.as_str(), label, status, summary };
        observe_subagent_stop(hooks, &ended);
    }
    json!({ "role": role, "label": label, "status": status, "summary": summary })
}
