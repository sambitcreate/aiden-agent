//! The JavaScript checks the desktop runs for scheduled tasks without a model
//! (`main/services/schedule-execution.ts` `executeCodemodeCheck`): cron pre-checks, watches, MCP
//! event filters and **Test check**, each with the tools its task may use and nothing else.

use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};

use aiden_agent_core::{AgentTool, SpecTool};
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::scheduled_checks::ScheduledCheck;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, SystemClock};
use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::codemode::{CodemodeAstScanResult, ScheduledCodemodeOutcome, scan_scheduled_codemode_ast};
use aiden_schedule::codemode_triggers::{CodemodeCheckRequest, TaskCompletion};
use aiden_schedule::execution_policy::scheduled_generation_tool_policy;
use aiden_schedule::precheck::{PrecheckRunnerPort, PrecheckStateRecord};
use aiden_schedule::service::ScheduleServiceCore;
use aiden_schedule::trigger::ScheduledTaskCodemodeTestResult;
use aiden_schedule::types::{ScheduledMcpServerBinding, ScheduledTask};
use aiden_schedule::{ScheduledTaskExecutionBoundary, assert_assistant_schedule_execution_boundary};
use aiden_tools::coding::{APPROVAL_TOOL_NAMES, CodingToolsOptions, build_coding_tools};
use aiden_tools::foreground::ReadScope;
use async_trait::async_trait;

use crate::schedule_runtime::{assert_mcp_bindings, ready_workspace_folder};

type Tools = Vec<Arc<dyn AgentTool>>;

/// Runs scheduled checks with this profile's folders and connectors.
pub(crate) struct DesktopChecks {
    pub(crate) stores: Arc<PortableConfigStores>,
    mcp: Arc<McpManager>,
    clock: Arc<dyn Clock>,
    web_ready: Arc<dyn Fn() -> Result<bool, String> + Send + Sync>,
    /// The service that turns a finished task off; it is built after the execution that owns this.
    core: OnceLock<Weak<ScheduleServiceCore>>,
}

/// A folder's coding tools without the ones that ask first: nobody attends a check.
fn workspace_tools(folder: &Path) -> Tools {
    let mut options = CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new()));
    options.reads = ReadScope::owned_by(format!("workspace-root:{}", folder.display()));
    build_coding_tools(folder.to_path_buf(), options)
        .into_iter()
        .filter(|spec| !APPROVAL_TOOL_NAMES.contains(&spec.name.as_str()))
        .map(|spec| Arc::new(SpecTool(spec)) as Arc<dyn AgentTool>)
        .collect()
}

/// `collectMcpAgentTools(servers, { strict: true })`: every approved server answers, or no check. A
/// check that is cancelled is dropped, which ends the wait.
async fn mcp_tools(
    mcp: &Arc<McpManager>,
    ids: Vec<String>,
    bindings: Option<Vec<ScheduledMcpServerBinding>>,
) -> Result<Tools, String> {
    if let Some(bindings) = bindings {
        let mcp = Arc::clone(mcp);
        let checked = tokio::task::spawn_blocking(move || assert_mcp_bindings(&mcp, &bindings)).await;
        checked.map_err(|error| error.to_string())??;
    }
    mcp.strict_tools_or_drop(Some(&ids), None).await.map(|listed| listed.tools)
}

impl DesktopChecks {
    pub(crate) fn new(
        stores: Arc<PortableConfigStores>,
        mcp: Arc<McpManager>,
        clock: Arc<dyn Clock>,
        web_ready: Arc<dyn Fn() -> Result<bool, String> + Send + Sync>,
    ) -> Self {
        Self { stores, mcp, clock, web_ready, core: OnceLock::new() }
    }

    pub(crate) fn set_core(&self, core: &Arc<ScheduleServiceCore>) {
        drop(self.core.set(Arc::downgrade(core)));
    }

    /// `assembleCodemodeTools(task)`: the project folder's reading tools, or the approved
    /// connectors of a Full task; never both, and never a tool a check may not have.
    async fn task_tools(&self, task: &ScheduledTask) -> Result<Tools, String> {
        assert_assistant_schedule_execution_boundary(&ScheduledTaskExecutionBoundary {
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
        })?;
        let policy = scheduled_generation_tool_policy(task, || (self.web_ready)());
        let mut tools = Vec::new();
        if task.workspace_id.is_some() {
            if let Some(folder) = ready_workspace_folder(&self.stores, task.workspace_id.as_deref())? {
                tools = workspace_tools(&folder);
            }
        } else if policy.allow_mcp_tools
            && let Some(ids) = policy.mcp_server_ids.clone().filter(|ids| !ids.is_empty())
        {
            tools = mcp_tools(&self.mcp, ids, policy.mcp_server_bindings.clone()).await?;
        }
        tools.retain(|tool| !policy.exclude_tool_names.contains(tool.name()));
        Ok(tools)
    }

    async fn run(&self, task: &ScheduledTask, check: ScheduledCheck) -> ScheduledCodemodeOutcome {
        // Code that calls no tool needs none, so an offline connector can't stop it.
        let scan = scan_scheduled_codemode_ast(&check.code);
        let needs_none = matches!(&scan, CodemodeAstScanResult::Ok { tools, .. } if tools.is_empty());
        let tools = if needs_none { Ok(Vec::new()) } else { self.task_tools(task).await };
        match tools {
            Ok(tools) => check.run(tools).await,
            Err(error) => ScheduledCodemodeOutcome::Err {
                error,
                unavailable: false,
                logs: Vec::new(),
                tool_calls: Vec::new(),
                duration_ms: 0,
            },
        }
    }

    /// `runCodemode`: a watch's check, or an MCP event's filter.
    pub(crate) async fn run_watch(&self, request: CodemodeCheckRequest) -> ScheduledCodemodeOutcome {
        let CodemodeCheckRequest { task, code, args, state, runs, event } = request;
        let binding = task.codemode_binding.clone();
        let now_ms = self.clock.now_ms();
        self.run(&task, ScheduledCheck { code, binding, args, state, now_ms, runs, event }).await
    }

    /// **Test check** (`testCodemode`): the unsaved code with the chosen folder's or connectors'
    /// tools. [`aiden_schedule::application`] has checked the choice, and that the code needs it.
    pub(crate) async fn test(&self, input: AppTestCodemodeInput) -> Result<ScheduledTaskCodemodeTestResult, String> {
        let ids = input.mcp_server_ids.unwrap_or_default();
        let tools = match ready_workspace_folder(&self.stores, input.workspace_id.as_deref())? {
            Some(folder) => workspace_tools(&folder),
            None if ids.is_empty() => Vec::new(),
            None => mcp_tools(&self.mcp, ids, input.mcp_server_bindings).await?,
        };
        let check = ScheduledCheck {
            code: input.code,
            binding: None,
            args: input.args,
            state: input.state,
            now_ms: self.clock.now_ms(),
            runs: 0,
            event: input.event,
        };
        Ok(check.test(tools).await)
    }
}

#[async_trait]
impl PrecheckRunnerPort for DesktopChecks {
    async fn run_precheck(&self, task: &ScheduledTask, saved: &PrecheckStateRecord) -> ScheduledCodemodeOutcome {
        let Some(precheck) = task.precheck.clone() else {
            return ScheduledCodemodeOutcome::unavailable("This task has no pre-check.");
        };
        let check = ScheduledCheck {
            code: precheck.code,
            binding: task.precheck_binding.clone(),
            args: precheck.args,
            state: Some(saved.state.clone()),
            now_ms: self.clock.now_ms(),
            runs: saved.runs,
            event: None,
        };
        self.run(task, check).await
    }

    async fn complete_task(&self, task_id: &str) {
        if let Some(core) = self.core.get().and_then(Weak::upgrade)
            && let Err(error) = core.complete_task_of_run(task_id, TaskCompletion::Done.as_str()).await
        {
            eprintln!("schedule: Could not turn off a finished task: {error}");
        }
    }
}
