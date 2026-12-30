//! The repeat-approval nudge (`renderer/lib/switch-to-auto.ts`): a person who keeps allowing the
//! same kind of action in a workspace that follows Ask is offered Auto on the card. An upgrade
//! never moves anyone to Auto, so this is where they learn of it.

use std::collections::HashMap;

use aiden_approvals::approval_mode::{ApprovalMode, effective_approval_mode, workspace_approval_policy};
use aiden_json::Value;

use crate::PendingApproval;

/// Allows of one kind of action in one workspace before its card offers Auto.
pub const WORKSPACE_REPEAT_THRESHOLD: u32 = 3;
/// The suggestion line beside the button.
pub const SWITCH_TO_AUTO_TEXT: &str = "Or let a model approve routine actions like this.";
/// The button.
pub const SWITCH_TO_AUTO_ACTION: &str = "Switch to Auto";
/// The toast once the mode is saved: switching answers nothing.
pub const SWITCHED_TO_AUTO: &str = "Auto is on. This card still needs your answer; from now on a model checks routine actions like it. Change it in Settings → Approvals & Automation → Approvals.";
/// The toast when the mode could not be saved.
pub const SWITCH_TO_AUTO_FAILED: &str = "Couldn’t switch to Auto.";

/// Allows counted per workspace and tool for this app session only: nothing is saved, so a
/// restart starts over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceAllows(HashMap<(String, String), u32>);

impl WorkspaceAllows {
    /// `noteWorkspaceAllow`.
    pub fn note(&mut self, workspace_id: &str, tool_name: &str) {
        let count = self.0.entry((workspace_id.to_owned(), tool_name.to_owned())).or_default();
        *count = count.saturating_add(1);
    }

    /// `workspaceAllowCount`.
    pub fn count(&self, workspace_id: &str, tool_name: &str) -> u32 {
        self.0.get(&(workspace_id.to_owned(), tool_name.to_owned())).copied().unwrap_or(0)
    }
}

/// What decides whether a card offers Auto.
#[derive(Debug, Clone, Copy)]
pub struct RepeatNudgeContext<'a> {
    /// The saved settings (`approvalMode`, `approvalModeOrigin`).
    pub settings: &'a Value,
    /// A listed provider could judge: usable, and not one that only runs inside an agent
    /// runtime (ACP).
    pub usable_judge: bool,
    /// The asking chat's workspace id and record.
    pub workspace_id: &'a str,
    /// The workspace's record (`permission`, `approvalMode`).
    pub workspace: &'a Value,
}

/// `useWorkspaceRepeatNudge`: how many times the person has allowed this, once the card should
/// say so and offer Auto. `None` when this computer isn't in Ask, no model could judge, the
/// workspace keeps its own mode or is Chat only, or Auto would ask about this call too.
pub fn workspace_repeat_nudge(
    allows: &WorkspaceAllows,
    pending: &PendingApproval,
    context: &RepeatNudgeContext<'_>,
) -> Option<u32> {
    let policy = workspace_approval_policy(Some(context.workspace), ApprovalMode::Ask);
    if !pending.auto_would_judge
        || policy.customized
        || policy.chat_only
        || !context.usable_judge
        || effective_approval_mode(Some(context.settings), context.usable_judge) != ApprovalMode::Ask
    {
        return None;
    }
    let count = allows.count(context.workspace_id, &pending.tool_name);
    (count >= WORKSPACE_REPEAT_THRESHOLD).then_some(count)
}

/// The card's note beside the offer.
pub fn repeat_note(count: u32) -> String {
    format!("You’ve allowed this {count} times since Aiden opened.")
}
