//! Bot input entry kinds and routine origin provenance
//! (`main/services/bot-runtime/bot-input-entry.ts`).

use serde::{Deserialize, Serialize};

pub use aiden_bots::open_work::provenance::{
    BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, BotRoutineInputOrigin,
    IssuedBotRoutineInputOrigin, is_issued_bot_routine_input_origin, issue_bot_routine_input_origin,
    parse_bot_routine_input_origin,
};

/// Entry kind for inter-Bot messages (`BOT_MESSAGE_INPUT_KIND`).
pub const BOT_MESSAGE_INPUT_KIND: &str = "aiden.bot-message-input";

/// Metadata attached to a Bot-to-Bot message input entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMessageInputMetadata {
    /// `"request"` or `"reply"`.
    pub kind: String,
    /// Delivery id.
    pub delivery_id: String,
    /// Sender/counterpart Bot id.
    pub bot_id: String,
    /// Sender/counterpart Bot name.
    pub bot_name: String,
    /// Message text.
    pub text: String,
    /// Deadline timestamp (ms).
    pub deadline: u64,
}

/// Whether `kind` is one of the Bot input entry kinds.
pub fn is_bot_input_entry_kind(kind: &str) -> bool {
    kind == "pi.user"
        || kind == BOT_PERSON_INPUT_KIND
        || kind == BOT_ROUTINE_INPUT_KIND
        || kind == BOT_PEER_INPUT_KIND
        || kind == BOT_MESSAGE_INPUT_KIND
}
