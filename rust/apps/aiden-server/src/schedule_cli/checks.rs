//! The JavaScript checks `aiden serve` runs without a model, with the tools their task may use
//! (`withCodemodeTools` in `packages/cli/src/schedules.ts`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_agent_core::{AgentTool, SpecTool};
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::scheduled_checks::{ScheduledCheck, mcp_binding_details};
use aiden_core::EnvSnapshot;
use aiden_mcp::selection::selected_mcp_servers;
use aiden_schedule::codemode::ScheduledCodemodeOutcome;
use aiden_schedule::tool::assert_scheduled_mcp_server_bindings_for;
use aiden_schedule::trigger::{ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledCodemodeBinding, ScheduledTask};
use serde_json::Value;

use super::state::{CliCodemodeState, SavedCheck};
use crate::serve_hosts::{
    CliWorkspaceFolderPurpose, UNATTENDED_FULL_ACCESS_REQUIRED, assert_cli_workspace_folder_present,
};
use crate::serve_startup::{CliWorkspaceRecord, canonical_folder_matches, load_workspaces};

const MCP_UNAVAILABLE: &str = "An approved scheduled MCP connection is unavailable.";

/// The code a task runs without a model: what it is, and what was approved about it.
pub(crate) struct TaskCheck<'a> {
    pub(crate) code: &'a str,
    pub(crate) args: Option<Value>,
    pub(crate) binding: Option<&'a ScheduledCodemodeBinding>,
}

/// `extractTaskCodemodeSource`.
pub(crate) fn task_check(task: &ScheduledTask) -> Option<TaskCheck<'_>> {
    let binding = task.codemode_binding.as_ref();
    match (&task.trigger, &task.precheck) {
        (Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, args }, .. }), _) => {
            Some(TaskCheck { code, args: args.clone(), binding })
        }
        (Some(ScheduledTaskTrigger::McpEvent { code: Some(code), args, .. }), _) => {
            Some(TaskCheck { code, args: args.clone().map(Value::Object), binding })
        }
        (_, Some(precheck)) => Some(TaskCheck {
            code: &precheck.code,
            args: precheck.args.clone(),
            binding: task.precheck_binding.as_ref(),
        }),
        _ => None,
    }
}

fn assert_folder_present(workspace: &CliWorkspaceRecord) -> Result<(), String> {
    let (folder, purpose) = (Some(workspace.folder_path.as_str()), CliWorkspaceFolderPurpose::Scheduled);
    assert_cli_workspace_folder_present(&workspace.name, folder, &workspace.access, false, purpose)
}

/// The task's workspace, if unattended work may run in it.
pub(crate) fn unattended_workspace(agent_dir: &Path, workspace_id: Option<&str>) -> Result<CliWorkspaceRecord, String> {
    let workspace = load_workspaces(agent_dir)?
        .into_iter()
        .find(|workspace| Some(workspace.id.as_str()) == workspace_id)
        .ok_or("Register and select a workspace before running a schedule.")?;
    assert_folder_present(&workspace)?;
    if workspace.access != "full" || !canonical_folder_matches(&workspace.folder_path) {
        return Err(UNATTENDED_FULL_ACCESS_REQUIRED.to_owned());
    }
    Ok(workspace)
}

/// A workspace a **Test check** may read: any that isn't No Access.
fn readable_workspace(agent_dir: &Path, workspace_id: &str) -> Result<CliWorkspaceRecord, String> {
    const NO_ACCESS: &str = "This workspace has No Access enabled.";
    let workspace = load_workspaces(agent_dir)?
        .into_iter()
        .find(|workspace| workspace.id == workspace_id)
        .ok_or("Register and select a workspace before running a schedule.")?;
    assert_folder_present(&workspace)?;
    if workspace.access == "none" || !canonical_folder_matches(&workspace.folder_path) {
        return Err(NO_ACCESS.to_owned());
    }
    Ok(workspace)
}

/// The task's MCP servers are all still here, on and offered to its workspace. A run also needs
/// them to be exactly the ones that were approved.
pub(crate) fn assert_task_mcp_servers(mcp: &McpManager, task: &ScheduledTask, approved: bool) -> Result<(), String> {
    let ids = task.mcp_server_ids.as_deref().unwrap_or_default();
    let selected = selected_mcp_servers(&mcp.configured_servers(), Some(ids), task.workspace_id.as_deref())
        .map_err(|_| MCP_UNAVAILABLE.to_owned())?;
    if approved {
        let details: Vec<_> = selected.into_iter().map(mcp_binding_details).collect();
        assert_scheduled_mcp_server_bindings_for(&details, task.mcp_server_bindings.as_deref().unwrap_or_default())?;
    }
    Ok(())
}

/// Runs a profile's checks.
pub(crate) struct CliChecks {
    pub(crate) agent_dir: PathBuf,
    pub(crate) env: EnvSnapshot,
    pub(crate) mcp: Arc<dyn Fn() -> Arc<McpManager> + Send + Sync>,
    pub(crate) state: CliCodemodeState,
}

impl CliChecks {
    /// The reading tools of the task's folder and the tools of its MCP servers. `live` is a run
    /// nobody attends: it needs Full access and the servers that were approved.
    async fn tools(&self, task: &ScheduledTask, live: bool) -> Result<Vec<Arc<dyn AgentTool>>, String> {
        let mut tools: Vec<Arc<dyn AgentTool>> = Vec::new();
        if let Some(id) = task.workspace_id.as_deref().filter(|id| !id.is_empty()) {
            let workspace = if live {
                unattended_workspace(&self.agent_dir, Some(id))?
            } else {
                readable_workspace(&self.agent_dir, id)?
            };
            let folder = Path::new(&workspace.folder_path);
            let specs = crate::daemon_turns::cli_workspace_coding_tools(folder, None, true, &self.env)?;
            tools.extend(specs.into_iter().map(|spec| Arc::new(SpecTool(spec)) as Arc<dyn AgentTool>));
        }
        if let Some(ids) = task.mcp_server_ids.clone().filter(|ids| !ids.is_empty()) {
            let mcp = (self.mcp)();
            let (checked, listed) = (Arc::clone(&mcp), task.clone());
            let checked = tokio::task::spawn_blocking(move || assert_task_mcp_servers(&checked, &listed, live)).await;
            checked.map_err(|error| error.to_string())??;
            // A cancelled check is dropped, which ends the wait.
            tools.extend(mcp.strict_tools_or_drop(Some(&ids), task.workspace_id.as_deref()).await?.tools);
        }
        Ok(tools)
    }

    fn check(&self, check: &TaskCheck<'_>, saved: SavedCheck, now_ms: i64) -> ScheduledCheck {
        ScheduledCheck {
            code: check.code.to_owned(),
            binding: check.binding.cloned(),
            args: check.args.clone(),
            state: saved.state,
            now_ms,
            runs: saved.runs,
            event: None,
        }
    }

    /// Runs the task's own check once. An error is a check that couldn't start.
    pub(crate) async fn run(&self, task: &ScheduledTask, now_ms: i64) -> Result<ScheduledCodemodeOutcome, String> {
        let source = task_check(task).ok_or(NO_CHECK)?;
        let saved = self.state.saved(&task.id);
        let tools = self.tools(task, true).await?;
        Ok(self.check(&source, saved, now_ms).run(tools).await)
    }

    /// `aiden schedule test <id>`: the same check as a dry run that saves nothing.
    pub(crate) async fn test(
        &self,
        task: &ScheduledTask,
        now_ms: i64,
    ) -> Result<ScheduledTaskCodemodeTestResult, String> {
        let source = task_check(task).ok_or(NO_CHECK)?;
        let saved = self.state.saved(&task.id);
        let tools = self.tools(task, false).await?;
        Ok(self.check(&source, saved, now_ms).test(tools).await)
    }

    /// Saves what a check that finished returned; nothing for one that failed.
    pub(crate) fn commit(&self, task_id: &str, outcome: &ScheduledCodemodeOutcome, now_ms: i64) -> Result<(), String> {
        let ScheduledCodemodeOutcome::Ok { state, has_state, .. } = outcome else { return Ok(()) };
        let state = has_state.then(|| state.clone().unwrap_or_default());
        self.state.commit(task_id, state.as_ref(), now_ms)
    }
}

const NO_CHECK: &str = "This scheduled task does not have a codemode check or pre-check.";
