//! What a Bot's turn asks the person: the approval card, a saved Always allow, and the card a rule opens
//! instead of running a call (`requestApproval`, `settleApproval` and `requestHandoff` in
//! `main/services/bot-runtime/bot-session-main.ts`).

use std::sync::Arc;

use aiden_bot_runtime::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use aiden_bot_runtime::bot_approvals::BotApprovalRequest;
use aiden_bot_runtime::bot_extension::{BotRuntimeRequestApprovalFn, BotRuntimeSettleApprovalFn, ExtensionHandoffFn};
use aiden_bot_runtime::bot_handoffs::rule_handoff_request;
use aiden_bot_runtime::bot_tool_policy::{
    BOT_BROWSER_GATEWAY_TOOL, BOT_COMPUTER_SHELL_TOOL_NAME, BOT_COMPUTER_TOOL_NAME,
};
use aiden_bot_runtime::contracts::BotHandoffTarget;
use aiden_browser::policies::is_browser_tool_name;
use serde_json::Value;

use super::tools::{DesktopBotServices, DesktopBotToolContext};

/// Ask on the Bot's card. Work for another Bot has a deadline: the Bot that asked hears that it waits,
/// and a card for work already past it is never shown.
pub(super) fn ask_person(
    ctx: &DesktopBotToolContext,
    services: &Arc<DesktopBotServices>,
) -> BotRuntimeRequestApprovalFn {
    let (approvals, messages) = (Arc::clone(&ctx.approvals), Arc::clone(&services.message_lifecycle));
    Arc::new(move |request| {
        let (approvals, messages) = (Arc::clone(&approvals), Arc::clone(&messages));
        Box::pin(async move {
            let ids = input_requests(&request);
            let (bot_id, summary, wait_id) = (request.bot_id.clone(), request.summary.clone(), request.wait_id.clone());
            let window =
                tokio::task::spawn_blocking(move || messages.announce_waiting(&bot_id, &ids, &summary, &wait_id))
                    .await
                    .map_err(|error| error.to_string())??;
            if window.is_some_and(|window| window.expired) {
                return Ok(BotApprovalDecision {
                    id: request.wait_id,
                    authorization_fingerprint: request.authorization_fingerprint,
                    answer: BotApprovalAnswer::Deny,
                    source: BotApprovalSource::Expiry,
                });
            }
            approvals.request(request).await.map_err(|error| error.to_string())
        })
    })
}

fn input_requests(request: &BotApprovalRequest) -> Vec<Option<String>> {
    let inputs = request.owner.iter().flat_map(|owner| &owner.inputs);
    inputs.map(|input| input.get("requestId").and_then(Value::as_str).map(str::to_owned)).collect()
}

/// Count the answer, and save an Always allow exactly as its card showed it.
pub(super) fn settle_answers(ctx: &DesktopBotToolContext) -> BotRuntimeSettleApprovalFn {
    let allow_list = Arc::clone(&ctx.allow_list);
    Arc::new(move |input, context| {
        let allow_list = Arc::clone(&allow_list);
        Box::pin(async move { allow_list.settle(input, context).await.map_err(|error| error.to_string()) })
    })
}

/// A rule that hands a call to the person opens a card like `hand_off` does. The call itself never runs.
pub(super) fn open_rule_handoffs(ctx: &DesktopBotToolContext) -> ExtensionHandoffFn {
    let handoffs = Arc::clone(&ctx.handoffs);
    Arc::new(move |request| {
        let target = rule_handoff_target(&request.tool_name);
        let answer = handoffs.request(rule_handoff_request(request, target));
        Box::pin(async move { answer.await.map_err(|error| error.to_string()) })
    })
}

/// Where the person finishes the call (`ruleHandoffTarget`).
fn rule_handoff_target(tool_name: &str) -> Option<BotHandoffTarget> {
    match tool_name {
        BOT_COMPUTER_TOOL_NAME | BOT_COMPUTER_SHELL_TOOL_NAME => Some(BotHandoffTarget::Computer),
        name if name == BOT_BROWSER_GATEWAY_TOOL || is_browser_tool_name(name) => Some(BotHandoffTarget::Browser),
        _ => None,
    }
}
