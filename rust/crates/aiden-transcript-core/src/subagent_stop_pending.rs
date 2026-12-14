//! Ports renderer/lib/subagent-stop-pending.ts and renderer/lib/subagent-feature-gate.ts (source ports; neither TS file has its own test file).
//!
//! Owner-scoped Stop bookkeeping for the Subagents surfaces, and the capability gate that hides
//! stored subagent references while the feature is disabled (without erasing them).

use std::collections::{BTreeMap, BTreeSet};

use aiden_protocol::{ChatMessage, ChatRole};

use crate::subagent_view_state::SubagentReferenceMessage;

/// `SubagentStopPendingState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentStopPendingState {
    pub owner_key: Option<String>,
    pub run_ids: Vec<String>,
    pub errors: BTreeMap<String, String>,
}

/// `EMPTY_SUBAGENT_STOP_PENDING_STATE`.
pub const EMPTY_SUBAGENT_STOP_PENDING_STATE: SubagentStopPendingState =
    SubagentStopPendingState { owner_key: None, run_ids: Vec::new(), errors: BTreeMap::new() };

/// `{ accepted, state }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopPendingOutcome {
    pub accepted: bool,
    pub state: SubagentStopPendingState,
}

/// `replaceSubagentStopPendingOwner`.
pub fn replace_subagent_stop_pending_owner(
    state: &SubagentStopPendingState,
    owner_key: Option<&str>,
) -> SubagentStopPendingState {
    if state.owner_key.as_deref() == owner_key {
        return state.clone();
    }
    SubagentStopPendingState { owner_key: owner_key.map(str::to_owned), run_ids: Vec::new(), errors: BTreeMap::new() }
}

fn omit_stop_runs(values: &BTreeMap<String, String>, run_ids: &BTreeSet<String>) -> BTreeMap<String, String> {
    values.iter().filter(|(run_id, _)| !run_ids.contains(*run_id)).map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// `beginSubagentStopPending`.
pub fn begin_subagent_stop_pending(
    state: &SubagentStopPendingState,
    owner_key: &str,
    run_id: &str,
) -> StopPendingOutcome {
    let owned = replace_subagent_stop_pending_owner(state, Some(owner_key));
    if owned.run_ids.iter().any(|r| r == run_id) {
        return StopPendingOutcome { accepted: false, state: owned };
    }
    let errors = omit_stop_runs(&owned.errors, &BTreeSet::from([run_id.to_owned()]));
    let mut run_ids = owned.run_ids;
    run_ids.push(run_id.to_owned());
    StopPendingOutcome {
        accepted: true,
        state: SubagentStopPendingState { owner_key: Some(owner_key.to_owned()), run_ids, errors },
    }
}

/// `clearSubagentStopPending`.
pub fn clear_subagent_stop_pending(
    state: &SubagentStopPendingState,
    owner_key: &str,
    run_ids: &BTreeSet<String>,
) -> SubagentStopPendingState {
    if state.owner_key.as_deref() != Some(owner_key) || run_ids.is_empty() {
        return state.clone();
    }
    SubagentStopPendingState {
        owner_key: Some(owner_key.to_owned()),
        run_ids: state.run_ids.iter().filter(|r| !run_ids.contains(*r)).cloned().collect(),
        errors: omit_stop_runs(&state.errors, run_ids),
    }
}

/// `failSubagentStopPending`: settles a rejected Stop request only while that exact owner/run is
/// pending. An authoritative terminal snapshot clears pending first, so a late rejection becomes a
/// deterministic no-op instead of replacing the terminal outcome.
pub fn fail_subagent_stop_pending(
    state: &SubagentStopPendingState,
    owner_key: &str,
    run_id: &str,
    message: &str,
) -> StopPendingOutcome {
    if state.owner_key.as_deref() != Some(owner_key) || !state.run_ids.iter().any(|r| r == run_id) {
        return StopPendingOutcome { accepted: false, state: state.clone() };
    }
    let mut errors = state.errors.clone();
    errors.insert(run_id.to_owned(), message.to_owned());
    StopPendingOutcome {
        accepted: true,
        state: SubagentStopPendingState {
            owner_key: Some(owner_key.to_owned()),
            run_ids: state.run_ids.iter().filter(|r| *r != run_id).cloned().collect(),
            errors,
        },
    }
}

/// `visibleSubagentReferences` (`subagent-feature-gate.ts`): assistant messages that carry a
/// `subagents` reference, or nothing while the capability is off. Stored messages are untouched.
pub fn visible_subagent_references(messages: &[ChatMessage], subagents_enabled: bool) -> Vec<SubagentReferenceMessage> {
    if !subagents_enabled {
        return Vec::new();
    }
    messages
        .iter()
        .filter(|m| m.role == ChatRole::Assistant && m.extra.get("subagents").is_some_and(|v| !v.is_null()))
        .map(SubagentReferenceMessage::from_chat_message)
        .collect()
}
