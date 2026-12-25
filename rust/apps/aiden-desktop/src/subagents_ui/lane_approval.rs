//! How the approvals of one lane of helpers reach a person: at once for a foreground helper, as a
//! wait of its saved run for a background one, and not at all for a helper run again on its own.

use std::sync::{Arc, PoisonError};

use aiden_subagent_tools::background::launch::BackgroundSubagentExecutionV2;
use aiden_subagents::hybrid_approvals::{
    WrapBackgroundNeedsAttentionApprovalInput, wrap_background_needs_attention_approval,
};
use aiden_subagents::wire::SubagentExecutionModeV2;
use tokio_util::sync::CancellationToken;

use super::{DesktopSubagentRuntime, DesktopSupervisorHooks, RunShellGrants, background_host};
use crate::subagent_tools::approval_cards::CardAsker;

type LaneApprovalFn<D> = Arc<
    dyn Fn(
            D,
            CancellationToken,
            String,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

/// What a background launch settled about its run's approvals before it started.
#[derive(Default)]
pub(super) struct LaunchApprovals {
    /// TS `preGrantedRunGrant`.
    pub(super) write_grants: RunShellGrants,
    /// TS `preGrantedShellRunGrant`.
    pub(super) shell_grants: RunShellGrants,
    /// TS `failClosedRequestApproval` (`background-retry-resume-v2.ts:384-387`): nobody asked for
    /// this run in a chat, so nobody is asked. What its grants no longer cover is refused.
    pub(super) fail_closed: bool,
}

impl LaunchApprovals {
    /// The launch's upfront run grants (first launch: `prepareHybridBackgroundRunGrants`; re-runs:
    /// the Full re-run grants).
    pub(super) fn of(execution: &BackgroundSubagentExecutionV2, run_id: &str) -> Self {
        let approvals = Self {
            fail_closed: [
                &execution.workspace_write_approval,
                &execution.shell_approval,
                &execution.acceptance_host_shell,
            ]
            .into_iter()
            .flatten()
            .any(|plan| plan.fail_closed_approvals),
            ..Self::default()
        };
        let insert = |grants: &RunShellGrants, grant| {
            if let Some(grant) = grant {
                grants.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.to_owned(), grant);
            }
        };
        let write = execution.workspace_write_approval.as_ref().and_then(|plan| plan.write_run_grant.clone());
        insert(&approvals.write_grants, write);
        let shell = [&execution.shell_approval, &execution.acceptance_host_shell]
            .into_iter()
            .find_map(|plan| plan.as_ref().and_then(|plan| plan.shell_run_grant.clone()));
        insert(&approvals.shell_grants, shell);
        approvals
    }
}

impl DesktopSupervisorHooks {
    /// Whose cards the cards of the helper `run_id` are.
    pub(super) fn card_asker(&self, run_id: &str) -> CardAsker {
        CardAsker {
            chat_id: self.chat_id.clone(),
            stream_id: self.generation_id.clone(),
            background: self.execution == SubagentExecutionModeV2::Background,
            helper_run: Some(run_id.to_owned()),
        }
    }

    /// `request` as this lane asks it for `run_id`.
    pub(super) fn lane_approval<D: Send + 'static>(
        &self,
        run_id: &str,
        request: LaneApprovalFn<D>,
        summary_of: fn(&D) -> Option<String>,
    ) -> LaneApprovalFn<D> {
        if self.fail_closed {
            return Arc::new(|_, _, _| Box::pin(async { Ok(false) }));
        }
        match self.execution {
            SubagentExecutionModeV2::Background => background_lane_approval(&self.runtime, run_id, request, summary_of),
            SubagentExecutionModeV2::Foreground => request,
        }
    }
}

/// TS `wrapBackgroundNeedsAttentionApproval` around one lane's interactive requester: a
/// background child's mid-run approval moves its durable run to `needs_attention` (with the
/// bounded activity) while a person decides, honours the 30-minute window and the run's stop
/// signal, and moves the run back to `running` on settle.
fn background_lane_approval<D: Send + 'static>(
    runtime: &Arc<DesktopSubagentRuntime>,
    run_id: &str,
    request: LaneApprovalFn<D>,
    summary_of: fn(&D) -> Option<String>,
) -> LaneApprovalFn<D> {
    let weak = Arc::downgrade(runtime);
    let (enter_weak, enter_run) = (weak.clone(), run_id.to_owned());
    let (resume_weak, resume_run) = (weak, run_id.to_owned());
    let wrapped = wrap_background_needs_attention_approval::<D>(WrapBackgroundNeedsAttentionApprovalInput {
        request_approval: Arc::new(move |descriptor, signal, owner| {
            let request = Arc::clone(&request);
            Box::pin(async move { request(descriptor, signal.unwrap_or_default(), owner).await })
        }),
        on_needs_attention: Arc::new(move |activity| {
            let host = enter_weak.upgrade().and_then(|rt| background_host::existing_host(&rt));
            let run_id = enter_run.clone();
            Box::pin(async move {
                let host = host.ok_or_else(|| "Background runtime is unavailable.".to_owned())?;
                host.coordinator().mark_needs_attention(&run_id, &activity).await.map(drop)
            })
        }),
        on_resumed: Arc::new(move || {
            let host = resume_weak.upgrade().and_then(|rt| background_host::existing_host(&rt));
            let run_id = resume_run.clone();
            Box::pin(async move {
                if let Some(host) = host {
                    drop(host.coordinator().resume_from_needs_attention(&run_id).await);
                }
            })
        }),
        without_inference_lease: None,
        pause_deadline: None,
        resume_deadline: None,
        timeout_ms: None,
        summary_of: Arc::new(summary_of),
    });
    Arc::new(move |descriptor, signal, owner| wrapped(descriptor, Some(signal), owner))
}
