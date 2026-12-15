//! Bot message roster projection: `main/services/bot-messages/roster.ts`.

use crate::types::BotDefinition;

/// Why a Bot cannot receive a Bot message right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotRosterUnavailable {
    /// The person paused the Bot.
    BotPaused,
    /// The Bot has no selected model.
    NeedsModel,
    /// The Bot's spending limit refuses dispatch.
    SpendingLimit,
    /// Local authority could not be read.
    Unavailable,
}

impl BotRosterUnavailable {
    /// The TS wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BotPaused => "bot_paused",
            Self::NeedsModel => "needs_model",
            Self::SpendingLimit => "spending_limit",
            Self::Unavailable => "unavailable",
        }
    }
}

/// One row of the Bot message roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRosterEntry {
    /// Bot id.
    pub id: String,
    /// Bot name.
    pub name: String,
    /// One-line purpose (`description` or empty).
    pub purpose: String,
    /// Whether this Bot accepts Bot messages.
    pub accepts_messages: bool,
    /// Whether this Bot may message other Bots.
    pub sends_messages: bool,
    /// Why the Bot is unreachable, when it is.
    pub unavailable: Option<BotRosterUnavailable>,
}

/// A failure from the spending refusal check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRosterSpendingError {
    /// `SpendingDispatchError` with code `uncertain`: the Bot stays reachable.
    Uncertain(String),
    /// Any other failure: report and mark unavailable.
    Other(String),
}

/// Local availability authority for the message roster.
pub trait BotRosterDeps {
    /// Whether the Bot is paused.
    fn paused(&self, id: &str) -> Result<bool, String>;
    /// Whether the Bot has a usable model.
    fn has_model(&self, id: &str) -> Result<bool, String>;
    /// The spending refusal message, if any.
    fn spending_refusal(&self, id: &str, name: &str) -> Result<Option<String>, BotRosterSpendingError>;
    /// Report an availability read error.
    fn report(&self, id: &str, error: &str);
}

/// Availability reads local authority only; listing never starts a session or model.
pub fn project_bot_message_roster(bots: &[BotDefinition], deps: &dyn BotRosterDeps) -> Vec<BotRosterEntry> {
    bots.iter()
        .map(|bot| {
            let mut row = BotRosterEntry {
                id: bot.id.clone(),
                name: bot.name.clone(),
                purpose: bot.description.clone().unwrap_or_default(),
                accepts_messages: bot.accepts_bot_messages != Some(false),
                sends_messages: bot.messages_other_bots != Some(false),
                unavailable: None,
            };
            let outcome = (|| -> Result<Option<BotRosterUnavailable>, String> {
                if deps.paused(&bot.id)? {
                    return Ok(Some(BotRosterUnavailable::BotPaused));
                }
                if !deps.has_model(&bot.id)? {
                    return Ok(Some(BotRosterUnavailable::NeedsModel));
                }
                match deps.spending_refusal(&bot.id, &bot.name) {
                    Ok(Some(_)) => Ok(Some(BotRosterUnavailable::SpendingLimit)),
                    Ok(None) => Ok(None),
                    Err(BotRosterSpendingError::Uncertain(_)) => Ok(None),
                    Err(BotRosterSpendingError::Other(message)) => Err(message),
                }
            })();
            match outcome {
                Ok(unavailable) => row.unavailable = unavailable,
                Err(error) => {
                    deps.report(&bot.id, &error);
                    row.unavailable = Some(BotRosterUnavailable::Unavailable);
                }
            }
            row
        })
        .collect()
}
