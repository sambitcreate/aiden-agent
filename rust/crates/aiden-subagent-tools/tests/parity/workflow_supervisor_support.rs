//! Shared `WorkflowSupervisorHooks` for the `SubagentSupervisor.runPipeline` / `runWorkflow` /
//! `resumeWorkflow` parity cases (TS passes `prepareRun` / `runChild` / … callbacks inline).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_subagent_tools::workflow::script_orchestrator::WorkflowHostCommandResult;
use aiden_subagent_tools::workflow::supervisor::{
    WorkflowChildRunInput, WorkflowHostCommandInput, WorkflowPrepareRunInput, WorkflowPreparedRun,
    WorkflowStagePersistRecord, WorkflowSupervisorHooks, to_requested_capabilities,
};
use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::foreground_persistence::{
    ForegroundModelMeta, ForegroundPersistenceConfig, ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta,
    PrepareForegroundRunInput,
};
use aiden_subagents::run_store_v2::SubagentRunStoreSelection;
use aiden_subagents::wire::{SubagentRole, SubagentWorktreeSummary};
use async_trait::async_trait;
use futures_util::future::BoxFuture;

pub type PrepareFn =
    Arc<dyn Fn(WorkflowPrepareRunInput) -> BoxFuture<'static, Result<WorkflowPreparedRun, String>> + Send + Sync>;
pub type RunChildFn =
    Arc<dyn Fn(WorkflowChildRunInput) -> BoxFuture<'static, Result<SubagentTaskResult, String>> + Send + Sync>;
pub type HostCommandFn = Arc<
    dyn Fn(WorkflowHostCommandInput) -> BoxFuture<'static, Result<WorkflowHostCommandResult, String>> + Send + Sync,
>;

/// The TS supervisor input callbacks as one hooks object.
pub struct TestWorkflowHooks {
    pub prepare: PrepareFn,
    pub run_child: RunChildFn,
    pub base_git_head: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    pub persist_reused: Option<Arc<dyn Fn(WorkflowStagePersistRecord) + Send + Sync>>,
    pub resume_claimed: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub finalize_lane: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub host_command: Option<HostCommandFn>,
    /// TS `resolveCustomAgent`.
    pub custom_agent: Option<CustomAgentFn>,
}

pub type CustomAgentFn =
    Arc<dyn Fn(&str) -> Result<aiden_subagents::custom_agents::ParsedCustomSubagentDefinition, String> + Send + Sync>;

impl TestWorkflowHooks {
    pub fn new(prepare: PrepareFn, run_child: RunChildFn) -> Self {
        Self {
            prepare,
            run_child,
            base_git_head: None,
            persist_reused: None,
            resume_claimed: None,
            finalize_lane: None,
            host_command: None,
            custom_agent: None,
        }
    }
}

#[async_trait]
impl WorkflowSupervisorHooks for TestWorkflowHooks {
    async fn prepare_run(&self, input: WorkflowPrepareRunInput) -> Result<WorkflowPreparedRun, String> {
        (self.prepare)(input).await
    }
    async fn run_child(&self, input: WorkflowChildRunInput) -> Result<SubagentTaskResult, String> {
        (self.run_child)(input).await
    }
    async fn read_base_git_head_sha(&self) -> Option<String> {
        self.base_git_head.as_ref().and_then(|f| f())
    }
    async fn persist_reused_workflow_stage(&self, stage: WorkflowStagePersistRecord) {
        if let Some(f) = self.persist_reused.as_ref() {
            f(stage);
        }
    }
    fn on_workflow_resume_claimed(&self, workflow_id: &str) {
        if let Some(f) = self.resume_claimed.as_ref() {
            f(workflow_id);
        }
    }
    async fn finalize_lane_worktree_summary(&self, owner_run_id: &str, _summary: SubagentWorktreeSummary) {
        if let Some(f) = self.finalize_lane.as_ref() {
            f(owner_run_id);
        }
    }
    async fn resolve_custom_agent(
        &self,
        agent_name: &str,
        _workspace_root: &std::path::Path,
    ) -> Option<Result<aiden_subagents::custom_agents::ParsedCustomSubagentDefinition, String>> {
        self.custom_agent.as_ref().map(|resolve| resolve(agent_name))
    }
    fn has_workflow_host_command(&self) -> bool {
        self.host_command.is_some()
    }
    async fn run_workflow_host_command(
        &self,
        input: WorkflowHostCommandInput,
    ) -> Result<WorkflowHostCommandResult, String> {
        match self.host_command.as_ref() {
            Some(f) => f(input).await,
            None => Err("Workflow host commands are unavailable in this context.".to_owned()),
        }
    }
}

/// `{ role, label, status, summary }` child result.
pub fn task_result(role: SubagentRole, label: &str, status: SubagentTaskStatus, summary: &str) -> SubagentTaskResult {
    SubagentTaskResult {
        role,
        label: label.to_owned(),
        status,
        summary: summary.to_owned(),
        summary_truncated: None,
        warning: None,
        structured_output: None,
        structured_output_status: None,
        structured_output_source: None,
        output_schema_digest: None,
        acceptance_status: None,
        acceptance_blockers: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    }
}

/// TS `createForegroundSubagentPersistenceV2({ … runtime: fakeRuntime(), thinkingLevel: "medium" })`.
pub fn make_persistence(
    generation_id: &str,
    chat_id: &str,
    workspace_root: &std::path::Path,
    write_enabled: bool,
    shell_enabled: bool,
    shell_binary_available: bool,
) -> Arc<ForegroundSubagentPersistenceV2> {
    Arc::new(ForegroundSubagentPersistenceV2::new(ForegroundPersistenceConfig {
        selection: SubagentRunStoreSelection::V2,
        generation_id: generation_id.to_owned(),
        chat_id: chat_id.to_owned(),
        workspace: ForegroundWorkspaceMeta {
            id: "ws-wf-1".to_owned(),
            folder_path: workspace_root.to_string_lossy().into_owned(),
            permission: "full".to_owned(),
            updated_at: 1_000,
        },
        parent_model: ForegroundModelMeta {
            provider_id: "test-provider".to_owned(),
            model_id: "test-model".to_owned(),
            context_window: Some(128_000),
            thinking_level: "medium".to_owned(),
        },
        owner_document_id: format!("doc-{generation_id}"),
        permission: "full".to_owned(),
        generation_permission: None,
        write_enabled,
        shell_enabled,
        shell_binary_available,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: true,
        mcp_inventory: Vec::new(),
        control: None,
        clock: None,
        on_upsert: None,
    }))
}

/// TS `prepareRun: (req) => persistence.prepareRun(req)`: the persistence mints the authority; an
/// external lane worktree becomes the child's workspace root.
pub async fn persistence_prepare(
    persistence: Arc<ForegroundSubagentPersistenceV2>,
    input: WorkflowPrepareRunInput,
    default_root: PathBuf,
) -> Result<WorkflowPreparedRun, String> {
    let run_id = input.identity.run_id.clone();
    let prepared = persistence
        .prepare_run_with_implicit(
            PrepareForegroundRunInput {
                run_id: run_id.clone(),
                group_id: input.identity.group_id.clone(),
                child_id: input.identity.child_id.clone(),
                task: input.task,
                requested_capabilities: Some(to_requested_capabilities(&input.requested_capabilities)),
                context_mode: input.context_mode,
                context_revision: input.context_revision,
                deadline_ms: input.deadline_ms,
                child_model_override: None,
            },
            aiden_subagents::foreground_persistence::ForegroundImplicitImplementer {
                write: input.implicit_implementer_write,
                shell: input.implicit_implementer_shell,
            },
        )
        .await?;
    let workspace_root = input.external_lane_workspace.map_or(default_root, |lane| lane.workspace_root);
    let abort_persistence = Arc::clone(&persistence);
    Ok(WorkflowPreparedRun {
        authority: prepared.authority,
        workspace_root: Some(workspace_root),
        abort_preparation: Some(Arc::new(move |_reason| {
            let p = Arc::clone(&abort_persistence);
            let id = run_id.clone();
            Box::pin(async move { p.abort_preparation(&id).await })
        })),
        ..WorkflowPreparedRun::default()
    })
}
