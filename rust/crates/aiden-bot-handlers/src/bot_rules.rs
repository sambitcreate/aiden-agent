//! IPC handlers for Bot Rules (`bots:rules:get`, `bots:rules:update`).
//! Port of `main/handlers/bot-rules.ts`.

use std::sync::Arc;

use aiden_bots::rules::store::BotRuleStore;
use aiden_json::Value;

use crate::bot_memory::{BotExistsPort, require_bot};
use crate::bot_params::parse_bot_rules_update;
use crate::ipc::HandlerRegistrar;

/// IPC channel for reading a Bot's rules view.
pub const BOT_RULES_GET_CHANNEL: &str = "bots:rules:get";
/// IPC channel for updating a Bot's rules.
pub const BOT_RULES_UPDATE_CHANNEL: &str = "bots:rules:update";

/// Register `bots:rules:get` and `bots:rules:update`.
pub fn register_bot_rule_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    rules: Arc<BotRuleStore>,
    bot_exists: Arc<dyn BotExistsPort>,
) {
    let rules_get = rules.clone();
    let exists_get = bot_exists.clone();
    registrar.register(
        BOT_RULES_GET_CHANNEL,
        Arc::new(move |_owner, raw_bot_id| {
            let rules = rules_get.clone();
            let exists = exists_get.clone();
            Box::pin(async move {
                let bot_id = require_bot(exists.as_ref(), &raw_bot_id).await?;
                let view = rules.get(&bot_id).map_err(|e| e.to_string())?;
                aiden_json::to_value(&view).map_err(|e| e.to_string())
            })
        }),
    );

    registrar.register(
        BOT_RULES_UPDATE_CHANNEL,
        Arc::new(move |_owner, input| {
            let rules = rules.clone();
            let exists = bot_exists.clone();
            Box::pin(async move {
                let parsed = parse_bot_rules_update(&input)?;
                require_bot(exists.as_ref(), &Value::from(parsed.bot_id.clone())).await?;
                let result =
                    rules.update(&parsed.bot_id, parsed.revision, &parsed.change).map_err(|e| e.to_string())?;
                aiden_json::to_value(&result).map_err(|e| e.to_string())
            })
        }),
    );
}
