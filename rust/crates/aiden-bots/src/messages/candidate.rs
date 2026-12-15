//! The `message_bot` offer: `main/services/bot-messages/candidate.ts`.
//!
//! Whether a Bot declares the tool depends only on the person's messaging switch and the Bot's own
//! send setting, never on the other Bots, so a peer being added, removed or paused leaves the
//! declaration unchanged.

use std::sync::Arc;

use super::tool::{
    BotMessageToolCandidate, BotMessageToolReplay, MessageBotTool, MessageBotToolCall, MessageBotToolDeps,
};

/// The person's Bot messaging switch.
pub type MessageBotMessagingEnabled = Arc<dyn Fn() -> Result<bool, String> + Send + Sync>;
/// This Bot's own definition lookup.
pub type MessageBotDefinitionLookup = Arc<dyn Fn(&str) -> Result<Option<MessageBotOfferBot>, String> + Send + Sync>;

/// `MessageBotOfferDeps` minus the tool deps.
pub struct MessageBotOfferDeps {
    /// The tool's courier and roster ports.
    pub tool: MessageBotToolDeps,
    /// The person's Bot messaging switch.
    pub messaging_enabled: MessageBotMessagingEnabled,
    /// This Bot's own definition (only `messagesOtherBots` is read).
    pub bot: MessageBotDefinitionLookup,
}

/// The part of a Bot definition `messageBotOffer` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageBotOfferBot {
    /// `false` when the Bot may not message other Bots.
    pub messages_other_bots: Option<bool>,
}

/// `messageBotCandidate`: one fixed declaration; execution binds to the real durable call.
pub fn message_bot_candidate(bot_id: &str, deps: &MessageBotToolDeps) -> BotMessageToolCandidate {
    let tool = MessageBotTool::new(bot_id, deps.clone(), None);
    let declared = deps.clone();
    let bot_id = bot_id.to_owned();
    BotMessageToolCandidate {
        tool,
        replay: BotMessageToolReplay::Safe,
        bind: Arc::new(move |call: MessageBotToolCall| {
            MessageBotTool::new(bot_id.clone(), declared.clone(), Some(call))
        }),
    }
}

/// `messageBotOffer`: the declaration only when the switch and the Bot's own setting allow it.
pub fn message_bot_offer(bot_id: &str, deps: &MessageBotOfferDeps) -> Result<Option<BotMessageToolCandidate>, String> {
    if !(deps.messaging_enabled)()? {
        return Ok(None);
    }
    let bot = (deps.bot)(bot_id)?;
    if bot.is_none_or(|bot| bot.messages_other_bots == Some(false)) {
        return Ok(None);
    }
    Ok(Some(message_bot_candidate(bot_id, &deps.tool)))
}
