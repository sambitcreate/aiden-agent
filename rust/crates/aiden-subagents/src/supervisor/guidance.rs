//! What reaches a supervisor's helpers from outside its batches: the person's guidance, and the
//! management actions of the parent's `subagent` tool.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio_util::sync::CancellationToken;

use super::{ActiveRunHandle, GUIDANCE_STOP_WARNING, SubagentSupervisor, format_supervisor_results, make_sup_result};
use crate::contracts::{SubagentManagementToolAction, SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};

/// What a management action of a reply that was stopped already answers.
const PARENT_CANCELLED: &str = "Parent generation cancelled.";

impl SubagentSupervisor {
    /// `observePendingUserGuidance`: `probe` says whether guidance is accepted and not yet read.
    pub fn observe_pending_user_guidance(&self, f: Arc<dyn Fn() -> bool + Send + Sync>) {
        *self.pending_guidance_fn.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(f);
    }

    pub(super) fn has_pending_user_guidance(&self) -> bool {
        let cb = self.pending_guidance_fn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        cb.is_some_and(|f| f())
    }

    /// What a batch answers that guidance kept from starting: each task reads as interrupted.
    pub(super) fn guided_away(&self, tasks: &[SubagentTaskRequest]) -> String {
        let warning = || Some(GUIDANCE_STOP_WARNING.to_owned());
        let results: Vec<SubagentTaskResult> = tasks
            .iter()
            .map(|task| make_sup_result(task, SubagentTaskStatus::Interrupted, String::new(), warning()))
            .collect();
        let config = &self.config;
        format_supervisor_results(&results, &config.provider_id, &config.model_id, &config.thinking_level)
    }

    /// Stops all currently live (running + queued) children for user guidance while allowing the
    /// parent supervisor call to return normally. Returns the number of live children signalled.
    pub async fn stop_live_children_for_guidance(&self) -> usize {
        let runs: Vec<ActiveRunHandle> = self.active_runs.lock().await.values().cloned().collect();
        let mut count = 0usize;
        for h in runs {
            if h.detached.load(Ordering::Acquire) {
                continue;
            }
            if !h.guidance_stopped.swap(true, Ordering::AcqRel) {
                h.stop_flag.store(true, Ordering::Release);
                *h.cancel_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(GUIDANCE_STOP_WARNING.to_owned());
                h.signal.cancel();
                count += 1;
            }
        }
        count
    }

    /// Manages background/control actions (`status`, `wait`, `stop`, `steer`, `retry`, `resume`, `detach`).
    /// Nothing is done for a reply `signal` ended already, and a `wait` ends with it.
    pub async fn manage(
        &self,
        action: SubagentManagementToolAction,
        signal: Option<CancellationToken>,
    ) -> Result<String, String> {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(PARENT_CANCELLED.to_owned());
        }
        self.hooks.manage_action(action, signal).await
    }
}
