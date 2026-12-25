//! Desktop `SubagentSupervisor.runPipeline` / `runWorkflow` / `resumeWorkflow`: the `subagent`
//! tool's `run_pipeline`, `run_workflow` and `resume_workflow` actions run through
//! [`WorkflowSupervisor`] (journaled steps, verified-step reuse, resume claims, shared launch
//! budget) with the desktop child runner and snapshot publishing as its hooks.

use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use aiden_subagent_tools::file_mutation::workspace_write::{WorkspacePermission, WorkspaceRecord};
use aiden_subagent_tools::mcp::mutation::MutationCurrentAuthorityFn;
use aiden_subagent_tools::workflow::lanes_core::{
    MAX_SUBAGENT_WORKFLOW_ID_CHARS, ParseSubagentPipelineOptions, parse_subagent_pipeline_request,
};
use aiden_subagent_tools::workflow::resume_service::read_git_head_sha;
use aiden_subagent_tools::workflow::script_orchestrator::{
    ParseWorkflowScriptRequestOptions, WorkflowHostCommandResult, parse_workflow_script_request,
};
use aiden_subagent_tools::workflow::supervisor::{
    WorkflowChildRunInput, WorkflowHostCommandInput, WorkflowLaunchCounter, WorkflowPrepareRunInput,
    WorkflowPreparedRun, WorkflowProgressUpdate, WorkflowResumeOptions, WorkflowStagePersistRecord, WorkflowSupervisor,
    WorkflowSupervisorHooks, WorkflowSupervisorInput,
};
use aiden_subagents::child_runtime::SubagentLspTrust;
use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::supervisor::{SubagentSupervisor, SubagentTimeLimit};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentMilestoneKind, SubagentRunSnapshot, SubagentRunSnapshotV2,
    SubagentRunStateV2, SubagentWorkflowMetaV1,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::StageCodeCheck;
use super::{DesktopSubagentRuntime, build_v2_native_manifest, now_ms, parse_role, run_one_child, snapshot_fields};
use crate::subagent_tools::child_grant::ChildGrant;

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
}

impl DesktopWorkflowHooks {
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

/// TS `onStageSettled` → `updateWorkflowProgress`: the run's one terminal snapshot carries the
/// settled workflow meta (held by the child runner until now).
fn publish_workflow_progress(
    runtime: &DesktopSubagentRuntime,
    chat_id: &str,
    run_id: &str,
    meta: SubagentWorkflowMetaV1,
) {
    let held = runtime.settling_stage_terminals.lock().unwrap_or_else(PoisonError::into_inner).remove(run_id);
    if let Some((held_chat, mut terminal)) = held {
        terminal.workflow = Some(meta);
        runtime.emit_snapshot(&held_chat, SubagentRunSnapshot::V2(Box::new(terminal)));
        return;
    }
    let existing = runtime.snapshots_for_chat(chat_id).into_iter().find(|s| snapshot_fields(s).run_id == run_id);
    if let Some(SubagentRunSnapshot::V2(mut v2)) = existing {
        v2.revision += 1;
        v2.workflow = Some(meta);
        runtime.emit_snapshot(chat_id, SubagentRunSnapshot::V2(v2));
    }
}

#[async_trait]
impl WorkflowSupervisorHooks for DesktopWorkflowHooks {
    async fn prepare_run(&self, input: WorkflowPrepareRunInput) -> Result<WorkflowPreparedRun, String> {
        // TS `prepareRun: subagentPersistence.prepareRun` (workflow stage): the generation's
        // foreground persistence mints the stage's grant (`workflowStage`, implicit implementer
        // degradation); an external lane's grant binds its managed worktree.
        let persistence = super::supervisor_bridge::existing_generation_foreground_persistence(
            &self.runtime,
            &self.scope.chat_id,
            &self.scope.generation_id,
        );
        let mut authority = None;
        if let Some(persistence) = persistence.as_ref() {
            let lane_root = input.external_lane_workspace.as_ref().map(|lane| lane.workspace_root.clone());
            let ws = self.runtime.subagent_tools.resolve_workspace_record(
                &self.scope.workspace_id,
                lane_root.as_deref().or(self.scope.workspace_root.as_deref()),
            );
            let requested = &input.requested_capabilities;
            if !requested.mcp.is_empty() || !requested.mcp_mutations.is_empty() {
                // Workflow stage requests carry server ids only (no exact tool scopes), so a
                // requested MCP scope fails closed as a tool missing from the inventory does.
                return Err("Requested MCP tools are unavailable for this run.".to_owned());
            }
            let requested = aiden_subagents::contracts::SubagentRequestedCapabilities {
                workspace_read: requested.workspace_read,
                workspace_write: requested.workspace_write,
                shell: Some(requested.shell),
                delegate: Some(requested.delegate),
                web: requested.web,
                mcp: Vec::new(),
                mcp_mutations: None,
            };
            let stop = Arc::clone(&input.stop);
            let prepared = persistence
                .prepare_run_with_options(
                    aiden_subagents::foreground_persistence::PrepareForegroundRunInput {
                        run_id: input.identity.run_id.clone(),
                        group_id: input.identity.group_id.clone(),
                        child_id: input.identity.child_id.clone(),
                        task: input.task.clone(),
                        requested_capabilities: Some(requested),
                        context_mode: input.context_mode,
                        context_revision: input.context_revision.clone(),
                        deadline_ms: input.deadline_ms,
                        child_model_override: None,
                    },
                    aiden_subagents::foreground_persistence::ForegroundPrepareOptions {
                        implicit: aiden_subagents::foreground_persistence::ForegroundImplicitImplementer {
                            write: input.implicit_implementer_write,
                            shell: input.implicit_implementer_shell,
                        },
                        workspace_revision_override: ws
                            .as_ref()
                            .map(aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2),
                        workflow_stage: true,
                        stop: Some(Arc::new(move || stop(None))),
                        ..aiden_subagents::foreground_persistence::ForegroundPrepareOptions::default()
                    },
                )
                .await?;
            authority = prepared.authority;
        }
        let workspace_root = input
            .external_lane_workspace
            .as_ref()
            .map(|lane| lane.workspace_root.clone())
            .or_else(|| self.scope.workspace_root.clone());
        let runtime = Arc::clone(&self.runtime);
        let chat_id = self.scope.chat_id.clone();
        let run_id = input.identity.run_id.clone();
        let complete: Option<aiden_subagent_tools::workflow::supervisor::WorkflowPreparedCompleteFn> =
            persistence.as_ref().map(|persistence| {
                let (persistence, run_id) = (Arc::clone(persistence), input.identity.run_id.clone());
                Arc::new(move |result: SubagentTaskResult| {
                    let (persistence, run_id) = (Arc::clone(&persistence), run_id.clone());
                    Box::pin(async move {
                        persistence.complete(&run_id, Some(&result));
                        aiden_subagents::supervisor::PreparedRunDisposition::Accepted
                    }) as aiden_subagents::supervisor::BoxFuture<'static, _>
                }) as aiden_subagent_tools::workflow::supervisor::WorkflowPreparedCompleteFn
            });
        let abort_preparation: Option<aiden_subagent_tools::workflow::supervisor::WorkflowPreparedAbortFn> =
            persistence.as_ref().map(|persistence| {
                let (persistence, run_id) = (Arc::clone(persistence), input.identity.run_id.clone());
                Arc::new(move |_reason: String| {
                    let (persistence, run_id) = (Arc::clone(&persistence), run_id.clone());
                    Box::pin(async move { persistence.abort_preparation(&run_id).await })
                        as aiden_subagents::supervisor::BoxFuture<'static, ()>
                }) as aiden_subagent_tools::workflow::supervisor::WorkflowPreparedAbortFn
            });
        Ok(WorkflowPreparedRun {
            authority,
            complete,
            abort_preparation,
            workspace_root,
            update_workflow_progress: Some(Arc::new(move |update: WorkflowProgressUpdate| {
                publish_workflow_progress(&runtime, &chat_id, &run_id, update.workflow_meta);
            })),
            ..WorkflowPreparedRun::default()
        })
    }

    async fn run_child(&self, input: WorkflowChildRunInput) -> Result<SubagentTaskResult, String> {
        let run_id = input.identity.run_id.clone();
        // Workflow stop / parent stop reaches the desktop child runner's cancel flag.
        let watcher = {
            let runtime = Arc::clone(&self.runtime);
            let signal = input.signal.clone();
            let run_id = run_id.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                let flag = runtime.cancels.lock().unwrap_or_else(PoisonError::into_inner).get(&run_id).cloned();
                if let Some(flag) = flag {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            })
        };
        let output_schema = input
            .request
            .output_schema
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok())
            .and_then(|s| aiden_json::parse(&s).ok());
        let workspace_root = Some(input.workspace_root.clone()).filter(|p| !p.as_os_str().is_empty());
        // The stage's grant is the generation's, so stopping the stage ends it for its tools too.
        let persistence = super::supervisor_bridge::existing_generation_foreground_persistence(
            &self.runtime,
            &self.scope.chat_id,
            &self.scope.generation_id,
        );
        let launched = input.v2_authority.clone();
        let current: MutationCurrentAuthorityFn = Arc::new(move |_| match persistence.as_ref() {
            Some(persistence) => persistence.live_authority_for(&launched),
            None => Some(launched.clone()),
        });
        let grant = ChildGrant::new(input.v2_authority.clone(), current, input.consume_network_operation.clone());
        let trust = SubagentLspTrust {
            permission: &input.permission,
            request: &input.request,
            authority: Some(&input.v2_authority),
            has_workspace: workspace_root.is_some(),
            time_limit: SubagentTimeLimit::Chat,
        };
        let code_check =
            trust.allows().then(|| self.runtime.subagent_tools.lsp_prepass(workspace_root.as_deref())).flatten().map(
                |pass| StageCodeCheck {
                    pass,
                    deadline: tokio::time::Instant::now() + std::time::Duration::from_millis(input.deadline_ms),
                    signal: input.signal.clone(),
                },
            );
        let outcome = run_one_child(
            Arc::clone(&self.runtime),
            self.scope.chat_id.clone(),
            self.scope.workspace_id.clone(),
            workspace_root,
            self.scope.generation_id.clone(),
            input.identity.group_id.clone(),
            self.scope.provider_id.clone(),
            self.scope.model_id.clone(),
            run_id,
            input.request.role,
            input.request.label.clone(),
            input.request.task.clone(),
            SubagentExecutionModeV2::Foreground,
            None,
            output_schema,
            Some(input.workflow_meta.clone()),
            // TS `customAgent: { name, promptBody }` of a resolved custom agent stage.
            input.custom_agent.as_ref().map(|agent| aiden_subagents::role_catalog::SubagentCustomAgentPrompt {
                name: agent.name.clone(),
                prompt_body: agent.prompt_body.clone(),
            }),
            Some(grant),
            code_check,
        )
        .await;
        watcher.abort();
        let status = match outcome.state {
            SubagentRunStateV2::Completed => SubagentTaskStatus::Completed,
            SubagentRunStateV2::TimedOut => SubagentTaskStatus::TimedOut,
            SubagentRunStateV2::Stopped | SubagentRunStateV2::Interrupted => SubagentTaskStatus::Interrupted,
            _ => SubagentTaskStatus::Failed,
        };
        let structured_output = outcome
            .submitted_result
            .as_ref()
            .and_then(|v| serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(v)).ok());
        Ok(SubagentTaskResult {
            role: outcome.role,
            label: outcome.label,
            status,
            summary: outcome.text,
            summary_truncated: None,
            warning: None,
            structured_output_status: structured_output.as_ref().map(|_| "valid".to_owned()),
            structured_output,
            structured_output_source: None,
            output_schema_digest: None,
            acceptance_status: None,
            acceptance_blockers: None,
            lsp_blocker_count: (outcome.lsp.count > 0).then_some(outcome.lsp.count),
            lsp_blockers: (!outcome.lsp.lines.is_empty()).then_some(outcome.lsp.lines),
            usage: None,
            watchdog_status: None,
            changed_files: None,
        })
    }

    /// TS `resolveCustomAgent: (agentName, workspaceRoot) =>
    /// subagentAgentsService.resolveForLaunch(agentName, workspaceRoot)`.
    async fn resolve_custom_agent(
        &self,
        agent_name: &str,
        workspace_root: &std::path::Path,
    ) -> Option<Result<aiden_subagents::custom_agents::ParsedCustomSubagentDefinition, String>> {
        let service = self.runtime.subagent_tools.custom_agent_resolver()?;
        let root = Some(workspace_root).filter(|root| !root.as_os_str().is_empty());
        Some(service.resolve_for_launch(agent_name, root).map(|resolved| resolved.definition))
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
        let approval = tools.shell_approval_callback(self.scope.generation_id.clone());
        tools
            .run_workflow_host_command(
                ws,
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

fn permission_str(permission: WorkspacePermission) -> &'static str {
    match permission {
        WorkspacePermission::Full => "full",
        WorkspacePermission::Ask => "ask",
        WorkspacePermission::Read => "none",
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
    let hooks = DesktopWorkflowHooks { runtime: Arc::clone(runtime), scope };
    let ws = hooks.workspace();
    let root = hooks.scope.workspace_root.clone().unwrap_or_default();
    let mut input = WorkflowSupervisorInput::new(
        hooks.scope.generation_id.clone(),
        hooks.scope.chat_id.clone(),
        hooks.scope.workspace_id.clone(),
        root,
        permission_str(ws.permission),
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
    WorkflowSupervisor::new(input, Arc::new(hooks)).map(Arc::new)
}

/// Terminal snapshots of stages the executor never settled still publish once.
fn flush_unsettled_stage_terminals(runtime: &DesktopSubagentRuntime, chat_id: &str) {
    let unsettled: Vec<(String, SubagentRunSnapshotV2)> = {
        let mut held = runtime.settling_stage_terminals.lock().unwrap_or_else(PoisonError::into_inner);
        let ids: Vec<String> = held.iter().filter(|(_, (chat, _))| chat == chat_id).map(|(id, _)| id.clone()).collect();
        ids.into_iter().filter_map(|id| held.remove(&id)).collect()
    };
    for (chat, terminal) in unsettled {
        runtime.emit_snapshot(&chat, SubagentRunSnapshot::V2(Box::new(terminal)));
    }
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
    let chat_id = scope.chat_id.clone();
    let supervisor = workflow_supervisor(runtime, scope)?;
    let out = supervisor.run_pipeline(parsed, signal, WorkflowResumeOptions::default()).await;
    flush_unsettled_stage_terminals(runtime, &chat_id);
    out.map_err(|e| e.to_string())
}

/// `action: "run_workflow"` → TS `supervisor.runWorkflow(parsed, signal)`.
pub(super) async fn run_workflow(
    runtime: &Arc<DesktopSubagentRuntime>,
    scope: WorkflowScope,
    workflow: &aiden_json::Value,
    signal: Option<CancellationToken>,
) -> Result<String, String> {
    let parsed = parse_workflow_script_request(workflow, &ParseWorkflowScriptRequestOptions::default())?;
    let chat_id = scope.chat_id.clone();
    let supervisor = workflow_supervisor(runtime, scope)?;
    let out = supervisor.run_workflow(parsed, signal, WorkflowResumeOptions::default()).await;
    flush_unsettled_stage_terminals(runtime, &chat_id);
    out.map_err(|e| e.to_string())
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
    let chat_id = scope.chat_id.clone();
    let supervisor = workflow_supervisor(runtime, scope)?;
    let out = supervisor.resume_workflow(&workflow_id, signal).await;
    flush_unsettled_stage_terminals(runtime, &chat_id);
    out.map_err(|e| e.to_string())
}

/// Main's `installWorkflowResumeHandler` prepare step for the panel's Resume:
/// `prepareWorkflowResumeV2({ mode: "explicit_resume", ownerId: "chat-<chatId>" })` against
/// `resolveDesktopLiveWorkflowAuthority` (the chat, its workspace and that workspace's access).
pub(super) async fn prepare_panel_resume(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    workspace_id: &str,
    workspace_root: Option<PathBuf>,
    workflow_id: &str,
) -> Result<aiden_subagent_tools::workflow::resume_service::PreparedWorkflowResumeV2, String> {
    use aiden_subagent_tools::workflow::resume_service::{
        PrepareWorkflowResumeInput, WorkflowResumeLiveAuthorityVerdict, WorkflowResumeMode, prepare_workflow_resume_v2,
    };
    use aiden_subagent_tools::workflow::reuse_core::{
        WorkflowStepCapabilitiesV2, workflow_has_uncompleted_mutating_steps,
    };
    use aiden_subagents::feature_flag::{
        subagent_child_shell_enabled, subagent_child_web_enabled, subagent_child_write_enabled,
    };
    let tools = Arc::clone(&runtime.subagent_tools);
    let expected_base_git_head_sha = match workspace_root.as_deref() {
        Some(root) => read_git_head_sha(root).await,
        None => None,
    };
    let authority_runtime = Arc::clone(runtime);
    let authority_root = workspace_root.clone();
    let resolve_live_authority: aiden_subagent_tools::workflow::resume_service::ResolveLiveAuthorityFn =
        Arc::new(move |workflow, chat_id: String, workspace_id: String, _mode| {
            let runtime = Arc::clone(&authority_runtime);
            let root = authority_root.clone();
            Box::pin(async move {
                let denied =
                    |reason: &str| Ok(WorkflowResumeLiveAuthorityVerdict::Denied { reason: reason.to_owned() });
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
                let workspace = runtime.subagent_tools.resolve_workspace_record(&workspace_id, root.as_deref());
                let Some(workspace) = workspace.filter(|w| w.permission != WorkspacePermission::Read) else {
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
                let needs_ask = workspace.permission == WorkspacePermission::Ask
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
        });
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
        resolve_live_authority,
        expected_steps: None,
        expected_base_git_head_sha,
        inspect_worktree: tools.worktree_manager().map(workflow_worktree_inspector),
    })
    .await
    .map_err(|e| e.to_string())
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
