//! Ports main/services/approval-gate/run-approval.ts
//!
//! A workspace run's approval policy under the global mode, and the legacy
//! access every part of a run that predates modes still reads.

use std::collections::BTreeSet;

use aiden_json::Value;

use crate::approval_mode::{
    ApprovalMode, MacGrantClass, WorkspaceApprovalChange, WorkspaceApprovalPolicy, effective_approval_mode,
    mac_grants_value, workspace_approval_patch, workspace_approval_policy,
};

/// The legacy access a run's older parts read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyAccess {
    /// Full.
    Full,
    /// Ask.
    Ask,
    /// Chat only.
    None,
}

/// `runJudgeAvailable`: an ACP agent's run, or one answering a tainted lead, has no judge.
pub fn run_judge_available(harness_provider: bool, lead_request_trusted: bool) -> bool {
    !harness_provider && lead_request_trusted
}

/// `legacyAccessOf`.
pub fn legacy_access_of(policy: &WorkspaceApprovalPolicy) -> LegacyAccess {
    if policy.chat_only {
        return LegacyAccess::None;
    }
    let full = policy.mode == ApprovalMode::Never
        && policy.mac_grants.contains(&MacGrantClass::Shell)
        && policy.mac_grants.contains(&MacGrantClass::Files);
    if full { LegacyAccess::Full } else { LegacyAccess::Ask }
}

/// `ApprovalCeiling`: the most a lead chat lets a chat it started do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCeiling {
    /// Mode.
    pub mode: ApprovalMode,
    /// Mac grants, in the lead's order.
    pub mac_grants: Vec<MacGrantClass>,
    /// Chat only.
    pub chat_only: bool,
}

fn mode_strictness(mode: ApprovalMode) -> u8 {
    match mode {
        ApprovalMode::Ask => 0,
        ApprovalMode::Auto => 1,
        ApprovalMode::Never => 2,
    }
}

fn stricter(a: ApprovalMode, b: ApprovalMode) -> ApprovalMode {
    if mode_strictness(a) < mode_strictness(b) { a } else { b }
}

/// `approvalCeilingOf`.
pub fn approval_ceiling_of(policy: &WorkspaceApprovalPolicy) -> ApprovalCeiling {
    ApprovalCeiling {
        mode: policy.mode,
        mac_grants: policy.mac_grants.iter().copied().collect(),
        chat_only: policy.chat_only,
    }
}

/// `narrowApprovalCeiling`.
pub fn narrow_approval_ceiling(ceiling: &ApprovalCeiling, other: Option<&ApprovalCeiling>) -> ApprovalCeiling {
    let Some(other) = other else { return ceiling.clone() };
    ApprovalCeiling {
        mode: stricter(other.mode, ceiling.mode),
        mac_grants: ceiling.mac_grants.iter().copied().filter(|g| other.mac_grants.contains(g)).collect(),
        chat_only: ceiling.chat_only || other.chat_only,
    }
}

/// `withApprovalCeiling`.
pub fn with_approval_ceiling(
    policy: WorkspaceApprovalPolicy,
    ceiling: Option<&ApprovalCeiling>,
) -> WorkspaceApprovalPolicy {
    let Some(ceiling) = ceiling else { return policy };
    let mode = stricter(ceiling.mode, policy.mode);
    let mac_grants: BTreeSet<MacGrantClass> =
        policy.mac_grants.iter().copied().filter(|g| ceiling.mac_grants.contains(g)).collect();
    let chat_only = policy.chat_only || ceiling.chat_only;
    let legacy_full = policy.legacy_full
        && mode == ApprovalMode::Never
        && mac_grants.contains(&MacGrantClass::Shell)
        && mac_grants.contains(&MacGrantClass::Files)
        && !chat_only;
    WorkspaceApprovalPolicy { mode, mac_grants, chat_only, legacy_full, ..policy }
}

/// `RunApprovalPorts`: settings and workspaces, read fresh.
pub trait RunApprovalPorts {
    /// Settings holding `approvalMode`.
    fn get_settings(&self) -> Value;
    /// A workspace record.
    fn get_workspace(&self, id: &str) -> Option<Value>;
}

/// `currentWorkspaceApproval`: the policy now, with a started chat's ceiling applied again.
pub fn current_workspace_approval(
    ports: &dyn RunApprovalPorts,
    workspace_id: &str,
    ceiling: Option<&ApprovalCeiling>,
) -> Option<WorkspaceApprovalPolicy> {
    let settings = ports.get_settings();
    let workspace = ports.get_workspace(workspace_id)?;
    let global = effective_approval_mode(Some(&settings), true);
    Some(with_approval_ceiling(workspace_approval_policy(Some(&workspace), global), ceiling))
}

/// `workspaceWithMacGrant`: the workspace after "Allow in this workspace" on a Mac card.
pub fn workspace_with_mac_grant(workspace: &Value, grant: MacGrantClass) -> Value {
    let patch =
        workspace_approval_patch(workspace, WorkspaceApprovalChange { grant_mac: Some(grant), ..Default::default() });
    let mut next = workspace.as_object().cloned().unwrap_or_default();
    if let Some(permission) = patch.permission {
        next.insert("permission", Value::from(permission));
    }
    match patch.approval_mode {
        Some(mode) => {
            next.insert("approvalMode", Value::from(mode.as_str()));
        }
        None => {
            next.remove("approvalMode");
        }
    }
    match &patch.mac_grants {
        Some(grants) => {
            next.insert("macGrants", mac_grants_value(grants));
        }
        None => {
            next.remove("macGrants");
        }
    }
    Value::Object(next)
}

/// The chat turn's Assistant mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantTurnMode {
    /// `assistant`.
    Assistant,
    /// `assistant-unattended`.
    AssistantUnattended,
    /// `assistant-automation`.
    AssistantAutomation,
}

/// `GenerationApprovalInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationApprovalInput {
    /// The run's workspace.
    pub workspace: Option<Value>,
    /// The run speaks for a Bot.
    pub bot_bound: bool,
    /// The chat turn's Assistant mode.
    pub mode: Option<AssistantTurnMode>,
    /// An access a main-owned caller set for the run.
    pub permission: Option<String>,
    /// A started chat's ceiling.
    pub ceiling: Option<ApprovalCeiling>,
}

/// `generationApprovalPolicy`: the policy a generation runs under, or `None`
/// when it keeps its legacy access. Settings are read only when the mode applies.
pub fn generation_approval_policy(
    input: &GenerationApprovalInput,
    get_settings: impl FnOnce() -> Value,
) -> Option<WorkspaceApprovalPolicy> {
    let workspace = input.workspace.as_ref()?;
    if input.bot_bound || input.mode.is_some() || input.permission.is_some() {
        return None;
    }
    let settings = get_settings();
    let global = effective_approval_mode(Some(&settings), true);
    Some(with_approval_ceiling(workspace_approval_policy(Some(workspace), global), input.ceiling.as_ref()))
}
