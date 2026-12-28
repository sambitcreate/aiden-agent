//! One tool call before it runs: asking the approval policy, and what a refusal leaves behind.

use std::sync::{Arc, Weak};

use aiden_agent_core::{BeforeToolCallContext, CancelSignal};

use super::{ApprovalAsk, ApprovalNeed, ApprovalPolicy, ServiceHooks, lock};

impl ServiceHooks {
    /// `deps.approvals.review_in_run(…)` off the async runtime: Auto's judge call blocks for up to
    /// its timeout. Stopping the run aborts the judge, which then defers. A policy that panics
    /// fails closed to a plain card.
    pub(super) async fn review_in_run(
        &self,
        approvals: Arc<dyn ApprovalPolicy>,
        call: &BeforeToolCallContext<'_>,
        signal: &CancelSignal,
        hook: Option<aiden_approvals::workspace_tool_approval::WorkspaceHook>,
    ) -> ApprovalNeed {
        let abort = aiden_approvals::coordinator::AbortSignal::new();
        if signal.is_cancelled() {
            abort.abort();
        }
        let port = self.run_approval.for_call(abort.clone()).with_hook(hook);
        let chat_id = self.chat_id.clone();
        let tool_name = call.tool_call.name.clone();
        let tool_call_id = call.tool_call.id.clone();
        let args = call.args.clone();
        let fail_closed = || {
            ApprovalNeed::Ask(Box::new(ApprovalAsk {
                summary: call.tool_call.name.clone(),
                details: None,
                scopes: None,
                rule_target: None,
            }))
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return approvals.review_in_run(&chat_id, &tool_name, &tool_call_id, &args, &port);
        }
        let mut review = tokio::task::spawn_blocking(move || {
            approvals.review_in_run(&chat_id, &tool_name, &tool_call_id, &args, &port)
        });
        let joined = tokio::select! {
            joined = &mut review => joined,
            () = signal.cancelled() => {
                abort.abort();
                review.await
            }
        };
        joined.unwrap_or_else(|_| fail_closed())
    }

    /// `timeline.toolFinished(toolCallId, "blocked")`: a call the gate refused is no failed one. The
    /// caller leaves a run that is being stopped to the sweep that cancels its open steps.
    pub(super) fn step_blocked(&self, tool_call_id: &str) {
        if let Some(projector) = lock(&self.projector).as_ref().and_then(Weak::upgrade) {
            lock(&projector.timeline).tool_finished(tool_call_id, "blocked", None, false);
        }
    }
}
