//! The access a workspace's chats run with.

use aiden_approvals::approval_mode::{effective_approval_mode, workspace_approval_policy};
use aiden_approvals::run_approval::{ApprovalCeiling, LegacyAccess, legacy_access_of, with_approval_ceiling};
use aiden_json::Value;

/// The access `workspace`'s chats run with now (`legacyAccessOf(generationApprovalPolicy(…))`): full
/// only under Never ask with shell and files allowed, whatever its stored `permission` says.
pub(crate) fn workspace_access(
    workspace: &Value,
    settings_doc: Option<&Value>,
    ceiling: Option<&ApprovalCeiling>,
) -> &'static str {
    let mode = effective_approval_mode(settings_doc.and_then(|doc| doc.get("settings")), true);
    match legacy_access_of(&with_approval_ceiling(workspace_approval_policy(Some(workspace), mode), ceiling)) {
        LegacyAccess::Full => "full",
        LegacyAccess::Ask => "ask",
        LegacyAccess::None => "none",
    }
}
