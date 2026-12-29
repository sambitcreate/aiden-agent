//! A workflow stage's child on its generation's supervisor: the `execute` half of TS
//! `runPipeline` stages and `runWorkflow` script calls (`subagent-supervisor-core.ts`).
//!
//! `WorkflowSupervisor` plans the lanes and mints each stage's grant; the child itself runs here,
//! so it passes the same tools, approvals, limits and checks as a helper of an ordinary batch.

use super::*;

/// One prepared stage, before its child starts.
pub struct SupervisorStageBinding {
    pub identity: SubagentRunIdentity,
    pub task: SubagentTaskRequest,
    pub authority: SubagentAuthorityV2,
    pub model: ResolvedSupervisorChildModel,
    /// The managed worktree of the stage's lane, when it does not run in the chat's own folder.
    pub lane_root: Option<std::path::PathBuf>,
    pub custom_agent: Option<SupervisorStageAgent>,
    pub record_acceptance_progress: Option<RecordAcceptanceProgressFn>,
}

/// The approved custom agent a stage runs as, narrowed for this stage.
#[derive(Clone)]
pub struct SupervisorStageAgent {
    pub agent: SupervisorDetachCustomAgent,
    pub profile: SupervisorAgentProfile,
    pub read_tool_ceiling: Vec<String>,
    pub allowed_write_tools: Option<Vec<String>>,
}

/// What the workflow gives a stage's child when its turn comes.
pub struct SupervisorStageRun {
    pub request: SubagentTaskRequest,
    pub context: SubagentContextCapture,
    pub workspace_root: String,
    pub deadline_ms: u64,
    pub max_turns: u32,
    pub signal: CancellationToken,
    pub consume_network_operation: Option<ConsumeNetworkOpFn>,
}

/// What the child used, for the workflow's own limits (TS `stageUsage`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SupervisorStageUsage {
    pub tokens: u64,
    pub tool_calls: u64,
    pub output_chars: u64,
    pub turns: u64,
}

/// A stage between its preparation and its settled result.
#[derive(Clone)]
pub(super) struct PreparedStage {
    identity: SubagentRunIdentity,
    task: SubagentTaskRequest,
    authority: SubagentAuthorityV2,
    model: ResolvedSupervisorChildModel,
    custom_agent: Option<SupervisorStageAgent>,
    watchdog: Option<crate::acceptance::SupervisorWatchdogController>,
}

impl SubagentSupervisor {
    /// TS `selectChildModel(task)`: the model the turn's policy picks for this task, or why a
    /// requested model or effort is refused.
    pub async fn select_child_model(&self, task: &SubagentTaskRequest) -> Result<ResolvedSupervisorChildModel, String> {
        if let Some(selector) = self.model_selector.as_ref() {
            return selector.select(task.clone()).await;
        }
        if task.model.is_some() || task.effort.is_some() {
            return Err("Model and effort overrides are not available for this response.".to_owned());
        }
        Ok(ResolvedSupervisorChildModel {
            provider_id: self.config.provider_id.clone(),
            model_id: self.config.model_id.clone(),
            thinking_level: self.config.thinking_level.clone(),
            selection_source: SubagentModelSelectionSource::Inherited,
            context_window: None,
        })
    }

    /// Registers a stage whose grant was just minted and returns its acceptance collaborators
    /// (TS `createWatchdogController` + `preparedRun.acceptanceHostShell` / `runAcceptanceReviewer`).
    pub fn bind_stage(&self, binding: SupervisorStageBinding) -> SupervisorAcceptanceDependencies {
        self.hooks.stage_prepared(&binding);
        let SupervisorStageBinding {
            identity, task, authority, model, custom_agent, record_acceptance_progress, ..
        } = binding;
        let watchdog = self.hooks.create_watchdog_controller(&identity, &task, &authority, &model);
        let mut deps = self.hooks.acceptance_dependencies(&identity, &task, &authority);
        if deps.watchdog_boundary.is_none() {
            deps.watchdog_boundary = watchdog.as_ref().and_then(|watchdog| watchdog.boundary_runner.clone());
        }
        AcceptanceProgressSinks { prepared: record_acceptance_progress, projector: self.config.projector.clone() }
            .install(&mut deps, &identity.run_id);
        let run_id = identity.run_id.clone();
        self.lock_stages().insert(run_id, PreparedStage { identity, task, authority, model, custom_agent, watchdog });
        deps
    }

    /// Runs a bound stage's child. The stage stays open until [`Self::finish_stage`].
    pub async fn run_stage_child(
        &self,
        run_id: &str,
        run: SupervisorStageRun,
        acceptance_attestation_required: bool,
    ) -> (Result<SubagentTaskResult, String>, SupervisorStageUsage) {
        let Some(stage) = self.lock_stages().get(run_id).cloned() else {
            return (Err("The workflow stage was not prepared.".to_owned()), SupervisorStageUsage::default());
        };
        if let Err(error) = self.begin_stage(&stage, &run.request).await {
            return (Err(error), SupervisorStageUsage::default());
        }
        let mut telemetry = SupervisorChildTelemetry::standalone(run_id, run.signal.clone());
        telemetry.projector.clone_from(&self.config.projector);
        telemetry.child_limits.max_tool_calls = Some(crate::child_runtime::MAX_SUBAGENT_CHILD_TOOL_CALLS);
        telemetry.child_limits.time_limit = self.time_limit;
        let telemetry = Arc::new(telemetry);
        let transcript = self.transcript_factory.as_ref().map(|create| {
            let recorder = create(run_id, &run.request);
            self.recordings.register(run_id, Arc::clone(&recorder));
            recorder
        });
        let steer_slot = ChildSteerSlot::default();
        self.lock_steers().insert(run_id.to_owned(), steer_slot.clone());
        let health = self.config.health_metrics.clone();
        let PreparedStage { identity, authority, model, custom_agent, watchdog, .. } = stage;
        let read_tool_ceiling = match custom_agent.as_ref() {
            Some(agent) => {
                agent.read_tool_ceiling.iter().filter(|name| self.inherited_ceiling.contains(name)).cloned().collect()
            }
            None => self.inherited_ceiling.clone(),
        };
        let result = self
            .hooks
            .run_child(SupervisorChildInput {
                identity,
                max_turns: run.max_turns,
                deadline_ms: run.deadline_ms,
                provider_id: model.provider_id,
                model_id: model.model_id,
                thinking_level: model.thinking_level,
                model_selection: Some(model.selection_source),
                authority: Some(authority),
                stop_flag: Arc::new(AtomicBool::new(false)),
                signal: run.signal,
                cancel_reason: Arc::new(std::sync::Mutex::new(None)),
                compaction_engine: self.compaction_engine.clone(),
                workspace_root: run.workspace_root,
                permission: self.permission.clone(),
                telemetry: Arc::clone(&telemetry),
                consume_network_operation: run.consume_network_operation,
                // Stages never delegate and ask their lead nothing (TS passes neither hook).
                execute_nested: None,
                contact_supervisor: None,
                transcript,
                on_cleanup_failure: Arc::new(move || {
                    if let Some(health) = health.as_ref() {
                        health.cleanup_failed();
                    }
                }),
                steer_slot,
                watchdog: watchdog.and_then(|watchdog| watchdog.child_hook),
                read_tool_ceiling: Some(read_tool_ceiling),
                allowed_write_tools: custom_agent.as_ref().and_then(|agent| agent.allowed_write_tools.clone()),
                agent_profile: Some(
                    custom_agent.as_ref().map_or_else(|| builtin_profile(&run.request), |agent| agent.profile.clone()),
                ),
                custom_agent: custom_agent.map(|agent| agent.agent),
                acceptance_attestation_required,
                cached_fork: None,
                request: run.request,
                context: run.context,
            })
            .await;
        self.lock_steers().remove(run_id);
        let budget = &telemetry.budget;
        let usage = SupervisorStageUsage {
            tokens: budget.tokens_used.load(Ordering::Acquire),
            tool_calls: budget.tool_calls_used.load(Ordering::Acquire),
            output_chars: budget.output_chars_used.load(Ordering::Acquire),
            turns: budget.turns_used.load(Ordering::Acquire),
        };
        (result, usage)
    }

    /// TS `onStageSettled` / a settled script call: closes the stage's transcript and publishes
    /// its one terminal snapshot. A stage that never started leaves no run behind.
    pub async fn finish_stage(&self, run_id: &str, result: &SubagentTaskResult) {
        self.lock_stages().remove(run_id);
        self.recordings.settle(run_id, transcript_finish_status(result.status));
        let Some(projector) = self.config.projector.as_ref() else { return };
        let projector = projector.lock().await;
        let finished = projector.finish_result(FinishSubagentRunInput {
            run_id: run_id.to_owned(),
            state: task_status_to_run_state(result.status),
            report: (!result.summary.is_empty()).then(|| result.summary.clone()),
            error: (result.status == SubagentTaskStatus::Failed).then(|| result.warning.clone()).flatten(),
            warnings: result.warning.clone().into_iter().collect(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: result.summary_truncated == Some(true),
        });
        if matches!(finished, Ok(Some(_))) {
            self.publish_live(&projector);
        }
    }

    /// Forgets a stage that was prepared but will not run or settle.
    pub async fn abandon_stage(&self, run_id: &str) {
        let stage = self.lock_stages().remove(run_id);
        let Some(stage) = stage else { return };
        let stopped = make_sup_result(&stage.task, SubagentTaskStatus::Interrupted, String::new(), None);
        self.finish_stage(run_id, &stopped).await;
    }

    /// TS `projector.begin(identity, task, childModelProjection(childModel))`.
    async fn begin_stage(&self, stage: &PreparedStage, task: &SubagentTaskRequest) -> Result<(), String> {
        let Some(projector) = self.config.projector.as_ref() else { return Ok(()) };
        let projector = projector.lock().await;
        projector.register_with_model(
            RegisterSubagentRunInput {
                run_id: stage.identity.run_id.clone(),
                group_id: stage.identity.group_id.clone(),
                generation_id: self.config.generation_id.clone(),
                child_id: stage.identity.child_id.clone(),
                chat_id: self.config.chat_id.clone(),
                workspace_id: self.config.workspace_id.clone(),
                role: task.role,
                label: task.label.clone(),
                task: task.task.clone(),
                model_id: stage.model.model_id.clone(),
                model_selection_source: Some(stage.model.selection_source),
                context_window: stage.model.context_window,
            },
            Some(RegisterSubagentRunModel {
                provider_id: stage.model.provider_id.clone(),
                thinking_level: stage.model.thinking_level.clone(),
            }),
        )?;
        projector.flush_result().await?;
        projector.mark_running(&stage.identity.run_id);
        self.publish_live(&projector);
        Ok(())
    }

    fn publish_live(&self, projector: &SubagentEventProjector) {
        if let Some(publish) = self.config.on_live_snapshots.as_ref() {
            let snapshots = projector.snapshots().into_iter();
            publish(snapshots.map(|snapshot| SubagentRunSnapshot::V1(Box::new(snapshot))).collect());
        }
    }

    fn lock_stages(&self) -> std::sync::MutexGuard<'_, HashMap<String, PreparedStage>> {
        self.stages.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_steers(&self) -> std::sync::MutexGuard<'_, HashMap<String, ChildSteerSlot>> {
        self.live_steers.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// TS `resolveAgentProfileContext({ agentName: role, source: "builtin" })`.
fn builtin_profile(task: &SubagentTaskRequest) -> SupervisorAgentProfile {
    SupervisorAgentProfile {
        agent_name: task.role.as_str().to_owned(),
        source: crate::refinements::SubagentAgentProfileSource::Builtin,
        custom_agent_memory_enabled: false,
    }
}
