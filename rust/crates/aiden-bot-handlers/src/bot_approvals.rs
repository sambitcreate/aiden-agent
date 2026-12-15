//! IPC handler for Bot approval decisions (`bots:approve`).
//! Port of `main/handlers/bot-approvals.ts`.

use std::sync::Arc;

use aiden_bot_runtime::bot_approvals::BotApprovals;
use aiden_json::json;

use crate::bot_params::{BotApprovalDecisionKind, BotApprovalScope, parse_bot_approval_decision};
use crate::ipc::HandlerRegistrar;

/// IPC channel name for deciding a pending Bot approval.
pub const BOT_APPROVE_CHANNEL: &str = "bots:approve";

/// Register `bots:approve`.
/// This acknowledges a choice. Persistence happens later in the owning tool task.
pub fn register_bot_approval_decision_handler<R: HandlerRegistrar>(registrar: &mut R, approvals: Arc<BotApprovals>) {
    registrar.register(
        BOT_APPROVE_CHANNEL,
        Arc::new(move |_owner, input| {
            let approvals = approvals.clone();
            Box::pin(async move {
                let parsed = parse_bot_approval_decision(&input)?;
                let decision = match parsed.decision {
                    BotApprovalDecisionKind::Allow => "allow",
                    BotApprovalDecisionKind::Deny => "deny",
                };
                let scope = parsed.scope.map(|BotApprovalScope::Always| "always");
                let decided = approvals.decide(&parsed.wait_id, decision, scope, None);
                Ok(json!({ "decided": decided }))
            })
        }),
    );
}
