//! What a prepared run leaves with its generation: the launch manifest the V2 run store checks,
//! and for a workflow stage (`runPipeline` / `runWorkflow`) also the grant, folder and agent its
//! child runs with. Child of `subagent_supervisor_bridge`.

use std::sync::{Arc, PoisonError};

use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
use aiden_subagents::run_store_v2::SubagentPrivateRunManifestV2;
use aiden_subagents::supervisor::{SubagentRunIdentity, SupervisorStageBinding};
use aiden_subagents::wire::{
    MAX_SUBAGENT_MILESTONES, SubagentMilestoneKind, SubagentRunSnapshotV2, SubagentWorkflowMetaV1,
};

use super::super::DesktopSubagentRuntime;
use super::{DesktopSupervisorHooks, RunWorktree};

/// Where a workflow stage stands in its lane (TS `updateWorkflowProgress`).
#[derive(Debug, Clone)]
pub(in super::super) struct StageProgress {
    pub workflow: SubagentWorkflowMetaV1,
    /// `stage_completed` or `lane_blocked` once the stage settled.
    pub milestone: Option<SubagentMilestoneKind>,
}

impl StageProgress {
    /// Puts the stage's place and its last milestone on the snapshot its run publishes.
    pub(in super::super) fn show_on(self, snapshot: &mut SubagentRunSnapshotV2) {
        snapshot.workflow = Some(self.workflow);
        if let Some(milestone) = self.milestone {
            let milestones = snapshot.milestones.get_or_insert_with(Vec::new);
            if milestones.last() != Some(&milestone) && milestones.len() < MAX_SUBAGENT_MILESTONES {
                milestones.push(milestone);
            }
        }
    }
}

impl DesktopSupervisorHooks {
    /// TS `prepareRun`: the immutable launch manifest carries the minted grant; the V2 run store
    /// only accepts snapshots that match it.
    pub(super) fn run_manifest(
        &self,
        identity: &SubagentRunIdentity,
        task: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> SubagentPrivateRunManifestV2 {
        let mut manifest = SubagentPrivateRunManifestV2::v2_native(
            identity.run_id.clone(),
            self.generation_id.clone(),
            identity.child_id.clone(),
            self.chat_id.clone(),
            self.workspace_id.clone(),
            // `task: canonical.taskPreview`: a long task is saved as its snapshot shows it.
            aiden_subagents::event_projector::subagent_task_preview(&task.task),
            authority.clone(),
        );
        // TS `outputSchemaDigests`: the manifest keeps only the schema digest.
        manifest.output_schema_digest =
            task.output_schema.as_ref().map(aiden_subagents::structured_output::subagent_output_schema_digest);
        // TS `acceptancePolicyDigests`: pinned when the run's resolved policy is active.
        manifest.acceptance_policy_digest = self.foreground_acceptance_policy_digest(task, authority);
        manifest
    }

    /// TS foreground persistence `prepareRun` for a workflow stage: its child runs through
    /// [`DesktopSupervisorHooks::run_child`] under this grant, in its lane's folder.
    pub(super) fn bind_stage(&self, stage: &SupervisorStageBinding) {
        let run_id = &stage.identity.run_id;
        self.runtime.register_manifest(self.run_manifest(&stage.identity, &stage.task, &stage.authority));
        self.authorities.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.clone(), stage.authority.clone());
        if let Some(agent) = stage.custom_agent.as_ref() {
            self.agent_names
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(run_id.clone(), agent.agent.name.clone());
        }
        if let Some(root) = stage.lane_root.clone() {
            self.worktrees
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(run_id.clone(), RunWorktree { root, summary: None });
        }
    }
}

/// TS `prepared.complete(result)` -> `structuredOutputStatuses` / `acceptanceStatuses`: the terminal
/// snapshot carries a status only beside an output schema or acceptance policy digest.
pub(in super::super) fn settle_manifest(
    runtime: &Arc<DesktopSubagentRuntime>,
    run_id: &str,
    result: &SubagentTaskResult,
) {
    let Some(mut manifest) = runtime.manifest_for_run(run_id) else { return };
    let status = result
        .structured_output_status
        .as_deref()
        .and_then(|status| serde_json::from_value(serde_json::Value::String(status.to_owned())).ok());
    if status.is_some() {
        manifest.structured_output_status = status;
    }
    if result.acceptance_status.is_some() && manifest.acceptance_policy_digest.is_some() {
        manifest.acceptance_status = result.acceptance_status;
    }
    runtime.register_manifest(manifest);
}
