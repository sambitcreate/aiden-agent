//! `aiden_usage` in a chat: this computer's token use and what it spent.

use std::sync::Arc;

use aiden_chat_orchestration::app_tools::usage::UsagePort;
use aiden_json::{Value, json};
use aiden_limits::spending::spending_status_to_value;
use aiden_limits::spending_core::ScopeKind;

use super::super::host::Host;

/// The totals, seen from one chat.
pub struct ChatUsage {
    pub host: Arc<Host>,
    pub chat_id: String,
}

impl UsagePort for ChatUsage {
    fn summary(&self, range: &str) -> Result<Value, String> {
        Ok(self.host.limits.usage.summary(range)?.to_value())
    }

    fn spending(&self) -> Result<Value, String> {
        let spending = &self.host.limits.spending;
        let settings = spending.settings().map_err(|error| error.to_string())?;
        let chat = spending.status(ScopeKind::Chat, &self.chat_id).map_err(|error| error.to_string())?;
        let month = spending.bot_month_spends().map_err(|error| error.to_string())?;
        let bots: Vec<Value> = month
            .bots
            .iter()
            .map(|row| {
                json!({
                    "botId": row.bot_id.as_str(),
                    "spentUsd": row.spent_usd,
                    "limitUsd": row.limit_usd.map_or(Value::Null, Value::from),
                })
            })
            .collect();
        Ok(json!({
            "settings": settings.to_value(),
            "chat": chat.as_ref().map_or(Value::Null, spending_status_to_value),
            "botMonthSpends": { "periodStart": month.period_start, "periodEnd": month.period_end, "bots": bots },
        }))
    }
}
