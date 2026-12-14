//! Once-per-chat Computer Use access gate (`main/services/computer-use/access-gate.ts`).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::coordinator::ApprovalOutcome;
use aiden_approvals::gate::{GateAccess, GateAction, GateContext, GateDecision, GateSurface, plan_action_gate};
use aiden_chats::ChatStore;
use aiden_json::Value;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use async_trait::async_trait;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::contract::COMPUTER_USE_TOOL_NAME;

/// Approval summary shown on the once-per-chat access card.
pub const COMPUTER_USE_ACCESS_SUMMARY: &str = "Use your computer in this chat. Screenshots and accessibility text go to the selected model, and Aiden can click and type in your apps.";
/// Block reason when the user declines Computer Use in this chat.
pub const COMPUTER_USE_DECLINED_REASON: &str =
    "The user declined Computer Use in this chat. Do not retry it unless the user asks again.";
/// Block reason when macOS permissions are missing.
pub const COMPUTER_USE_SETUP_REASON: &str =
    "Finish Computer Use setup on your Mac (Accessibility and Screen Recording), then ask again.";
/// Block reason while stored grants are being cleared.
pub const COMPUTER_USE_RESETTING_REASON: &str = "Computer Use permissions are being reset. Ask again in a moment.";
/// Block reason when grants keep changing underneath a decision.
pub const COMPUTER_USE_ACCESS_CHANGED_REASON: &str =
    "Computer Use access kept changing while this request was checked. Ask again.";

const MAX_DECIDE_ATTEMPTS: usize = 3;

static GRANT_REVISION: AtomicU64 = AtomicU64::new(0);
static RESETS_IN_PROGRESS: AtomicUsize = AtomicUsize::new(0);

/// Advances the global grant revision so running streams re-read their grants on the next call.
pub fn revoke_computer_use_grants() {
    GRANT_REVISION.fetch_add(1, Ordering::SeqCst);
}

/// `clearAllComputerUseAllowed`: clears every chat's `computerUseAllowed` flag in `store` and
/// returns how many chats held one. A chat that fails and no longer loads (removed while this runs,
/// or listed before its payload exists) is skipped; any other failure is returned.
pub fn clear_all_computer_use_allowed(store: &ChatStore) -> Result<usize, String> {
    let entries = store.list(None).map_err(|e| e.to_string())?;
    let mut cleared = 0usize;
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let attempt = store.get(id).and_then(|chat| match chat {
            Some(chat) if chat.contains_key("computerUseAllowed") => {
                store.set_computer_use_allowed(id, false).map(|_| true)
            }
            _ => Ok(false),
        });
        match attempt {
            Ok(true) => cleared += 1,
            Ok(false) => {}
            Err(err) => {
                if store.get(id).ok().flatten().is_some() {
                    return Err(err.to_string());
                }
            }
        }
    }
    Ok(cleared)
}

/// Dependencies for [`reset_computer_use_grants`].
#[async_trait]
pub trait ComputerUseGrantResetDependencies: Send + Sync {
    /// Cancels streams already using Computer Use.
    fn cancel_activated_streams(&self);
    /// Clears the global Always Allow setting.
    async fn clear_always_allow(&self) -> Result<(), String>;
    /// Clears every chat's grant and returns how many chats held one.
    async fn clear_chat_grants(&self) -> Result<usize, String>;
}

/// `resetComputerUseGrants`: clears Always Allow and every chat's grant while fencing live streams.
pub async fn reset_computer_use_grants(deps: &dyn ComputerUseGrantResetDependencies) -> Result<usize, String> {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            RESETS_IN_PROGRESS.fetch_sub(1, Ordering::SeqCst);
            revoke_computer_use_grants();
        }
    }
    RESETS_IN_PROGRESS.fetch_add(1, Ordering::SeqCst);
    let _guard = ResetGuard;
    revoke_computer_use_grants();
    deps.cancel_activated_streams();
    deps.clear_always_allow().await?;
    deps.clear_chat_grants().await
}

/// Minimal readiness slice consumed by [`ComputerUseAccessGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGateStatus {
    /// Ready for tool calls.
    pub ready: bool,
    /// Available on this Mac/build.
    pub available: bool,
    /// Detail message.
    pub detail: String,
}

/// Result of raising the once-per-chat access card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPromptOutcome {
    /// Approval outcome.
    pub outcome: ApprovalOutcome,
    /// Optional chosen scope (`Chat`, `Always`, `Once`).
    pub scope: Option<ToolApprovalScope>,
}

/// Decision returned by [`ComputerUseAccessGate::authorize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerUseAccessDecision {
    /// Access granted.
    Allowed,
    /// Access refused with model-facing reason.
    Refused {
        /// Reason text.
        reason: String,
    },
}

impl ComputerUseAccessDecision {
    /// Returns true if allowed.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    /// Returns refusal reason if refused.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Allowed => None,
            Self::Refused { reason } => Some(reason.as_str()),
        }
    }
}

/// Dependencies for [`ComputerUseAccessGate`].
#[async_trait]
pub trait ComputerUseAccessGateDependencies: Send + Sync {
    /// Returns true if Always Allow is on or this chat holds a grant.
    async fn read_grant(&self) -> Result<bool, String>;
    /// Queries readiness status.
    async fn status(&self, force: bool, cancel: Option<CancellationToken>) -> Result<AccessGateStatus, String>;
    /// Raises the once-per-chat access card and waits for the decision.
    async fn request_access(&self, tool_call_id: &str, cancel: Option<CancellationToken>) -> AccessPromptOutcome;
    /// Persists the per-chat grant.
    async fn grant_chat(&self) -> Result<(), String>;
    /// Persists the global Always Allow grant.
    async fn grant_always(&self) -> Result<(), String>;
    /// Sets or clears the chat's continue-after-setup marker.
    async fn set_pending_continue(&self, pending: bool) -> Result<(), String>;
    /// Returns why the stream was cancelled (`"application_shutdown"`, `"user_stop"`, etc.).
    fn cancellation_origin(&self) -> Option<String>;
    /// Logs a persistence warning without failing the decision.
    fn warn(&self, message: &str, error: &str);
}

#[derive(Default)]
struct GateMutable {
    declined: bool,
    granted_at: Option<u64>,
    established_at: Option<u64>,
    marked: bool,
}

/// Once-per-chat Computer Use access gate for one generation stream (`ComputerUseAccessGate`).
pub struct ComputerUseAccessGate {
    deps: Arc<dyn ComputerUseAccessGateDependencies>,
    state: Mutex<GateMutable>,
    /// Serializes parallel tool calls so they share one card.
    serialize: AsyncMutex<()>,
}

fn undecided_reason(outcome: ApprovalOutcome) -> &'static str {
    match outcome {
        ApprovalOutcome::Detached => {
            "Approval is unavailable while this response continues in the background. Return to the chat and retry the action."
        }
        ApprovalOutcome::Unavailable => {
            "Aiden could not present the approval request. Return to the chat and retry the action."
        }
        ApprovalOutcome::Cancelled | ApprovalOutcome::Allowed | ApprovalOutcome::Denied => {
            "The action was cancelled before approval."
        }
    }
}

impl ComputerUseAccessGate {
    /// Creates a new stream-scoped access gate.
    #[must_use]
    pub fn new(deps: Arc<dyn ComputerUseAccessGateDependencies>) -> Self {
        Self { deps, state: Mutex::new(GateMutable::default()), serialize: AsyncMutex::new(()) }
    }

    /// Authorizes one `computer_use` call in this stream.
    pub async fn authorize(
        &self,
        tool_call_id: &str,
        cancel: Option<CancellationToken>,
        mode: Option<ApprovalMode>,
    ) -> ComputerUseAccessDecision {
        let _guard = self.serialize.lock().await;
        self.decide(tool_call_id, cancel.as_ref(), mode, 1).await
    }

    fn access_gate_decision(&self, granted: bool, mode: Option<ApprovalMode>) -> GateDecision {
        let declined = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).declined;
        let mut ctx = GateContext::new(GateSurface::Workspace, GateAccess::Ask);
        ctx.mode = mode;
        let mut action = GateAction { tool_name: COMPUTER_USE_TOOL_NAME.to_owned(), ..GateAction::default() };
        action.mac = Some(true);
        action.mac_class = Some(MacGrantClass::ComputerUse);
        action.consequential = Some(true);
        action.granted = Some(granted);
        action.declined_in_run = Some(declined);
        plan_action_gate(&ctx, &action)
    }

    async fn read_status(&self, cancel: Option<&CancellationToken>, force: bool) -> Option<AccessGateStatus> {
        match self.deps.status(force, cancel.cloned()).await {
            Ok(status) => Some(status),
            Err(err) => {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return None;
                }
                Some(AccessGateStatus { ready: false, available: false, detail: err })
            }
        }
    }

    async fn set_pending(&self, pending: bool) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).marked = pending;
        if let Err(err) = self.deps.set_pending_continue(pending).await {
            let label = if pending {
                "Could not mark the chat to continue Computer Use."
            } else {
                "Could not clear the chat's Computer Use continue marker."
            };
            self.deps.warn(label, &err);
        }
    }

    async fn clear_pending(&self) {
        let marked = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).marked;
        if marked {
            self.set_pending(false).await;
        }
    }

    async fn decide(
        &self,
        tool_call_id: &str,
        cancel: Option<&CancellationToken>,
        mode: Option<ApprovalMode>,
        mut attempt: usize,
    ) -> ComputerUseAccessDecision {
        loop {
            if matches!(self.access_gate_decision(false, None), GateDecision::Block { .. }) {
                return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() };
            }
            if RESETS_IN_PROGRESS.load(Ordering::SeqCst) > 0 {
                return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_RESETTING_REASON.to_owned() };
            }
            let revision = GRANT_REVISION.load(Ordering::SeqCst);
            if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).established_at == Some(revision) {
                return ComputerUseAccessDecision::Allowed;
            }
            let Some(status) = self.read_status(cancel, false).await else {
                return ComputerUseAccessDecision::Refused {
                    reason: undecided_reason(ApprovalOutcome::Cancelled).to_owned(),
                };
            };
            if !status.ready && !status.available {
                return ComputerUseAccessDecision::Refused { reason: status.detail };
            }
            let need_read = {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.granted_at != Some(revision)
            };
            if need_read {
                self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).granted_at = None;
                match self.deps.read_grant().await {
                    Ok(true) => {
                        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).granted_at =
                            Some(revision);
                    }
                    Ok(false) => {}
                    Err(err) => self.deps.warn("Could not read the Computer Use grant; asking instead.", &err),
                }
            }
            if revision != GRANT_REVISION.load(Ordering::SeqCst) {
                if attempt < MAX_DECIDE_ATTEMPTS {
                    attempt += 1;
                    continue;
                }
                return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_ACCESS_CHANGED_REASON.to_owned() };
            }
            let granted =
                self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).granted_at == Some(revision);
            if matches!(self.access_gate_decision(granted, mode), GateDecision::Allow { .. }) {
                if status.ready {
                    self.clear_pending().await;
                    if revision != GRANT_REVISION.load(Ordering::SeqCst) {
                        if attempt < MAX_DECIDE_ATTEMPTS {
                            attempt += 1;
                            continue;
                        }
                        return ComputerUseAccessDecision::Refused {
                            reason: COMPUTER_USE_ACCESS_CHANGED_REASON.to_owned(),
                        };
                    }
                    if granted {
                        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).established_at =
                            Some(revision);
                    }
                    return ComputerUseAccessDecision::Allowed;
                }
                self.set_pending(true).await;
                return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() };
            }
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return ComputerUseAccessDecision::Refused {
                    reason: undecided_reason(ApprovalOutcome::Cancelled).to_owned(),
                };
            }
            if !status.ready {
                self.set_pending(true).await;
            }
            let AccessPromptOutcome { outcome, scope } = self.deps.request_access(tool_call_id, cancel.cloned()).await;
            match outcome {
                ApprovalOutcome::Allowed => {
                    if RESETS_IN_PROGRESS.load(Ordering::SeqCst) > 0 {
                        return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_RESETTING_REASON.to_owned() };
                    }
                    let answered_at = GRANT_REVISION.load(Ordering::SeqCst);
                    match scope {
                        Some(ToolApprovalScope::Always) => {
                            if let Err(err) = self.deps.grant_always().await {
                                self.deps.warn("Could not save Always allow for Computer Use.", &err);
                            }
                        }
                        Some(ToolApprovalScope::Chat) => {
                            if let Err(err) = self.deps.grant_chat().await {
                                self.deps.warn("Could not save the chat's Computer Use grant.", &err);
                            }
                        }
                        Some(ToolApprovalScope::Once) | Some(ToolApprovalScope::Workspace) | None => {}
                    }
                    self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).granted_at = Some(answered_at);
                    let current = if status.ready { Some(status) } else { self.read_status(cancel, true).await };
                    let Some(current) = current else {
                        return ComputerUseAccessDecision::Refused {
                            reason: undecided_reason(ApprovalOutcome::Cancelled).to_owned(),
                        };
                    };
                    if !current.ready {
                        return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_SETUP_REASON.to_owned() };
                    }
                    if answered_at != GRANT_REVISION.load(Ordering::SeqCst) {
                        if attempt < MAX_DECIDE_ATTEMPTS {
                            attempt += 1;
                            continue;
                        }
                        return ComputerUseAccessDecision::Refused {
                            reason: COMPUTER_USE_ACCESS_CHANGED_REASON.to_owned(),
                        };
                    }
                    self.clear_pending().await;
                    if answered_at != GRANT_REVISION.load(Ordering::SeqCst) {
                        if attempt < MAX_DECIDE_ATTEMPTS {
                            attempt += 1;
                            continue;
                        }
                        return ComputerUseAccessDecision::Refused {
                            reason: COMPUTER_USE_ACCESS_CHANGED_REASON.to_owned(),
                        };
                    }
                    self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).established_at =
                        Some(answered_at);
                    return ComputerUseAccessDecision::Allowed;
                }
                ApprovalOutcome::Denied => {
                    self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).declined = true;
                    self.clear_pending().await;
                    return ComputerUseAccessDecision::Refused { reason: COMPUTER_USE_DECLINED_REASON.to_owned() };
                }
                ApprovalOutcome::Cancelled => {
                    let marked = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).marked;
                    if marked {
                        let origin = self.deps.cancellation_origin();
                        if origin.as_deref().is_some_and(|o| o != "application_shutdown") {
                            self.set_pending(false).await;
                        }
                    }
                    return ComputerUseAccessDecision::Refused {
                        reason: undecided_reason(ApprovalOutcome::Cancelled).to_owned(),
                    };
                }
                other => {
                    return ComputerUseAccessDecision::Refused { reason: undecided_reason(other).to_owned() };
                }
            }
        }
    }
}
