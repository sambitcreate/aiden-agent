//! `prepareHybridBackgroundRunGrants` from `subagent-hybrid-approvals.ts`: the owner-locked D3
//! Hybrid upfront run grants for a background run.
//!
//! - Under `Full`: in-memory pre-granted per-lane [`SubagentRunGrantV2`]s bound to the
//!   authority digest, with zero prompts.
//! - Under `Ask`: one upfront card per lane (write, then shell) before detaching. Denying a lane
//!   leaves that lane terminally denied; it never falls back to `Full` or borrows the other lane.
//! - Under `None` (read-only): grants nothing and never prompts.

use std::sync::Arc;

use aiden_approvals::gate::GateAccess;
use aiden_approvals::subagent_run_grant::SubagentRunGrantV2;
use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::wire::SubagentExecutionModeV2;
use tokio_util::sync::CancellationToken;

use crate::file_mutation::workspace_write::{
    ClockFn, RequestApprovalFn, SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT,
    SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT, SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT,
    SubagentRunGrantApprovalDetails, WorkspacePermission, WorkspaceRecord, WorkspaceWriteApprovalDescriptor,
    WorkspaceWriteApprovalDetails, approval_display_label,
};

/// `PrepareHybridBackgroundRunGrantsInput`.
pub struct PrepareHybridBackgroundRunGrantsInput {
    pub authority: SubagentAuthorityV2,
    pub effective_permission: WorkspacePermission,
    pub workspace: WorkspaceRecord,
    pub child_label: String,
    pub request_approval: Option<RequestApprovalFn>,
    /// Cancels only the pre-launch approval prompt, never an approved grant.
    pub run_signal: Option<CancellationToken>,
    pub now: Option<ClockFn>,
}

/// `HybridBackgroundRunGrants`.
pub struct HybridBackgroundRunGrants {
    pub write_run_grant: Option<Arc<SubagentRunGrantV2>>,
    pub shell_run_grant: Option<Arc<SubagentRunGrantV2>>,
    pub write_granted: bool,
    pub shell_granted: bool,
}

impl HybridBackgroundRunGrants {
    /// `revokeAll()`.
    pub fn revoke_all(&self) {
        if let Some(grant) = self.write_run_grant.as_ref() {
            grant.revoke();
        }
        if let Some(grant) = self.shell_run_grant.as_ref() {
            grant.revoke();
        }
    }
}

fn assert_background_grant_authority(authority: &SubagentAuthorityV2) -> Result<(), String> {
    if authority.execution != SubagentExecutionModeV2::Background
        || authority.depth != 1
        || authority.parent_run_id.is_some()
        || authority.capabilities.delegation
    {
        return Err("Hybrid background run grants require a depth-1 non-delegating background authority.".to_owned());
    }
    Ok(())
}

/// `buildRunGrantDetails(lane, authority, workspace, childLabel)`.
fn build_run_grant_details(
    lane: &str,
    authority: &SubagentAuthorityV2,
    workspace: &WorkspaceRecord,
    child_label: &str,
) -> SubagentRunGrantApprovalDetails {
    let worktree = workspace.managed_worktree.as_ref();
    SubagentRunGrantApprovalDetails {
        kind: "subagent-run-grant".to_owned(),
        lane: lane.to_owned(),
        run_id: authority.run_id.clone(),
        child_label: approval_display_label(child_label, SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT, "Subagent"),
        workspace_label: approval_display_label(
            &workspace.name,
            SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT,
            "Workspace",
        ),
        worktree_label: worktree.map(|wt| {
            approval_display_label(&wt.branch, SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT, "Managed worktree")
        }),
        is_managed_worktree: worktree.is_some(),
        workspace_revision_prefix: authority.workspace_revision.chars().take(12).collect(),
        full_host_access: lane == "shell",
        no_rollback: lane == "shell",
    }
}

fn new_grant(authority: &SubagentAuthorityV2, permission: GateAccess, now: Option<&ClockFn>) -> SubagentRunGrantV2 {
    // Bound to the background authority's own lifetime (expiry + explicit `revokeAll`), never
    // the parent turn's foreground signal.
    match now {
        Some(now) => SubagentRunGrantV2::with_clock(authority, permission, None, Arc::clone(now)),
        None => SubagentRunGrantV2::new(authority, permission, None),
    }
}

/// Requests one lane's upfront card under `Ask` (`writeRunGrant.ensure(authority, "ask", ...)`).
async fn ask_lane(
    input: &PrepareHybridBackgroundRunGrantsInput,
    grant: &SubagentRunGrantV2,
    lane: &str,
    tool_name: &str,
    summary: String,
) -> bool {
    let Some(request) = input.request_approval.as_ref() else {
        return false;
    };
    if input.run_signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return false;
    }
    let details = build_run_grant_details(lane, &input.authority, &input.workspace, &input.child_label);
    let descriptor = WorkspaceWriteApprovalDescriptor {
        stream_id: input.authority.generation_id.clone(),
        tool_call_id: format!("grant-{lane}-{}", input.authority.run_id),
        tool_name: tool_name.to_owned(),
        summary,
        details: WorkspaceWriteApprovalDetails::RunGrant(details),
    };
    let signal = input.run_signal.clone().unwrap_or_default();
    let owner = input.authority.owner_document_id.clone();
    grant.ensure(&input.authority, GateAccess::Ask, || request(descriptor, signal, owner)).await
}

/// `prepareHybridBackgroundRunGrants(input)`.
pub async fn prepare_hybrid_background_run_grants(
    input: PrepareHybridBackgroundRunGrantsInput,
) -> Result<HybridBackgroundRunGrants, String> {
    assert_background_grant_authority(&input.authority)?;
    let permission = match input.effective_permission {
        WorkspacePermission::Read => {
            return Ok(HybridBackgroundRunGrants {
                write_run_grant: None,
                shell_run_grant: None,
                write_granted: false,
                shell_granted: false,
            });
        }
        WorkspacePermission::Ask => GateAccess::Ask,
        WorkspacePermission::Full => GateAccess::Full,
    };

    let mut write_run_grant = None;
    let mut write_granted = false;
    if input.authority.capabilities.workspace_write {
        let grant = new_grant(&input.authority, permission, input.now.as_ref());
        write_granted = if permission == GateAccess::Full {
            grant.valid(&input.authority, GateAccess::Full)
        } else {
            ask_lane(
                &input,
                &grant,
                "write",
                "write_file",
                format!("Allow background writes for {}", input.child_label),
            )
            .await
        };
        write_run_grant = Some(Arc::new(grant));
    }

    let mut shell_run_grant = None;
    let mut shell_granted = false;
    if input.authority.capabilities.shell {
        let grant = new_grant(&input.authority, permission, input.now.as_ref());
        shell_granted = if permission == GateAccess::Full {
            grant.valid(&input.authority, GateAccess::Full)
        } else {
            ask_lane(
                &input,
                &grant,
                "shell",
                "run_command",
                format!("Allow background shell commands for {}", input.child_label),
            )
            .await
        };
        shell_run_grant = Some(Arc::new(grant));
    }

    Ok(HybridBackgroundRunGrants { write_run_grant, shell_run_grant, write_granted, shell_granted })
}
