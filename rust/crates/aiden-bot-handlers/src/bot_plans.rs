//! IPC handler for responding to Bot plans (`bots:plans:respond`).
//! Port of `main/handlers/bot-plans.ts`.

use std::sync::Arc;

use aiden_bots::plans::{BotPlanRespondOutcome, BotPlans, parse_bot_plan_response};
use aiden_json::json;
use aiden_shared::bots::plans::BOT_PLAN_CHANNELS_RESPOND;

use crate::ipc::{HandlerRegistrar, to_serde_value};

/// IPC channel name for responding to a Bot plan.
pub const BOT_PLANS_RESPOND_CHANNEL: &str = BOT_PLAN_CHANNELS_RESPOND;

/// Register `bots:plans:respond`.
/// A renderer may answer the captured plan, never supply its authority.
pub fn register_bot_plan_handlers<R: HandlerRegistrar>(registrar: &mut R, plans: Arc<BotPlans>) {
    registrar.register(
        BOT_PLANS_RESPOND_CHANNEL,
        Arc::new(move |_owner, input| {
            let plans = plans.clone();
            Box::pin(async move {
                let (bot_id, plan_id, decision) = parse_bot_plan_response(&to_serde_value(&input))?;
                let outcome = tokio::task::spawn_blocking(move || plans.respond(&bot_id, &plan_id, decision).wait())
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                let result = match outcome {
                    BotPlanRespondOutcome::Done => "done",
                    BotPlanRespondOutcome::NotWaiting => "not_waiting",
                };
                Ok(json!({ "result": result }))
            })
        }),
    );
}
