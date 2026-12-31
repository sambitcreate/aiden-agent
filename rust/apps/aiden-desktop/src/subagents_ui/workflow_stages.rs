//! One workflow stage on the desktop: its grant from the generation's foreground persistence, and
//! its child on the generation's [`SubagentSupervisor`], where it gets the tools, approval cards,
//! limits, code check and acceptance gate of any other foreground helper (TS `prepareStage` /
//! `runChildCall` in `subagent-supervisor-core.ts`). Child of `subagent_workflow_bridge`.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2;
use aiden_subagent_tools::workflow::supervisor::{
    WorkflowChildRunInput, WorkflowPrepareRunInput, WorkflowPreparedAbortFn, WorkflowPreparedCompleteFn,
    WorkflowPreparedRun, WorkflowProgressUpdate,
};
use aiden_subagents::agent_trust_store::CustomAgentSource;
use aiden_subagents::contracts::{SubagentRequestedCapabilities, SubagentTaskResult};
use aiden_subagents::custom_agents::ParsedCustomSubagentDefinition;
use aiden_subagents::foreground_persistence::{
    ForegroundImplicitImplementer, ForegroundModelMeta, ForegroundPrepareOptions, ForegroundSubagentPersistenceV2,
    PrepareForegroundRunInput,
};
use aiden_subagents::forked_context::SubagentContextCapture;
use aiden_subagents::refinements::SubagentAgentProfileSource;
use aiden_subagents::supervisor::{
    BoxFuture, ConsumeNetworkOpFn, PreparedRunDisposition, RecordAcceptanceProgressFn, SubagentSupervisor,
    SupervisorAgentProfile, SupervisorDetachCustomAgent, SupervisorStageAgent, SupervisorStageBinding,
    SupervisorStageRun,
};
use aiden_subagents::wire::{SubagentRunSnapshot, SubagentWorkflowMetaV1};

use super::super::supervisor_bridge::stage_runs::{StageProgress, settle_manifest};
use super::super::{DesktopSubagentRuntime, snapshot_fields, supervisor_bridge};
use super::DesktopWorkflowHooks;
use crate::subagent_tools::WORKSPACE_UNREADABLE;

impl DesktopWorkflowHooks {
    /// TS `prepareRun: subagentPersistence.prepareRun` (workflow stage): the generation's
    /// foreground persistence mints the stage's grant (`workflowStage`, implicit implementer
    /// degradation); an external lane's grant binds its managed worktree.
    pub(super) async fn prepare_stage(&self, input: WorkflowPrepareRunInput) -> Result<WorkflowPreparedRun, String> {
        let requested = &input.requested_capabilities;
        if !requested.mcp.is_empty() || !requested.mcp_mutations.is_empty() {
            // Workflow stage requests carry server ids only (no exact tool scopes), so a
            // requested MCP scope fails closed as a tool missing from the inventory does.
            return Err("Requested MCP tools are unavailable for this run.".to_owned());
        }
        let requested = SubagentRequestedCapabilities {
            workspace_read: requested.workspace_read,
            workspace_write: requested.workspace_write,
            shell: Some(requested.shell),
            delegate: Some(requested.delegate),
            web: requested.web,
            mcp: Vec::new(),
            mcp_mutations: None,
        };
        let lane_root = input.external_lane_workspace.as_ref().map(|lane| lane.workspace_root.clone());
        let workspace_root = lane_root.clone().or_else(|| self.scope.workspace_root.clone());
        let persistence = self.runtime.supervisors.grants(&self.scope.chat_id, &self.scope.generation_id);
        let Some(persistence) = persistence else {
            // As for a helper: a stage with a folder never starts without its grant.
            if workspace_root.is_some() {
                return Err(WORKSPACE_UNREADABLE.to_owned());
            }
            return Ok(WorkflowPreparedRun { workspace_root, ..WorkflowPreparedRun::default() });
        };
        // TS `selectChildModel(task)`: the turn's model policy picks or refuses the stage's model.
        let model = self.generation.select_child_model(&input.task).await?;
        let workspace =
            self.runtime.subagent_tools.resolve_workspace_record(&self.scope.workspace_id, workspace_root.as_deref());
        if workspace.is_none() && workspace_root.is_some() {
            return Err(WORKSPACE_UNREADABLE.to_owned());
        }
        let stop = Arc::clone(&input.stop);
        let prepared = persistence
            .prepare_run_with_options(
                PrepareForegroundRunInput {
                    run_id: input.identity.run_id.clone(),
                    group_id: input.identity.group_id.clone(),
                    child_id: input.identity.child_id.clone(),
                    task: input.task.clone(),
                    requested_capabilities: Some(requested),
                    context_mode: input.context_mode,
                    context_revision: input.context_revision.clone(),
                    deadline_ms: input.deadline_ms,
                    child_model_override: Some(ForegroundModelMeta {
                        provider_id: model.provider_id.clone(),
                        model_id: model.model_id.clone(),
                        context_window: model.context_window,
                        thinking_level: model.thinking_level.clone(),
                    }),
                },
                ForegroundPrepareOptions {
                    child_runtime: Some(supervisor_bridge::foreground_runtime_identity(
                        &self.runtime,
                        &model.provider_id,
                        &model.model_id,
                        model.context_window,
                    )),
                    implicit: ForegroundImplicitImplementer {
                        write: input.implicit_implementer_write,
                        shell: input.implicit_implementer_shell,
                    },
                    workspace_revision_override: workspace.as_ref().map(subagent_workspace_revision_v2),
                    workflow_stage: true,
                    stop: Some(Arc::new(move || stop(None))),
                    ..ForegroundPrepareOptions::default()
                },
            )
            .await?;
        let run_id = input.identity.run_id.clone();
        self.runtime
            .set_stage_progress(&run_id, StageProgress { workflow: input.workflow_meta.clone(), milestone: None });
        let mut run = WorkflowPreparedRun {
            authority: prepared.authority.clone(),
            workspace_root,
            complete: Some(self.complete_stage(&persistence, &run_id)),
            abort_preparation: Some(self.abort_stage(&persistence, &run_id)),
            update_workflow_progress: Some({
                let (runtime, chat_id) = (Arc::clone(&self.runtime), self.scope.chat_id.clone());
                Arc::new(move |update| settle_progress(&runtime, &chat_id, &run_id, update))
            }),
            consume_network_operation: Some({
                let persistence = Arc::clone(&persistence);
                Arc::new(move |authority: &_| persistence.consume_network_operation(authority).unwrap_or(false))
                    as ConsumeNetworkOpFn
            }),
            ..WorkflowPreparedRun::default()
        };
        if let Some(authority) = prepared.authority {
            let progress: RecordAcceptanceProgressFn = {
                let (runtime, run_id) = (Arc::clone(&self.runtime), input.identity.run_id.clone());
                Arc::new(move |update| runtime.record_acceptance_progress(&run_id, update))
            };
            run.acceptance = self.generation.bind_stage(SupervisorStageBinding {
                custom_agent: input.custom_agent.map(|agent| SupervisorStageAgent {
                    profile: self.agent_profile(&agent.name),
                    agent: SupervisorDetachCustomAgent {
                        name: agent.name,
                        prompt_body: agent.prompt_body,
                        digest: agent.digest,
                    },
                    read_tool_ceiling: agent.read_tool_ceiling,
                    allowed_write_tools: agent.allowed_write_tools,
                }),
                identity: input.identity,
                task: input.task,
                authority,
                model,
                lane_root,
                record_acceptance_progress: Some(progress),
            });
        }
        Ok(run)
    }

    /// TS `prepared.complete(result)`, then `projector.finish(runId, result)`.
    fn complete_stage(
        &self,
        persistence: &Arc<ForegroundSubagentPersistenceV2>,
        run_id: &str,
    ) -> WorkflowPreparedCompleteFn {
        let (runtime, generation) = (Arc::clone(&self.runtime), Arc::clone(&self.generation));
        let (persistence, run_id) = (Arc::clone(persistence), run_id.to_owned());
        Arc::new(move |result: SubagentTaskResult| {
            let (runtime, generation) = (Arc::clone(&runtime), Arc::clone(&generation));
            let (persistence, run_id) = (Arc::clone(&persistence), run_id.clone());
            Box::pin(async move {
                persistence.complete(&run_id, Some(&result));
                settle_manifest(&runtime, &run_id, &result);
                generation.finish_stage(&run_id, &result).await;
                PreparedRunDisposition::Accepted
            }) as BoxFuture<'static, _>
        })
    }

    fn abort_stage(&self, persistence: &Arc<ForegroundSubagentPersistenceV2>, run_id: &str) -> WorkflowPreparedAbortFn {
        let generation: Arc<SubagentSupervisor> = Arc::clone(&self.generation);
        let (persistence, run_id) = (Arc::clone(persistence), run_id.to_owned());
        Arc::new(move |_reason: String| {
            let (generation, persistence) = (Arc::clone(&generation), Arc::clone(&persistence));
            let run_id = run_id.clone();
            Box::pin(async move {
                persistence.abort_preparation(&run_id).await;
                generation.abandon_stage(&run_id).await;
            }) as BoxFuture<'static, ()>
        })
    }

    /// TS stage `execute`: the child of a prepared stage.
    pub(super) async fn run_stage(&self, input: WorkflowChildRunInput) -> Result<SubagentTaskResult, String> {
        let run = SupervisorStageRun {
            context: SubagentContextCapture {
                mode: input.context_mode,
                revision_hash: input.context_revision,
                chat_id: self.scope.chat_id.clone(),
                messages: Vec::new(),
            },
            request: input.request,
            workspace_root: input.workspace_root.to_string_lossy().into_owned(),
            deadline_ms: input.deadline_ms,
            max_turns: input.max_turns,
            signal: input.signal,
            consume_network_operation: input.consume_network_operation,
        };
        let attested = input.acceptance_attestation_required;
        let (result, used) = self.generation.run_stage_child(&input.identity.run_id, run, attested).await;
        input.usage.tokens.store(used.tokens, Ordering::Release);
        input.usage.tool_calls.store(u32::try_from(used.tool_calls).unwrap_or(u32::MAX), Ordering::Release);
        input.usage.output_chars.store(used.output_chars, Ordering::Release);
        input.usage.turns.store(u32::try_from(used.turns).unwrap_or(u32::MAX), Ordering::Release);
        result
    }

    /// TS `resolveCustomAgent: (agentName, workspaceRoot) =>
    /// subagentAgentsService.resolveForLaunch(agentName, workspaceRoot)`.
    pub(super) fn resolve_stage_agent(
        &self,
        agent_name: &str,
        workspace_root: &Path,
    ) -> Option<Result<ParsedCustomSubagentDefinition, String>> {
        let service = self.runtime.subagent_tools.custom_agent_resolver()?;
        let root = Some(workspace_root).filter(|root| !root.as_os_str().is_empty());
        Some(service.resolve_for_launch(agent_name, root).map(|resolved| {
            let profile = SupervisorAgentProfile {
                agent_name: resolved.definition.name.clone(),
                source: match resolved.source {
                    CustomAgentSource::Builtin => SubagentAgentProfileSource::Builtin,
                    CustomAgentSource::User => SubagentAgentProfileSource::User,
                    CustomAgentSource::Project => SubagentAgentProfileSource::Project,
                },
                custom_agent_memory_enabled: resolved.definition.memory_enabled == Some(true),
            };
            self.agent_profiles
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(profile.agent_name.clone(), profile);
            resolved.definition
        }))
    }

    /// The profile of an agent [`Self::resolve_stage_agent`] resolved for this workflow.
    fn agent_profile(&self, name: &str) -> SupervisorAgentProfile {
        let profiles = self.agent_profiles.lock().unwrap_or_else(PoisonError::into_inner);
        profiles.get(name).cloned().unwrap_or_else(|| SupervisorAgentProfile {
            agent_name: name.to_owned(),
            source: SubagentAgentProfileSource::User,
            custom_agent_memory_enabled: false,
        })
    }
}

/// TS `onStageSettled` -> `updateWorkflowProgress`: the run's terminal snapshot, published next,
/// carries the settled place. A run its owner stopped is terminal already and is published again.
fn settle_progress(runtime: &DesktopSubagentRuntime, chat_id: &str, run_id: &str, update: WorkflowProgressUpdate) {
    let milestone = serde_json::from_value(serde_json::Value::String(update.milestone.to_owned())).ok();
    let workflow: SubagentWorkflowMetaV1 = update.workflow_meta;
    let progress = StageProgress { workflow, milestone };
    runtime.set_stage_progress(run_id, progress.clone());
    let stopped = runtime
        .snapshots_for_chat(chat_id)
        .into_iter()
        .find(|snapshot| snapshot_fields(snapshot).run_id == run_id && !snapshot_fields(snapshot).state.is_active());
    if let Some(SubagentRunSnapshot::V2(mut stopped)) = stopped {
        stopped.revision += 1;
        progress.show_on(&mut stopped);
        runtime.emit_snapshot(chat_id, SubagentRunSnapshot::V2(stopped));
    }
}
