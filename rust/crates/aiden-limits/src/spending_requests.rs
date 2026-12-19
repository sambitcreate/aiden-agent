//! `main/handlers/spending.ts`: a chat's or Bot's spending, "Allow more", and a Bot's own monthly
//! limit, as the app's surfaces ask for them. Every request is validated before it reaches the
//! one spending ledger.

use aiden_generation_core::contracts::SpendingStatusView;
use aiden_json::Value;

use crate::spending::{owner_parts, parse_spending_limit_usd};
use crate::spending_core::ScopeKind;
use crate::spending_service::SpendingService;

/// A Bot's own monthly limit (`{ kind: "default" | "none" | "amount" }`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BotLimit {
    /// The limit every Bot has.
    Default,
    /// No limit.
    None,
    /// US dollars.
    Amount(f64),
}

impl BotLimit {
    fn of(limit: Option<Option<f64>>) -> Self {
        match limit {
            None => Self::Default,
            Some(None) => Self::None,
            Some(Some(usd)) => Self::Amount(usd),
        }
    }
}

/// `registerSpendingHandlers`' requests over the ledger.
#[derive(Debug, Clone, Copy)]
pub struct SpendingRequests<'a>(pub &'a SpendingService);

/// `owner(kind, id)`.
fn owner(kind: &str, id: &str) -> Result<ScopeKind, String> {
    let kind = match kind {
        "chat" => Some(ScopeKind::Chat),
        "bot" => Some(ScopeKind::Bot),
        _ => None,
    };
    kind.filter(|_| !id.is_empty() && id.encode_utf16().count() <= 200)
        .ok_or_else(|| "Invalid spending request.".to_owned())
}

impl SpendingRequests<'_> {
    /// `spending:status`; `None` when no limit applies.
    ///
    /// # Errors
    /// An invalid owner, or a ledger that couldn't be read.
    pub fn status(&self, kind: &str, id: &str) -> Result<Option<SpendingStatusView>, String> {
        self.0.status(owner(kind, id)?, id).map_err(|error| error.message)
    }

    /// `spending:allowMore`: raises the limit only while it still is the one the person was
    /// looking at (`shown`); a limit that moved since answers with its new state instead.
    ///
    /// # Errors
    /// An invalid owner, a notice about someone else, or a ledger that couldn't be written.
    pub fn allow_more(
        &self,
        kind: &str,
        id: &str,
        shown: &SpendingStatusView,
    ) -> Result<Option<SpendingStatusView>, String> {
        let scope = owner(kind, id)?;
        if owner_parts(&shown.owner) != (kind, id) {
            return Err("Invalid spending notice.".to_owned());
        }
        let unmoved = |current: &SpendingStatusView| {
            current.period == shown.period
                && current.period_start == shown.period_start
                && current.limit_usd == shown.limit_usd
                && current.extra_usd == shown.extra_usd
        };
        Ok(self.0.allow_more_if(scope, id, unmoved).map_err(|error| error.message)?.0)
    }

    /// `spending:botLimit`.
    ///
    /// # Errors
    /// An invalid Bot id, or a ledger that couldn't be read.
    pub fn bot_limit(&self, bot_id: &str) -> Result<BotLimit, String> {
        owner("bot", bot_id)?;
        self.0.own_bot_limit(bot_id).map(BotLimit::of).map_err(|error| error.message)
    }

    /// `spending:setBotLimit`: `"default"`, `null` for none, or an amount in US dollars.
    ///
    /// # Errors
    /// An invalid Bot id or amount, or a ledger that couldn't be written.
    pub fn set_bot_limit(&self, bot_id: &str, choice: &Value) -> Result<BotLimit, String> {
        owner("bot", bot_id)?;
        let limit = match choice {
            Value::String(text) if text == "default" => None,
            Value::Null => Some(None),
            amount => Some(Some(parse_spending_limit_usd(amount).ok_or_else(|| "Invalid spending limit.".to_owned())?)),
        };
        self.0.set_bot_limit(bot_id, limit).map_err(|error| error.message)?;
        Ok(BotLimit::of(limit))
    }
}
