//! Bot execution spending helpers, response digests, and real [`SpendingService`] integration
//! (`main/services/bot-runtime/bot-execution-spending.ts` + `bot-response-digest.ts`).

use std::borrow::Cow;

use aiden_bots::routine_models::{
    BotExecutionClaim, BotRoutineModelService, SpendingDispatchInput as BotSpendingDispatchInput,
    SpendingDispatchOwner, bot_execution_budget_owner,
};
use aiden_limits::dispatch_ledger::{
    DispatchState, SpendingDispatchInput as LimitsDispatchInput, issue_spending_unknown_acknowledgement,
};
use aiden_limits::spending_core::{ScopeKind, SpendingOwner, SpendingOwnerScope};
use aiden_limits::spending_service::{DispatchAdmission, SpendingService};
use aiden_pi_ai::types::{AssistantMessage, StopReason};
use sha2::{Digest, Sha256};

use crate::bot_execution::error_summary::{classify_bot_provider_error, has_positive_usage};

fn sha256_hex(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Stable SHA-256 digest of a provider response (`botResponseDigest`).
pub fn bot_response_digest(message: &AssistantMessage) -> String {
    let payload = serde_json::to_vec(message).unwrap_or_default();
    let hash = Sha256::digest(&payload);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// How a provider response reached Aiden, which decides whether a rejection can be free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotResponseOrigin {
    /// The direct answer to a request this dispatch just made.
    Fresh,
    /// The poll of a job the provider already accepted, or a response whose origin is not known.
    DeferredOrUnknown,
}

/// The response whose cost can be recorded, or `None` when its cost is unknown.
///
/// Pi initializes synthetic failures with zeros; that is not a provider cost report. Only a fresh
/// rejection made before the model ran (such as 401/403/400/404/429 with no streamed content or
/// usage) is certainly unbilled, and settles at $0.
pub fn bot_execution_accountable_response(
    message: &AssistantMessage,
    origin: BotResponseOrigin,
) -> Option<Cow<'_, AssistantMessage>> {
    if !matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) || has_positive_usage(message) {
        return Some(Cow::Borrowed(message));
    }
    if origin != BotResponseOrigin::Fresh || !classify_bot_provider_error(message).unbilled_pre_execution {
        return None;
    }
    if message.usage.cost.total == 0.0 {
        return Some(Cow::Borrowed(message));
    }
    let mut free = message.clone();
    free.usage.cost.total = 0.0;
    Some(Cow::Owned(free))
}

/// Spending owner attribution for an execution claim.
pub fn bot_execution_spending_owner(claim: &BotExecutionClaim) -> SpendingDispatchOwner {
    bot_execution_budget_owner(claim)
}

/// Convert a Bot [`SpendingDispatchOwner`] into a real `aiden-limits` [`SpendingOwner`].
pub fn to_limits_spending_owner(owner: &SpendingDispatchOwner) -> SpendingOwner {
    let mut primary =
        SpendingOwnerScope { kind: ScopeKind::Bot, id: owner.id.clone(), run: owner.routine_run_id.clone() };
    let mut extra = Vec::new();
    if let Some(ref root_id) = owner.root_bot_id
        && root_id != &owner.id
    {
        extra.push(SpendingOwnerScope { kind: ScopeKind::Bot, id: root_id.clone(), run: owner.routine_run_id.clone() });
        primary.run = None;
    }
    SpendingOwner { scope: primary, budget_scopes: if extra.is_empty() { None } else { Some(extra) } }
}

/// Convert a real `aiden-limits` [`SpendingOwner`] back into a Bot [`SpendingDispatchOwner`].
pub fn from_limits_spending_owner(owner: &SpendingOwner) -> SpendingDispatchOwner {
    let root_scope = owner.budget_scopes.as_ref().and_then(|scopes| scopes.first());
    let root_bot_id = root_scope.map(|s| s.id.clone());
    let routine_run_id = owner.scope.run.clone().or_else(|| root_scope.and_then(|s| s.run.clone()));
    SpendingDispatchOwner {
        kind: owner.scope.kind.as_str().to_owned(),
        id: owner.scope.id.clone(),
        root_bot_id,
        routine_run_id,
    }
}

/// Convert a Bot [`BotSpendingDispatchInput`] into a real `aiden-limits` [`LimitsDispatchInput`].
pub fn to_limits_dispatch_input(input: &BotSpendingDispatchInput) -> LimitsDispatchInput {
    LimitsDispatchInput {
        dispatch_id: input.dispatch_id.clone(),
        owner: to_limits_spending_owner(&input.owner),
        provider_id: input.provider_id.clone(),
        model_id: input.model_id.clone(),
        counts: input.counts,
    }
}

/// Convert a real `aiden-limits` [`LimitsDispatchInput`] back into a Bot [`BotSpendingDispatchInput`].
pub fn from_limits_dispatch_input(input: &LimitsDispatchInput) -> BotSpendingDispatchInput {
    BotSpendingDispatchInput {
        dispatch_id: input.dispatch_id.clone(),
        owner: from_limits_spending_owner(&input.owner),
        provider_id: input.provider_id.clone(),
        model_id: input.model_id.clone(),
        counts: input.counts,
    }
}

/// Admit a Bot provider dispatch through the real [`SpendingService`].
pub fn before_bot_spending_dispatch(
    spending: &SpendingService,
    input: &BotSpendingDispatchInput,
) -> Result<DispatchAdmission, String> {
    spending.before_dispatch(&to_limits_dispatch_input(input)).map_err(|e| e.to_string())
}

/// Record a known Bot provider cost through the real [`SpendingService`].
pub fn after_bot_spending_dispatch(
    spending: &SpendingService,
    input: &BotSpendingDispatchInput,
    cost_usd: Option<f64>,
) -> Result<(), String> {
    spending.after_dispatch(&to_limits_dispatch_input(input), cost_usd).map_err(|e| e.to_string())
}

/// Compute the deterministic unknown-cost recovery receipt for `claim` against the real
/// [`SpendingService`] and [`BotRoutineModelService`].
pub fn bot_unknown_cost_receipt(
    spending: &SpendingService,
    bot_id: &str,
    claim: &BotExecutionClaim,
    submission_id: &str,
    scope_id: &str,
    routine_models: Option<&BotRoutineModelService>,
) -> Result<Option<(String, String)>, String> {
    let owner = bot_execution_budget_owner(claim);
    let limits_owner = to_limits_spending_owner(&owner);
    let Some(pending_limits) = spending.pending_dispatch(&limits_owner).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let pending = from_limits_dispatch_input(&pending_limits);
    let mut proof_digest = String::new();
    if pending.owner.id != bot_id {
        let Some(svc) = routine_models else {
            return Err("This pending cost belongs to another active Bot.".to_owned());
        };
        let Some(retired) = svc.retired_response_reservation(claim, &pending)? else {
            return Err("This pending cost belongs to another active Bot.".to_owned());
        };
        proof_digest = retired;
    } else if pending.owner.root_bot_id != owner.root_bot_id || pending.owner.routine_run_id != owner.routine_run_id {
        let Some(svc) = routine_models else {
            return Err("This pending cost belongs to another owner or root budget.".to_owned());
        };
        let Some(owned) = svc.owned_response_reservation(claim, &pending)? else {
            return Err("This pending cost belongs to another owner or root budget.".to_owned());
        };
        proof_digest = owned;
    }
    let receipt_id = format!(
        "cost_{}",
        sha256_hex(&format!("{bot_id}:{}:{submission_id}:{scope_id}:{proof_digest}", pending.dispatch_id))
    );
    Ok(Some((pending.dispatch_id, receipt_id)))
}

/// Acknowledge an uncertain pending Bot provider cost through the real [`SpendingService`],
/// verifying ownership or retired-delegate authority via [`BotRoutineModelService`].
pub fn acknowledge_bot_unknown_cost(
    spending: &SpendingService,
    bot_id: &str,
    claim: &BotExecutionClaim,
    expected_dispatch_id: &str,
    routine_models: &BotRoutineModelService,
) -> Result<Option<String>, String> {
    let Some(receipt) = spending.dispatch_receipt(expected_dispatch_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if receipt.state != DispatchState::Pending {
        return Ok(None);
    }
    let pending = from_limits_dispatch_input(&receipt.input);
    if pending.owner.id != bot_id && routine_models.retired_response_reservation(claim, &pending)?.is_none() {
        return Err("This pending cost belongs to another active Bot.".to_owned());
    }
    let token = issue_spending_unknown_acknowledgement(expected_dispatch_id, &receipt.input.owner)
        .map_err(|e| e.to_string())?;
    spending.acknowledge_uncertain(&token).map_err(|e| e.to_string())?;
    Ok(Some(expected_dispatch_id.to_owned()))
}
