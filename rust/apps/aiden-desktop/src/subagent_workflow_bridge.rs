//! Desktop `SubagentSupervisor.runPipeline` / `runWorkflow` / `resumeWorkflow`: the `subagent`
//! tool's `run_pipeline`, `run_workflow` and `resume_workflow` actions run through
//! [`WorkflowSupervisor`] (journaled steps, verified-step reuse, resume claims, shared launch
//! budget) with the desktop child runner and snapshot publishing as its hooks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::file_mutation::workspace_write::{WorkspacePermission, WorkspaceRecord};
use aiden_subagent_tools::workflow::lanes_core::{
    MAX_SUBAGENT_WORKFLOW_ID_CHARS, ParseSubagentPipelineOptions, parse_subagent_pipeline_request,
};
use aiden_subagent_tools::workflow::resume_service::read_git_head_sha;
use aiden_subagent_tools::workflow::script_orchestrator::{
    ParseWorkflowScriptRequestOptions, WorkflowHostCommandResult, parse_workflow_script_request,
};
use aiden_subagent_tools::workflow::supervisor::{
    WorkflowChildRunInput, WorkflowHostCommandInput, WorkflowLaunchCounter, WorkflowPrepareRunInput,
    WorkflowPreparedRun, WorkflowResumeOptions, WorkflowStagePersistRecord, WorkflowSupervisor,
    WorkflowSupervisorHooks, WorkflowSupervisorInput,
};
use aiden_subagents::contracts::SubagentTaskResult;
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::supervisor::{SubagentSupervisor, SupervisorAgentProfile};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentMilestoneKind, SubagentRunSnapshot, SubagentRunSnapshotV2,
    SubagentRunStateV2,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::supervisor_bridge::workspace_permission_str;
use super::turn_permission::lower;
use super::{DesktopSubagentRuntime, build_v2_native_manifest, now_ms, parse_role};
use crate::subagent_tools::approval_cards::CardAsker;

#[path = "subagents_ui/workflow_stages.rs"]
mod stages;

/// The generation's `SubagentSupervisor` launch count, shared with task batches (TS `this.launches`).
struct SupervisorLaunchCounter(Arc<SubagentSupervisor>);

impl WorkflowLaunchCounter for SupervisorLaunchCounter {
    fn launches_used(&self) -> usize {
        self.0.launches_used()
    }
    fn record_launches(&self, count: usize) {
        self.0.record_launches(count);
    }
}

/// One turn's `subagent` tool scope.
pub(super) struct WorkflowScope {
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_root: Option<PathBuf>,
    pub generation_id: String,
    pub provider_id: String,
    pub model_id: String,
}

struct DesktopWorkflowHooks {
    runtime: Arc<DesktopSubagentRuntime>,
    scope: WorkflowScope,
    /// The turn's own supervisor: stages run on it like its other foreground helpers.
    generation: Arc<SubagentSupervisor>,
    /// The approved custom agents this workflow resolved, by name.
    agent_profiles: Mutex<HashMap<String, SupervisorAgentProfile>>,
}

impl DesktopWorkflowHooks {
    /// What the turn may do in its workspace (`toolPermission`).
    fn permission(&self) -> WorkspacePermission {
        let WorkflowScope { chat_id, workspace_id, generation_id, .. } = &self.scope;
        lower(self.workspace().permission, self.runtime.turn_permission(chat_id, generation_id, workspace_id))
    }

    fn workspace(&self) -> WorkspaceRecord {
        self.runtime
            .subagent_tools
            .resolve_workspace_record(&self.scope.workspace_id, self.scope.workspace_root.as_deref())
            .unwrap_or_else(|| WorkspaceRecord {
                id: self.scope.workspace_id.clone(),
                name: self.scope.workspace_id.clone(),
                folder_path: None,
                permission: WorkspacePermission::Read,
                managed_worktree: None,
                updated_at: 1,
            })
    }

    fn stage_snapshot(
        &self,
        stage: &WorkflowStagePersistRecord,
        state: SubagentRunStateV2,
        milestone: SubagentMilestoneKind,
    ) -> SubagentRunSnapshotV2 {
        let now = now_ms();
        SubagentRunSnapshotV2 {
            version: 2,
            run_id: stage.run_id.clone(),
            group_id: stage.group_id.clone(),
            generation_id: self.scope.generation_id.clone(),
            child_id: stage.child_id.clone(),
            chat_id: self.scope.chat_id.clone(),
            workspace_id: self.scope.workspace_id.clone(),
            revision: 1,
            role: parse_role(Some(stage.role.as_str())),
            label: stage.label.clone(),
            task_preview: stage.task_preview.clone(),
            state,
            activity: Some(stage.activity.clone()),
            started_at: now,
            updated_at: now,
            finished_at: Some(now),
            model_id: self.scope.model_id.clone(),
            provider_id: Some(self.scope.provider_id.clone()),
            thinking_level: None,
            model_selection: None,
            turns: 0,
            tools: 0,
            tokens: 0,
            usage: None,
            warnings: Vec::new(),
            milestones: Some(vec![milestone]),
            latest_text: None,
            terminal_markdown: None,
            error: None,
            projection_notices: None,
            depth: 1,
            parent_run_id: None,
            execution: SubagentExecutionModeV2::Foreground,
            context: SubagentContextModeV2::Fresh,
            authority_revision: 1,
            retry_of_run_id: None,
            worktree_summary: None,
            agent_name: None,
            acceptance_status: None,
            watchdog_status: None,
            workflow: Some(stage.workflow_meta.clone()),
            can_resume_workflow: None,
        }
    }

    fn publish_stage(&self, snap: SubagentRunSnapshotV2) {
        self.runtime.register_manifest(build_v2_native_manifest(&snap, false, false, false));
        self.runtime.emit_snapshot(&self.scope.chat_id, SubagentRunSnapshot::V2(Box::new(snap)));
    }
}

#[async_trait]
impl WorkflowSupervisorHooks for DesktopWorkflowHooks {
    async fn prepare_run(&self, input: WorkflowPrepareRunInput) -> Result<WorkflowPreparedRun, String> {
        self.prepare_stage(input).await
    }

    async fn run_child(&self, input: WorkflowChildRunInput) -> Result<SubagentTaskResult, String> {
        self.run_stage(input).await
    }

    async fn resolve_custom_agent(
        &self,
        agent_name: &str,
        workspace_root: &std::path::Path,
    ) -> Option<Result<aiden_subagents::custom_agents::ParsedCustomSubagentDefinition, String>> {
        self.resolve_stage_agent(agent_name, workspace_root)
    }

    async fn read_base_git_head_sha(&self) -> Option<String> {
        read_git_head_sha(self.scope.workspace_root.as_deref()?).await
    }

    async fn persist_reused_workflow_stage(&self, stage: WorkflowStagePersistRecord) {
        self.publish_stage(self.stage_snapshot(
            &stage,
            SubagentRunStateV2::Completed,
            SubagentMilestoneKind::StageReused,
        ));
    }

    async fn persist_skipped_workflow_stage(&self, stage: WorkflowStagePersistRecord) {
        self.publish_stage(self.stage_snapshot(
            &stage,
            SubagentRunStateV2::Stopped,
            SubagentMilestoneKind::StageSkipped,
        ));
    }

    fn has_workflow_host_command(&self) -> bool {
        self.scope.workspace_root.is_some()
    }

    fn pending_user_guidance(&self) -> bool {
        self.runtime.batches.guidance_waits(&self.scope.generation_id)
    }

    fn on_workflow_resume_claimed(&self, workflow_id: &str) {
        self.runtime.workflow_resume_claimed(workflow_id);
    }

    async fn run_workflow_host_command(
        &self,
        input: WorkflowHostCommandInput,
    ) -> Result<WorkflowHostCommandResult, String> {
        let tools = Arc::clone(&self.runtime.subagent_tools);
        let root = input
            .external_lane_workspace
            .as_ref()
            .map(|lane| lane.workspace_root.clone())
            .or_else(|| self.scope.workspace_root.clone());
        let ws = tools
            .resolve_workspace_record(&self.scope.workspace_id, root.as_deref())
            .ok_or_else(|| "Workflow host command requires a workspace folder.".to_owned())?;
        let approval = tools.shell_approval_callback(CardAsker::turn(&self.scope.chat_id, &self.scope.generation_id));
        tools
            .run_workflow_host_command(
                ws,
                self.permission(),
                self.scope.chat_id.clone(),
                self.scope.generation_id.clone(),
                input.workflow_id,
                input.resource_name,
                input.key,
                input.command,
                input.timeout_ms,
                approval,
                input.signal,
            )
            .await
    }
}

/// The turn's workflow supervisor, sharing the generation's launch budget.
fn workflow_supervisor(
    runtime: &Arc<DesktopSubagentRuntime>,
    scope: WorkflowScope,
) -> Result<Arc<WorkflowSupervisor>, String> {
    let generation = super::supervisor_bridge::generation_supervisor(
        runtime,
        &scope.chat_id,
        &scope.workspace_id,
        scope.workspace_root.clone(),
        &scope.generation_id,
    );
    let tools = &runtime.subagent_tools;
    let hooks = DesktopWorkflowHooks {
        runtime: Arc::clone(runtime),
        scope,
        generation: Arc::clone(&generation),
        agent_profiles: Mutex::default(),
    };
    let root = hooks.scope.workspace_root.clone().unwrap_or_default();
    let mut input = WorkflowSupervisorInput::new(
        hooks.scope.generation_id.clone(),
        hooks.scope.chat_id.clone(),
        hooks.scope.workspace_id.clone(),
        root,
        workspace_permission_str(hooks.permission()),
    );
    input.env = tools.env_map().clone();
    input.launch_budget = Some(generation.launch_budget());
    input.workflow_store = Some(Arc::clone(&tools.workflow_resume_store));
    input.workflow_process_registry = Some(Arc::clone(&tools.workflow_processes));
    input.workflow_trust_store = Some(Arc::clone(&tools.workflow_trust));
    input.launch_counter = Arc::new(SupervisorLaunchCounter(generation));
    // TS `worktreeManager: subagentWorktreeManagerMain`: isolated lanes get managed worktrees.
    input.worktree_manager = tools.worktree_manager().map(|m| m.for_workspace(&hooks.scope.workspace_id));
    let clock_tools = Arc::clone(tools);
    input.now = Arc::new(move || clock_tools.now_ms());
    let ids = Arc::clone(&runtime.ids);
    input.random_uuid = Arc::new(move || ids.uuid());
    WorkflowSupervisor::new(input, Arc::new(hooks)).map(Arc::new)
}

fn to_sj(v: &aiden_json::Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(v)).unwrap_or(serde_json::Value::Null)
}

/// `action: "run_pipeline"` → TS `supervisor.runPipeline(parsedPipeline, signal)`.
pub(super) async fn run_pipeline(
    runtime: &Arc<DesktopSubagentRuntime>,
    scope: WorkflowScope,
    pipeline: &aiden_json::Value,
    signal: Option<CancellationToken>,
) -> Result<String, String> {
    let parsed = parse_subagent_pipeline_request(
        pipeline,
        &ParseSubagentPipelineOptions { allow_pipelines: true, ..ParseSubagentPipelineOptions::default() },
    )?;
    let supervisor = workflow_supervisor(runtime, scope)?;
    supervisor.run_pipeline(parsed, signal, WorkflowResumeOptions::default()).await.map_err(|e| e.to_string())
}

/// `action: "run_workflow"` → TS `supervisor.runWorkflow(parsed, signal)`.
pub(super) async fn run_workflow(
    runtime: &Arc<DesktopSubagentRuntime>,
    scope: WorkflowScope,
    workflow: &aiden_json::Value,
    signal: Option<CancellationToken>,
) -> Result<String, String> {
    let parsed = parse_workflow_script_request(workflow, &ParseWorkflowScriptRequestOptions::default())?;
    let supervisor = workflow_supervisor(runtime, scope)?;
    supervisor.run_workflow(parsed, signal, WorkflowResumeOptions::default()).await.map_err(|e| e.to_string())
}

/// `action: "resume_workflow"` → TS `supervisor.resumeWorkflow(workflowId, signal)` after the
/// exact-fields check in `createSubagentTool`.
pub(super) async fn resume_workflow(
    runtime: &Arc<DesktopSubagentRuntime>,
    scope: WorkflowScope,
    params: &aiden_json::Value,
    signal: Option<CancellationToken>,
) -> Result<String, String> {
    let params = to_sj(params);
    let invalid = || "Subagent action \"resume_workflow\" requires exact fields \"action\" and a valid \"workflowId\".";
    let obj = params.as_object().ok_or_else(|| invalid().to_owned())?;
    if obj.len() != 2 || !obj.contains_key("action") {
        return Err(invalid().to_owned());
    }
    let workflow_id = obj
        .get("workflowId")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= MAX_SUBAGENT_WORKFLOW_ID_CHARS && is_safe_subagent_identifier(id))
        .ok_or_else(|| invalid().to_owned())?
        .to_owned();
    let supervisor = workflow_supervisor(runtime, scope)?;
    supervisor.resume_workflow(&workflow_id, signal).await.map_err(|e| e.to_string())
}

/// `resolveDesktopLiveWorkflowAuthority`: what a workflow may do now, from its chat, the chat's
/// workspace and that workspace's access. Nothing is taken from the saved record.
fn live_authority(
    runtime: &Arc<DesktopSubagentRuntime>,
) -> aiden_subagent_tools::workflow::resume_service::ResolveLiveAuthorityFn {
    use aiden_subagent_tools::workflow::resume_service::WorkflowResumeLiveAuthorityVerdict;
    use aiden_subagent_tools::workflow::reuse_core::{
        WorkflowStepCapabilitiesV2, workflow_has_uncompleted_mutating_steps,
    };
    use aiden_subagents::feature_flag::{
        subagent_child_shell_enabled, subagent_child_web_enabled, subagent_child_write_enabled,
    };
    let runtime = Arc::clone(runtime);
    Arc::new(move |workflow, chat_id: String, workspace_id: String, _mode| {
        let runtime = Arc::clone(&runtime);
        Box::pin(async move {
            let denied = |reason: &str| Ok(WorkflowResumeLiveAuthorityVerdict::Denied { reason: reason.to_owned() });
            let meta = runtime.chats.get_meta(&chat_id).ok().flatten();
            let Some(meta) = meta.filter(|m| {
                let text = |k: &str| m.get(k).and_then(aiden_json::Value::as_str).filter(|s| !s.is_empty());
                text("botId").is_none()
                    && m.get("ephemeral").and_then(aiden_json::Value::as_bool) != Some(true)
                    && m.get("owner").is_none_or(|o| matches!(o, aiden_json::Value::Null))
            }) else {
                return denied("Chat is unavailable or does not permit workflow resume.");
            };
            let chat_workspace = aiden_subagents::control_ipc::persisted_chat_workspace_id(
                meta.get("workspaceId").and_then(aiden_json::Value::as_str),
            );
            if chat_workspace != workspace_id {
                return denied("Chat moved to a different workspace; workflow cannot resume across workspaces.");
            }
            let workspace = runtime.subagent_tools.resolve_workspace_record(&workspace_id, None);
            // A started chat resumes within the limit its lead gave it.
            let permission = runtime.chat_permission(&chat_id, &workspace_id);
            let Some(workspace) = workspace.filter(|w| lower(w.permission, permission) != WorkspacePermission::Read)
            else {
                return denied("Workspace access is unavailable or set to \"none\".");
            };
            // TS `assertManagedWorktreeAdmission(workspace)`: an Aiden-owned checkout is
            // revalidated before any persisted capability is granted again.
            if let Some(record) = runtime.subagent_tools.workspace_object(&workspace_id)
                && let Err(reason) = crate::worktree_send::assert_workspace_admission(&record)
            {
                return denied(&reason);
            }
            let env = runtime.subagent_tools.env_map();
            let needs_ask = lower(workspace.permission, permission) == WorkspacePermission::Ask
                && workflow_has_uncompleted_mutating_steps(&workflow, None);
            Ok(WorkflowResumeLiveAuthorityVerdict::Allowed {
                permitted_capabilities: WorkflowStepCapabilitiesV2 {
                    workspace_read: true,
                    workspace_write: subagent_child_write_enabled(env),
                    shell: subagent_child_shell_enabled(env),
                    web: subagent_child_web_enabled(env),
                    delegation: false,
                },
                requires_ask_approval_for_remaining_steps: needs_ask,
                pending_approval_reason: needs_ask
                    .then(|| "Remaining workflow steps require fresh human approval before resuming.".to_owned()),
            })
        })
    })
}

/// The head commit of the workspace's folder while its access is on (`readGitHeadSha`).
async fn workspace_head(runtime: &DesktopSubagentRuntime, workspace_id: &str) -> Option<String> {
    let record = runtime.subagent_tools.workspace_object(workspace_id)?;
    let text = |key: &str| record.get(key).and_then(aiden_json::Value::as_str);
    if text("permission") == Some("none") {
        return None;
    }
    read_git_head_sha(Path::new(text("folderPath").filter(|path| !path.is_empty())?)).await
}

/// Main's `installWorkflowResumeHandler` prepare step for the panel's Resume:
/// `prepareWorkflowResumeV2({ mode: "explicit_resume", ownerId: "chat-<chatId>" })` against
/// [`live_authority`].
pub(crate) async fn prepare_panel_resume(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    workspace_id: &str,
    workflow_id: &str,
) -> Result<aiden_subagent_tools::workflow::resume_service::PreparedWorkflowResumeV2, String> {
    use aiden_subagent_tools::workflow::resume_service::{
        PrepareWorkflowResumeInput, WorkflowResumeMode, prepare_workflow_resume_v2,
    };
    let tools = &runtime.subagent_tools;
    prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&tools.workflow_resume_store),
        workflow_id: workflow_id.to_owned(),
        target_chat_id: chat_id.to_owned(),
        target_workspace_id: workspace_id.to_owned(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: format!("chat-{chat_id}"),
        env: tools.env_map().clone(),
        now: tools.now_ms(),
        claim_ttl_ms: None,
        process_registry: Some(Arc::clone(&tools.workflow_processes)),
        resolve_live_authority: live_authority(runtime),
        expected_steps: None,
        expected_base_git_head_sha: workspace_head(runtime, workspace_id).await,
        inspect_worktree: tools.worktree_manager().map(workflow_worktree_inspector),
    })
    .await
    .map_err(|e| e.to_string())
}

/// What `runDesktopStartupWorkflowAutoResume` hands `runStartupWorkflowAutoResume`: the same
/// checks as the panel's Resume, under the owner of this start.
pub(crate) fn startup_resume_options(
    runtime: &Arc<DesktopSubagentRuntime>,
    auto_resume_on_reopen: bool,
    execute_resumed_workflow: aiden_subagent_tools::workflow::resume_service::ExecuteResumedWorkflowFn,
    on_needs_attention: aiden_subagent_tools::workflow::resume_service::OnNeedsAttentionFn,
) -> aiden_subagent_tools::workflow::resume_service::StartupWorkflowAutoResumeOptions {
    let tools = &runtime.subagent_tools;
    let (clock, head) = (Arc::clone(tools), Arc::clone(runtime));
    aiden_subagent_tools::workflow::resume_service::StartupWorkflowAutoResumeOptions {
        store: Arc::clone(&tools.workflow_resume_store),
        auto_resume_on_reopen,
        is_headless: false,
        allow_auto_resume_in_tests: false,
        owner_id: format!("desktop-startup-{}", std::process::id()),
        env: tools.env_map().clone(),
        now: Arc::new(move || clock.now_ms()),
        scan_limit: None,
        process_registry: Some(Arc::clone(&tools.workflow_processes)),
        resolve_live_authority: live_authority(runtime),
        resolve_expected_base_git_head_sha: Some(Arc::new(move |workflow| {
            let runtime = Arc::clone(&head);
            Box::pin(async move { workspace_head(&runtime, &workflow.workspace_id).await })
        })),
        inspect_worktree: tools.worktree_manager().map(workflow_worktree_inspector),
        execute_resumed_workflow,
        on_needs_attention: Some(on_needs_attention),
    }
}

/// TS `createWorkflowWorktreeInspector(subagentWorktreeManagerMain)`: a scoped, fail-closed
/// inspector that resolves the managed worktree for the step's run (or stage 0 of the same lane,
/// for a shared lane worktree), enforces the workflow's exact `(chatId, workspaceId)` ownership,
/// and reads the checkout's Git state.
fn workflow_worktree_inspector(
    manager: aiden_subagent_tools::worktree_manager::SubagentWorktreeManager,
) -> aiden_subagent_tools::workflow::resume_service::InspectWorktreeFn {
    use aiden_subagent_tools::workflow::resume_service::inspect_git_worktree_at_path;
    use aiden_subagent_tools::workflow::reuse_core::WorktreeReuseStatus;
    use aiden_subagents::wire::SubagentWorktreeDisposition;
    Arc::new(move |step, workflow| {
        let manager = manager.clone();
        Box::pin(async move {
            let mut candidates: Vec<String> = step.run_id.iter().cloned().collect();
            if let Some(stage0) = workflow
                .steps
                .iter()
                .find(|entry| entry.lane_id == step.lane_id && entry.stage_index == 0 && entry.run_id.is_some())
                .and_then(|entry| entry.run_id.clone())
                && !candidates.contains(&stage0)
            {
                candidates.push(stage0);
            }
            for run_id in candidates {
                let Ok(Some(record)) = manager.get_record(&run_id).await else { continue };
                if record.deletion_tombstone == Some(true) {
                    continue;
                }
                if record.chat_id != workflow.chat_id || record.workspace_id != workflow.workspace_id {
                    continue;
                }
                if matches!(
                    record.disposition,
                    SubagentWorktreeDisposition::Discarded | SubagentWorktreeDisposition::Cleaned
                ) {
                    return Ok(WorktreeReuseStatus { clean: false, current_head_sha: None });
                }
                return Ok(inspect_git_worktree_at_path(&record.managed_worktree.worktree_path).await);
            }
            Ok(WorktreeReuseStatus { clean: false, current_head_sha: None })
        })
    })
}
