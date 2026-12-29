//! Opt-In Second-Model Subagent Watchdog Runner & Per-Run Controller
//! (1:1 port of `main/services/subagents/watchdog/subagent-watchdog-runner.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_subagents::eligibility::{can_dispatch_subagent_model, is_acp_harness_provider};
use aiden_subagents::model_selection::{SubagentResponseModelVerification, verify_subagent_response_model};
use aiden_subagents::wire::SubagentWorktreeSummary;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::watchdog::core::{
    BuildSubagentWatchdogPromptInput, ComputeSubagentChangeSignatureInput, EffectiveSubagentWatchdogConfig,
    SubagentWatchdogCadence, SubagentWatchdogRunTracker, SubagentWatchdogStatus, SubagentWatchdogToolEventSummary,
    SubagentWatchdogVerdict, WATCHDOG_MAX_TOKENS, WATCHDOG_TIMEOUT_MS, WatchdogSkipReason, WatchdogTrackerAction,
    build_subagent_watchdog_prompt, compute_subagent_change_signature, format_watchdog_blocker_lines,
    format_watchdog_steer_guidance, parse_subagent_watchdog_verdict,
};
use crate::watchdog::trust::ApprovedWatchdogGuidance;

#[derive(Debug, Clone)]
pub struct WatchdogModelRequest {
    pub provider_id: String,
    pub model_id: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub tools_count: usize,
    pub max_tokens: u32,
    pub max_retry_delay_ms: u32,
    pub cache_retention: &'static str,
    pub reasoning: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WatchdogModelResponse {
    pub observed_model: Option<String>,
    pub stop_reason: String,
    pub text: String,
    pub had_tool_calls: bool,
    /// The whole answer, for the chat's spending and Usage.
    pub message: Option<Arc<aiden_pi_ai::AssistantMessage>>,
}

pub type WatchdogModelCaller = Arc<
    dyn Fn(
            WatchdogModelRequest,
            CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<WatchdogModelResponse, String>> + Send>>
        + Send
        + Sync,
>;

pub type CheckSpendingRefusalFn =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>> + Send + Sync>;
pub type RecordUsageFn = Arc<dyn Fn(WatchdogModelResponse) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Why a review gave no verdict (the `code` of `logWatchdogFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogFailureCode {
    ProviderFailure,
    Runtime,
    InvalidMessage,
}

/// `logWatchdogFailure`, with its `detail`.
pub type LogWatchdogFailureFn = Arc<dyn Fn(WatchdogFailureCode, &str) + Send + Sync>;

/// What a [`WatchdogModelCaller`] says when the provider ended without an answer.
pub const NO_WATCHDOG_MESSAGE: &str = "Watchdog did not return an assistant message.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentWatchdogCallOutcome {
    Ok { verdict: SubagentWatchdogVerdict },
    Unavailable { reason: String },
}

pub struct RunSubagentWatchdogCallInput {
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: Option<String>,
    pub trigger: SubagentWatchdogCadence,
    pub child_role: String,
    pub child_label: String,
    pub child_task: String,
    pub changed_files: Vec<String>,
    pub lsp_diagnostics: Vec<String>,
    pub recent_work: Vec<String>,
    pub recent_tool_events: Vec<SubagentWatchdogToolEventSummary>,
    pub trusted_watchdog_guidance: Option<String>,
    pub verify_response_model: bool,
    pub model_aliases: HashMap<String, Vec<String>>,
    pub check_spending_refusal: Option<CheckSpendingRefusalFn>,
    pub record_usage: Option<RecordUsageFn>,
    pub record_spending: Option<RecordUsageFn>,
    pub log_failure: Option<LogWatchdogFailureFn>,
    pub caller: WatchdogModelCaller,
    pub signal: Option<CancellationToken>,
    pub timeout_ms: Option<u64>,
}

/// `runSubagentWatchdogCall`.
pub async fn run_subagent_watchdog_call(input: RunSubagentWatchdogCallInput) -> SubagentWatchdogCallOutcome {
    let log = input.log_failure.clone();
    let unavailable = |code: WatchdogFailureCode, detail: Option<&str>, reason: String| {
        if let Some(log) = &log {
            log(code, detail.unwrap_or(&reason));
        }
        SubagentWatchdogCallOutcome::Unavailable { reason }
    };
    if !can_dispatch_subagent_model(&input.provider_id) || is_acp_harness_provider(&input.provider_id) {
        let reason = "Watchdog requires a non-ACP model provider.".to_owned();
        return unavailable(WatchdogFailureCode::Runtime, None, reason);
    }
    if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return SubagentWatchdogCallOutcome::Unavailable { reason: "Watchdog review cancelled.".to_owned() };
    }
    if let Some(ref check_spend) = input.check_spending_refusal {
        match check_spend().await {
            Ok(Some(_)) => {
                return unavailable(
                    WatchdogFailureCode::Runtime,
                    Some("spending limit reached before watchdog dispatch"),
                    "Watchdog skipped because the chat spending limit was reached.".to_owned(),
                );
            }
            Err(_) => {
                return unavailable(
                    WatchdogFailureCode::Runtime,
                    Some("spending check failed before watchdog dispatch"),
                    "Watchdog skipped because the spending check failed.".to_owned(),
                );
            }
            Ok(None) => {}
        }
    }

    let prompt = build_subagent_watchdog_prompt(&BuildSubagentWatchdogPromptInput {
        trigger: input.trigger,
        child_role: input.child_role,
        child_label: input.child_label,
        child_task: input.child_task,
        changed_files: input.changed_files,
        lsp_diagnostics: input.lsp_diagnostics,
        recent_work: input.recent_work,
        recent_tool_events: input.recent_tool_events,
        trusted_watchdog_guidance: input.trusted_watchdog_guidance,
    });

    let timeout_ms = input.timeout_ms.unwrap_or(WATCHDOG_TIMEOUT_MS).clamp(1, WATCHDOG_TIMEOUT_MS);
    let call_token = input.signal.as_ref().map(CancellationToken::child_token).unwrap_or_default();
    let reasoning = input.thinking_level.filter(|t| t != "off");

    let req = WatchdogModelRequest {
        provider_id: input.provider_id.clone(),
        model_id: input.model_id.clone(),
        system_prompt: prompt.system_prompt,
        user_prompt: prompt.user_prompt,
        tools_count: 0,
        max_tokens: WATCHDOG_MAX_TOKENS,
        max_retry_delay_ms: 0,
        cache_retention: "none",
        reasoning,
    };

    let fut = (input.caller)(req, call_token.clone());
    tokio::pin!(fut);
    let sleep = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(sleep);

    let resp = tokio::select! {
        res = &mut fut => match res {
            Ok(r) => r,
            Err(e) => {
                let code = if e == NO_WATCHDOG_MESSAGE {
                    WatchdogFailureCode::InvalidMessage
                } else {
                    WatchdogFailureCode::ProviderFailure
                };
                return unavailable(code, None, e);
            }
        },
        () = &mut sleep => {
            call_token.cancel();
            return unavailable(WatchdogFailureCode::ProviderFailure, None, "Watchdog review timed out.".to_owned());
        }
        () = call_token.cancelled() => {
            return unavailable(WatchdogFailureCode::ProviderFailure, None, "Subagent watchdog cancelled.".to_owned());
        }
    };

    if resp.stop_reason == "aborted" || resp.stop_reason == "error" {
        let reason = "Watchdog provider call ended with an error.".to_owned();
        return unavailable(WatchdogFailureCode::ProviderFailure, None, reason);
    }

    if input.verify_response_model
        && let SubagentResponseModelVerification::Failed { message, .. } = verify_subagent_response_model(
            &input.provider_id,
            &input.model_id,
            resp.observed_model.as_deref(),
            Some(&input.model_aliases),
        )
    {
        return unavailable(WatchdogFailureCode::InvalidMessage, None, message);
    }

    if let Some(ref rec) = input.record_spending {
        rec(resp.clone()).await;
    }
    if let Some(ref rec) = input.record_usage {
        rec(resp.clone()).await;
    }

    match parse_subagent_watchdog_verdict(&resp.text, resp.had_tool_calls) {
        Ok(verdict) => SubagentWatchdogCallOutcome::Ok { verdict },
        Err(reason) => unavailable(WatchdogFailureCode::InvalidMessage, None, reason),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogMidRunAction {
    Skip,
    Pass,
    Warn,
    Steer,
    HaltStalemate,
    UnavailableFail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWatchdogMidRunOutcome {
    pub action: WatchdogMidRunAction,
    pub watchdog_status: Option<SubagentWatchdogStatus>,
    pub steer_guidance: Option<String>,
    pub warning: Option<String>,
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogBoundaryDecision {
    Skip,
    Pass,
    Concern,
    Unavailable,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWatchdogBoundaryOutcome {
    pub decision: WatchdogBoundaryDecision,
    pub watchdog_status: Option<SubagentWatchdogStatus>,
    pub reason: Option<String>,
    pub blockers: Vec<String>,
}

pub type WatchdogInvokeFn = Arc<
    dyn Fn(
            SubagentWatchdogCadence,
            Vec<String>,
            Vec<String>,
            Vec<String>,
            Vec<SubagentWatchdogToolEventSummary>,
            Option<ApprovedWatchdogGuidance>,
            Option<CancellationToken>,
        ) -> Pin<Box<dyn Future<Output = SubagentWatchdogCallOutcome> + Send>>
        + Send
        + Sync,
>;
pub type LoadApprovedGuidanceFn = Arc<dyn Fn(&PathBuf) -> Option<ApprovedWatchdogGuidance> + Send + Sync>;

pub struct CreateSubagentWatchdogControllerInput {
    pub config: EffectiveSubagentWatchdogConfig,
    pub allow_watchdog: bool,
    pub workspace_root: PathBuf,
    pub load_approved_guidance: Option<LoadApprovedGuidanceFn>,
    pub invoke: WatchdogInvokeFn,
}

/// Shared per-run Watchdog controller serializing mid-run & boundary reviews (`createSubagentWatchdogController`).
pub struct SubagentWatchdogController {
    pub enabled: bool,
    config: EffectiveSubagentWatchdogConfig,
    workspace_root: PathBuf,
    load_approved_guidance: Option<LoadApprovedGuidanceFn>,
    invoke: WatchdogInvokeFn,
    tracker: Mutex<SubagentWatchdogRunTracker>,
    total_committed_mutating_calls: AtomicU32,
    review_lock: AsyncMutex<()>,
}

impl SubagentWatchdogController {
    pub fn new(input: CreateSubagentWatchdogControllerInput) -> Self {
        let enabled = input.allow_watchdog && input.config.enabled;
        Self {
            enabled,
            config: input.config,
            workspace_root: input.workspace_root,
            load_approved_guidance: input.load_approved_guidance,
            invoke: input.invoke,
            tracker: Mutex::new(SubagentWatchdogRunTracker::default()),
            total_committed_mutating_calls: AtomicU32::new(0),
            review_lock: AsyncMutex::new(()),
        }
    }

    pub fn last_status(&self) -> Option<SubagentWatchdogStatus> {
        self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner).last_status()
    }

    pub fn lsp_prepass_enabled(&self) -> bool {
        self.config.lsp_prepass
    }

    pub fn review_count(&self) -> u32 {
        self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner).review_count()
    }

    pub fn note_committed_mutation(&self, count: u32) {
        self.total_committed_mutating_calls.fetch_max(count, Ordering::SeqCst);
    }

    pub async fn review_mid_run(
        &self,
        changed_files: Vec<String>,
        recent_work: Vec<String>,
        recent_tool_events: Vec<SubagentWatchdogToolEventSummary>,
        committed_mutating_tool_calls: u32,
        signal: Option<CancellationToken>,
    ) -> SubagentWatchdogMidRunOutcome {
        self.note_committed_mutation(committed_mutating_tool_calls);
        if !self.enabled || self.config.cadence != SubagentWatchdogCadence::MidRun {
            return SubagentWatchdogMidRunOutcome {
                action: WatchdogMidRunAction::Skip,
                watchdog_status: self.last_status(),
                steer_guidance: None,
                warning: None,
                blockers: Vec::new(),
            };
        }
        let _guard = self.review_lock.lock().await;
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return SubagentWatchdogMidRunOutcome {
                action: WatchdogMidRunAction::Skip,
                watchdog_status: self.last_status(),
                steer_guidance: None,
                warning: None,
                blockers: Vec::new(),
            };
        }
        let signature = compute_subagent_change_signature(&ComputeSubagentChangeSignatureInput {
            changed_files: changed_files.clone(),
            committed_mutating_tool_calls: Some(committed_mutating_tool_calls),
            ..Default::default()
        });
        {
            let tracker = self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if tracker.check_skip(&signature).is_some() {
                return SubagentWatchdogMidRunOutcome {
                    action: WatchdogMidRunAction::Skip,
                    watchdog_status: tracker.last_status(),
                    steer_guidance: None,
                    warning: None,
                    blockers: Vec::new(),
                };
            }
        }
        let guidance = self.load_approved_guidance.as_ref().and_then(|f| f(&self.workspace_root));
        let outcome = (self.invoke)(
            SubagentWatchdogCadence::MidRun,
            changed_files,
            Vec::new(),
            recent_work,
            recent_tool_events,
            guidance,
            signal,
        )
        .await;

        let mut tracker = self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match outcome {
            SubagentWatchdogCallOutcome::Unavailable { reason } => {
                tracker.record_unavailable();
                if self.config.fail_closed_on_error {
                    SubagentWatchdogMidRunOutcome {
                        action: WatchdogMidRunAction::UnavailableFail,
                        watchdog_status: Some(SubagentWatchdogStatus::Unavailable),
                        steer_guidance: None,
                        warning: Some(reason),
                        blockers: Vec::new(),
                    }
                } else {
                    SubagentWatchdogMidRunOutcome {
                        action: WatchdogMidRunAction::Warn,
                        watchdog_status: Some(SubagentWatchdogStatus::Unavailable),
                        steer_guidance: None,
                        warning: Some(format!("Subagent watchdog unavailable: {reason}")),
                        blockers: Vec::new(),
                    }
                }
            }
            SubagentWatchdogCallOutcome::Ok { verdict } => {
                let blockers = format_watchdog_blocker_lines(&verdict);
                let steer_g = format_watchdog_steer_guidance(&verdict);
                let decision = tracker.record_verdict(&signature, verdict);
                match decision.action {
                    WatchdogTrackerAction::HaltStalemate => SubagentWatchdogMidRunOutcome {
                        action: WatchdogMidRunAction::HaltStalemate,
                        watchdog_status: Some(SubagentWatchdogStatus::Blocked),
                        steer_guidance: None,
                        warning: Some(
                            "Subagent watchdog reached 2 consecutive blockers and halted steering.".to_owned(),
                        ),
                        blockers,
                    },
                    WatchdogTrackerAction::Steer => SubagentWatchdogMidRunOutcome {
                        action: WatchdogMidRunAction::Steer,
                        watchdog_status: Some(SubagentWatchdogStatus::Blocked),
                        steer_guidance: Some(steer_g),
                        warning: None,
                        blockers,
                    },
                    WatchdogTrackerAction::Warn => SubagentWatchdogMidRunOutcome {
                        action: WatchdogMidRunAction::Warn,
                        watchdog_status: Some(SubagentWatchdogStatus::Concern),
                        steer_guidance: None,
                        warning: blockers.first().cloned(),
                        blockers: Vec::new(),
                    },
                    WatchdogTrackerAction::Pass => SubagentWatchdogMidRunOutcome {
                        action: WatchdogMidRunAction::Pass,
                        watchdog_status: Some(SubagentWatchdogStatus::Passed),
                        steer_guidance: None,
                        warning: None,
                        blockers: Vec::new(),
                    },
                }
            }
        }
    }

    pub async fn review_boundary(
        &self,
        changed_files: Vec<String>,
        lsp_blockers: Vec<String>,
        summary: String,
        worktree_summary: Option<&SubagentWorktreeSummary>,
        signal: Option<CancellationToken>,
    ) -> SubagentWatchdogBoundaryOutcome {
        if !self.enabled {
            return SubagentWatchdogBoundaryOutcome {
                decision: WatchdogBoundaryDecision::Skip,
                watchdog_status: None,
                reason: None,
                blockers: Vec::new(),
            };
        }
        let _guard = self.review_lock.lock().await;
        let mut merged_set = HashSet::new();
        let mut merged = Vec::new();
        for f in changed_files.into_iter().chain(worktree_summary.map(|w| w.changed_files.clone()).unwrap_or_default())
        {
            if merged_set.insert(f.clone()) {
                merged.push(f);
            }
        }
        let total_muts = self.total_committed_mutating_calls.load(Ordering::SeqCst);
        let signature = compute_subagent_change_signature(&ComputeSubagentChangeSignatureInput {
            changed_files: merged.clone(),
            git_diff_stat: worktree_summary.and_then(|w| w.stat_line.clone()),
            lsp_blockers: lsp_blockers.clone(),
            committed_mutating_tool_calls: Some(total_muts),
            ..Default::default()
        });
        {
            let tracker = self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(skip_reason) = tracker.check_skip(&signature) {
                if tracker.last_status() == Some(SubagentWatchdogStatus::Blocked) {
                    let reason = match skip_reason {
                        WatchdogSkipReason::Stalemate => {
                            "Subagent watchdog reached 2 consecutive blockers and rejected acceptance."
                        }
                        WatchdogSkipReason::Unchanged => {
                            "Subagent watchdog flagged an unresolved blocker and no changes were made after steering."
                        }
                        WatchdogSkipReason::ReviewCap => {
                            "Subagent watchdog reached its review limit with an unresolved blocker."
                        }
                    };
                    return SubagentWatchdogBoundaryOutcome {
                        decision: WatchdogBoundaryDecision::Reject,
                        watchdog_status: Some(SubagentWatchdogStatus::Blocked),
                        reason: Some(reason.to_owned()),
                        blockers: tracker.last_verdict().map(format_watchdog_blocker_lines).unwrap_or_default(),
                    };
                }
                if tracker.last_status() == Some(SubagentWatchdogStatus::Unavailable)
                    && self.config.fail_closed_on_error
                {
                    return SubagentWatchdogBoundaryOutcome {
                        decision: WatchdogBoundaryDecision::Reject,
                        watchdog_status: Some(SubagentWatchdogStatus::Unavailable),
                        reason: Some(
                            "Subagent watchdog remained unavailable (fail-closed) and rejected acceptance.".to_owned(),
                        ),
                        blockers: Vec::new(),
                    };
                }
                return SubagentWatchdogBoundaryOutcome {
                    decision: WatchdogBoundaryDecision::Skip,
                    watchdog_status: tracker.last_status(),
                    reason: None,
                    blockers: Vec::new(),
                };
            }
        }

        let mut recent = vec![summary];
        if let Some(stat) = worktree_summary.and_then(|w| w.stat_line.as_deref()) {
            recent.push(format!("Worktree diff stat: {stat}"));
        }
        let guidance = self.load_approved_guidance.as_ref().and_then(|f| f(&self.workspace_root));
        let outcome = (self.invoke)(
            SubagentWatchdogCadence::Boundary,
            merged,
            lsp_blockers,
            recent,
            Vec::new(),
            guidance,
            signal,
        )
        .await;

        let mut tracker = self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match outcome {
            SubagentWatchdogCallOutcome::Unavailable { reason } => {
                tracker.record_unavailable();
                if self.config.fail_closed_on_error {
                    SubagentWatchdogBoundaryOutcome {
                        decision: WatchdogBoundaryDecision::Reject,
                        watchdog_status: Some(SubagentWatchdogStatus::Unavailable),
                        reason: Some(format!("Subagent watchdog unavailable (fail-closed): {reason}")),
                        blockers: Vec::new(),
                    }
                } else {
                    SubagentWatchdogBoundaryOutcome {
                        decision: WatchdogBoundaryDecision::Unavailable,
                        watchdog_status: Some(SubagentWatchdogStatus::Unavailable),
                        reason: Some(format!("Subagent watchdog unavailable: {reason}")),
                        blockers: Vec::new(),
                    }
                }
            }
            SubagentWatchdogCallOutcome::Ok { verdict } => {
                let blockers = format_watchdog_blocker_lines(&verdict);
                let decision = tracker.record_verdict(&signature, verdict);
                match decision.action {
                    WatchdogTrackerAction::HaltStalemate | WatchdogTrackerAction::Steer => {
                        SubagentWatchdogBoundaryOutcome {
                            decision: WatchdogBoundaryDecision::Reject,
                            watchdog_status: Some(SubagentWatchdogStatus::Blocked),
                            reason: Some(if decision.action == WatchdogTrackerAction::HaltStalemate {
                                "Subagent watchdog reached 2 consecutive blockers and rejected acceptance.".to_owned()
                            } else {
                                "Subagent watchdog flagged blocking issues at completion.".to_owned()
                            }),
                            blockers,
                        }
                    }
                    WatchdogTrackerAction::Warn => SubagentWatchdogBoundaryOutcome {
                        decision: WatchdogBoundaryDecision::Concern,
                        watchdog_status: Some(SubagentWatchdogStatus::Concern),
                        reason: blockers.first().cloned(),
                        blockers: Vec::new(),
                    },
                    WatchdogTrackerAction::Pass => SubagentWatchdogBoundaryOutcome {
                        decision: WatchdogBoundaryDecision::Pass,
                        watchdog_status: Some(SubagentWatchdogStatus::Passed),
                        reason: None,
                        blockers: Vec::new(),
                    },
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptanceGateEvaluation {
    pub accepted: bool,
    pub watchdog_status: Option<SubagentWatchdogStatus>,
    pub blockers: Vec<String>,
    pub reason: Option<String>,
}

/// Evaluate acceptance gate combining LSP blockers and boundary Watchdog review.
/// Boundary Watchdog runs whenever `controller.enabled` even if deterministic acceptance gates are toggled off.
pub async fn evaluate_subagent_acceptance_gate(
    acceptance_gates_enabled: bool,
    lsp_blockers: Vec<String>,
    changed_files: Vec<String>,
    summary: String,
    worktree_summary: Option<&SubagentWorktreeSummary>,
    controller: Option<&SubagentWatchdogController>,
    signal: Option<CancellationToken>,
) -> AcceptanceGateEvaluation {
    let mut blockers = if acceptance_gates_enabled { lsp_blockers.clone() } else { Vec::new() };
    let mut watchdog_status = None;
    let mut reason = None;

    if let Some(ctrl) = controller
        && ctrl.enabled
    {
        let boundary = ctrl.review_boundary(changed_files, lsp_blockers, summary, worktree_summary, signal).await;
        watchdog_status = boundary.watchdog_status;
        if boundary.decision == WatchdogBoundaryDecision::Reject {
            reason = boundary.reason;
            blockers.extend(boundary.blockers);
            return AcceptanceGateEvaluation { accepted: false, watchdog_status, blockers, reason };
        }
        if reason.is_none() {
            reason = boundary.reason;
        }
    }

    AcceptanceGateEvaluation { accepted: blockers.is_empty(), watchdog_status, blockers, reason }
}

/// `controller.boundaryRunner`: the per-run controller is the acceptance gate's boundary
/// watchdog (`aiden_subagents::acceptance::evaluate_subagent_acceptance_gate_v2`).
impl aiden_subagents::acceptance::SubagentAcceptanceWatchdogRunner for SubagentWatchdogController {
    fn review_boundary<'a>(
        &'a self,
        input: aiden_subagents::acceptance::SubagentAcceptanceWatchdogBoundaryInput,
    ) -> aiden_subagents::acceptance::BoxFuture<
        'a,
        Result<aiden_subagents::acceptance::SubagentAcceptanceWatchdogOutcome, String>,
    > {
        use aiden_subagents::acceptance::{SubagentAcceptanceWatchdogDecision as D, SubagentAcceptanceWatchdogOutcome};
        use aiden_subagents::wire::SubagentWatchdogStatus as W;
        Box::pin(async move {
            let out = SubagentWatchdogController::review_boundary(
                self,
                input.changed_files,
                input.lsp_blockers,
                input.summary,
                input.worktree_summary.as_ref(),
                input.signal,
            )
            .await;
            Ok(SubagentAcceptanceWatchdogOutcome {
                decision: match out.decision {
                    WatchdogBoundaryDecision::Skip => D::Skip,
                    WatchdogBoundaryDecision::Pass => D::Pass,
                    WatchdogBoundaryDecision::Concern => D::Concern,
                    WatchdogBoundaryDecision::Unavailable => D::Unavailable,
                    WatchdogBoundaryDecision::Reject => D::Reject,
                },
                watchdog_status: out.watchdog_status.map(|s| match s {
                    SubagentWatchdogStatus::Passed => W::Passed,
                    SubagentWatchdogStatus::Concern => W::Concern,
                    SubagentWatchdogStatus::Blocked => W::Blocked,
                    SubagentWatchdogStatus::Unavailable => W::Unavailable,
                }),
                reason: out.reason,
                blockers: out.blockers,
            })
        })
    }
}

fn wire_watchdog_status(status: SubagentWatchdogStatus) -> aiden_subagents::wire::SubagentWatchdogStatus {
    use aiden_subagents::wire::SubagentWatchdogStatus as W;
    match status {
        SubagentWatchdogStatus::Passed => W::Passed,
        SubagentWatchdogStatus::Concern => W::Concern,
        SubagentWatchdogStatus::Blocked => W::Blocked,
        SubagentWatchdogStatus::Unavailable => W::Unavailable,
    }
}

/// `controller.childHook`: the child runner's mid-run checks share this controller's tracker
/// with the boundary review.
impl aiden_subagents::acceptance::SubagentChildWatchdogHook for SubagentWatchdogController {
    fn mid_run_cadence(&self) -> bool {
        self.config.cadence == SubagentWatchdogCadence::MidRun
    }

    fn mid_run_every_tool_calls(&self) -> u32 {
        self.config.mid_run_every_tool_calls
    }

    fn note_committed_mutation(&self, count: u32) {
        SubagentWatchdogController::note_committed_mutation(self, count);
    }

    fn review_mid_run<'a>(
        &'a self,
        input: aiden_subagents::acceptance::SubagentChildWatchdogMidRunInput,
    ) -> aiden_subagents::acceptance::BoxFuture<'a, aiden_subagents::acceptance::SubagentChildWatchdogMidRunOutcome>
    {
        use aiden_subagents::acceptance::{SubagentChildWatchdogAction as A, SubagentChildWatchdogMidRunOutcome};
        Box::pin(async move {
            let events = input
                .recent_tool_events
                .into_iter()
                .map(|(tool_name, arguments)| SubagentWatchdogToolEventSummary {
                    tool_name,
                    arguments: Some(arguments.into()),
                })
                .collect();
            let out = SubagentWatchdogController::review_mid_run(
                self,
                input.changed_files,
                input.recent_work,
                events,
                input.committed_mutating_tool_calls,
                input.signal,
            )
            .await;
            SubagentChildWatchdogMidRunOutcome {
                action: match out.action {
                    WatchdogMidRunAction::Skip => A::Skip,
                    WatchdogMidRunAction::Pass => A::Pass,
                    WatchdogMidRunAction::Warn => A::Warn,
                    WatchdogMidRunAction::Steer => A::Steer,
                    WatchdogMidRunAction::HaltStalemate => A::HaltStalemate,
                    WatchdogMidRunAction::UnavailableFail => A::UnavailableFail,
                },
                watchdog_status: out.watchdog_status.map(wire_watchdog_status),
                steer_guidance: out.steer_guidance,
                warning: out.warning,
                blockers: out.blockers,
            }
        })
    }

    fn last_status(&self) -> Option<aiden_subagents::wire::SubagentWatchdogStatus> {
        SubagentWatchdogController::last_status(self).map(wire_watchdog_status)
    }
}

/// TS `createSubagentWatchdogController(...)` as the supervisor holds it: `childHook` and
/// `boundaryRunner` only while the watchdog is active, plus the controller for detach handover.
pub fn supervisor_watchdog_controller(
    controller: Arc<SubagentWatchdogController>,
) -> aiden_subagents::acceptance::SupervisorWatchdogController {
    let active = controller.enabled;
    aiden_subagents::acceptance::SupervisorWatchdogController {
        child_hook: active
            .then(|| Arc::clone(&controller) as Arc<dyn aiden_subagents::acceptance::SubagentChildWatchdogHook>),
        boundary_runner: active
            .then(|| Arc::clone(&controller) as Arc<dyn aiden_subagents::acceptance::SubagentAcceptanceWatchdogRunner>),
        controller: controller as Arc<dyn std::any::Any + Send + Sync>,
    }
}
