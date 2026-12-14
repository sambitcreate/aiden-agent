//! Background (detached) approval path: `wrapBackgroundNeedsAttentionApproval` from
//! `subagent-hybrid-approvals.ts`.
//!
//! A background child has no foreground turn to hold an approval card. Its mid-run approvals
//! go through this wrapper instead of the interactive callbacks:
//! 1. the durable run moves `running -> needs_attention` with a bounded, redacted single-line
//!    activity (`subagentPendingQuestionActivity`);
//! 2. the child's active deadline timer pauses;
//! 3. the inference slot is yielded (`withoutInferenceLease`), so a `local: 1` deployment cannot
//!    deadlock while a person decides;
//! 4. the 30-minute window applies, and an abort of the caller's signal settles at once;
//! 5. on settle the deadline resumes and the run moves `needs_attention -> running`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::approval_v2::SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS;
use crate::wire::subagent_pending_question_activity;

pub type ApprovalFuture = Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
pub type UnitFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
pub type EnterFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
pub type BoolFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// `SubagentApprovalRequester` over the broker's descriptor type `D`:
/// `(descriptor, signal, ownerDocumentId) => Promise<boolean>`.
pub type SubagentApprovalRequester<D> =
    Arc<dyn Fn(D, Option<CancellationToken>, String) -> ApprovalFuture + Send + Sync>;

/// `withoutInferenceLease(operation)`.
pub type WithoutInferenceLeaseFn = Arc<dyn Fn(BoolFuture) -> BoolFuture + Send + Sync>;

/// `descriptor.summary` of a lane's approval descriptor.
pub type ApprovalSummaryFn<D> = Arc<dyn Fn(&D) -> Option<String> + Send + Sync>;

/// `WrapBackgroundNeedsAttentionApprovalInput`.
pub struct WrapBackgroundNeedsAttentionApprovalInput<D> {
    pub request_approval: SubagentApprovalRequester<D>,
    /// `running -> needs_attention` with the activity; an `Err` (run already terminal) fails closed.
    pub on_needs_attention: Arc<dyn Fn(String) -> EnterFuture + Send + Sync>,
    /// `needs_attention -> running`.
    pub on_resumed: Arc<dyn Fn() -> UnitFuture + Send + Sync>,
    pub without_inference_lease: Option<WithoutInferenceLeaseFn>,
    pub pause_deadline: Option<Arc<dyn Fn() + Send + Sync>>,
    pub resume_deadline: Option<Arc<dyn Fn() + Send + Sync>>,
    pub timeout_ms: Option<f64>,
    /// `descriptor.summary` (the broker descriptors differ per lane).
    pub summary_of: ApprovalSummaryFn<D>,
}

fn effective_timeout_ms(timeout: Option<f64>) -> u64 {
    match timeout {
        Some(t) if t.is_finite() && t > 0.0 => (t.floor() as i64).min(SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS) as u64,
        _ => SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS as u64,
    }
}

/// `wrapBackgroundNeedsAttentionApproval`.
pub fn wrap_background_needs_attention_approval<D: Send + 'static>(
    input: WrapBackgroundNeedsAttentionApprovalInput<D>,
) -> SubagentApprovalRequester<D> {
    let timeout_ms = effective_timeout_ms(input.timeout_ms);
    let input = Arc::new(input);
    Arc::new(move |descriptor: D, caller_signal: Option<CancellationToken>, owner_document_id: String| {
        let input = Arc::clone(&input);
        Box::pin(async move {
            if caller_signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
                return Ok(false);
            }
            let summary = (input.summary_of)(&descriptor).filter(|s| !s.is_empty());
            let activity = subagent_pending_question_activity(Some(&match summary {
                Some(s) => format!("Waiting for approval: {s}"),
                None => "Waiting for approval.".to_owned(),
            }));
            // `AbortSignal.any([callerSignal, timeoutController.signal])`.
            let combined = CancellationToken::new();
            let caller_link = caller_signal.clone().map(|caller| {
                let combined = combined.clone();
                tokio::spawn(async move {
                    caller.cancelled().await;
                    combined.cancel();
                })
            });

            let inner = Arc::clone(&input);
            let combined_for_run = combined.clone();
            let caller_for_run = caller_signal.clone();
            let run_approval: BoolFuture = Box::pin(async move {
                if (inner.on_needs_attention)(activity).await.is_err() {
                    // The run already terminalized or stopped: fail closed without prompting.
                    return false;
                }
                if combined_for_run.is_cancelled() {
                    return false;
                }
                if let Some(pause) = &inner.pause_deadline {
                    pause();
                }
                let ask = (inner.request_approval)(descriptor, Some(combined_for_run.clone()), owner_document_id);
                let approved = tokio::select! {
                    res = ask => res.unwrap_or(false),
                    () = combined_for_run.cancelled() => false,
                    () = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms)) => {
                        // "Background approval timed out."
                        combined_for_run.cancel();
                        false
                    }
                };
                if let Some(resume) = &inner.resume_deadline {
                    resume();
                }
                if !caller_for_run.as_ref().is_some_and(CancellationToken::is_cancelled) {
                    (inner.on_resumed)().await;
                }
                approved
            });

            let approved = match &input.without_inference_lease {
                Some(lease) => lease(run_approval).await,
                None => run_approval.await,
            };
            if let Some(link) = caller_link {
                link.abort();
            }
            Ok(approved)
        })
    })
}
