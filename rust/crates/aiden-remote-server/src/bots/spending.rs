//! Spending limits on phones (`spending-limits-v1`): a chat's or Bot's limit, what it has spent,
//! and "Allow $X more" once it is reached (`main/services/aiden-remote-spending.ts`). The host's
//! one spending ledger answers; this file only projects it for the wire.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_generation_core::contracts::{SpendingState, SpendingStatusView};
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::ScopeKind;
use aiden_limits::spending_service::SpendingService;
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::bot::BOT_SPENDING_MAX_ROWS;
use aiden_remote_proto::time::iso_millis;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use super::RemoteSpendingHost;

/// `requireBot(botId)`: fails with `not_found` for a Bot that does not exist.
pub type RequireBot = Arc<dyn Fn(String) -> BoxFut<'static, HostResult<()>> + Send + Sync>;

/// `Math.round(usd * 100)`.
fn cents(usd: f64) -> f64 {
    (usd * 100.0 + 0.5).floor()
}

fn iso(at: f64) -> HostResult<Value> {
    iso_millis(at as i64).map(Value::from).ok_or_else(|| HostError::msg("Invalid time value"))
}

fn revision_of(view: &SpendingStatusView) -> String {
    let key = json!([
        view.period.as_str(),
        view.period_start.map_or(Value::Null, Value::from),
        cents(view.limit_usd),
        cents(view.extra_usd),
    ]);
    let digest = Sha256::digest(aiden_json::to_string(&key).as_bytes());
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    format!("sp_{}", &encoded[..22])
}

/// `projectAidenRemoteSpending(view)`; a null `spending` means no limit applies.
pub fn project_spending(view: Option<&SpendingStatusView>) -> HostResult<Value> {
    let Some(view) = view else { return Ok(json!({ "spending": null })) };
    let state = match view.state {
        SpendingState::Under => "under",
        SpendingState::Nearing => "nearing",
        SpendingState::Reached => "reached",
    };
    let mut spending = Object::new();
    spending.insert("period", view.period.as_str().into());
    spending.insert("state", state.into());
    spending.insert("limitUsd", (cents(view.limit_usd) / 100.0).into());
    spending.insert("allowedUsd", (cents(view.limit_usd + view.extra_usd) / 100.0).into());
    spending.insert("spentUsd", (cents(view.spent_usd) / 100.0).into());
    spending.insert("allowMoreUsd", (cents(view.limit_usd) / 100.0).into());
    if let Some(start) = view.period_start {
        spending.insert("periodStart", iso(start)?);
    }
    if let Some(end) = view.period_end {
        spending.insert("periodEnd", iso(end)?);
    }
    spending.insert("revision", revision_of(view).into());
    Ok(json!({ "spending": Value::Object(spending) }))
}

/// `AidenRemoteSpendingService` over the host's [`SpendingService`].
#[derive(Clone)]
pub struct RemoteSpendingService {
    ledger: Arc<SpendingService>,
    require_bot: RequireBot,
}

impl RemoteSpendingService {
    /// A projection of `ledger`; `require_bot` refuses a Bot that does not exist.
    pub fn new(ledger: Arc<SpendingService>, require_bot: RequireBot) -> Self {
        Self { ledger, require_bot }
    }

    /// Runs ledger work, which may write its file, off the server's async threads.
    async fn ledger<T: Send + 'static>(
        &self,
        work: impl FnOnce(&SpendingService) -> HostResult<T> + Send + 'static,
    ) -> HostResult<T> {
        let ledger = Arc::clone(&self.ledger);
        tokio::task::spawn_blocking(move || work(&ledger))
            .await
            .map_err(|_| HostError::msg("The spending ledger did not answer."))?
    }

    async fn status(&self, kind: ScopeKind, id: &str) -> HostResult<Value> {
        let id = id.to_owned();
        self.ledger(move |ledger| {
            let view = ledger.status(kind, &id).map_err(|error| HostError::msg(error.to_string()))?;
            project_spending(view.as_ref())
        })
        .await
    }

    /// Adds the limit once more while the chat or Bot is at or near it. The revision makes a
    /// repeated or crossed tap a conflict instead of a second allowance; a chat or Bot still
    /// under its limit is returned unchanged.
    async fn allow_more(&self, kind: ScopeKind, id: &str, revision: &str) -> HostResult<Value> {
        let (id, revision) = (id.to_owned(), revision.to_owned());
        self.ledger(move |ledger| {
            let (view, accepted) = ledger
                .allow_more_if(kind, &id, |current| revision_of(current) == revision)
                .map_err(|error| HostError::msg(error.to_string()))?;
            let Some(view) = view else {
                return Err(HostError::service(ErrorCode::NotFound, "No spending limit applies here.", 404));
            };
            if !accepted {
                let message = "The spending limit changed. Refresh it before trying again.";
                return Err(ServiceError::new(ErrorCode::RevisionConflict, message, 409)
                    .detail("currentRevision", revision_of(&view))
                    .into());
            }
            project_spending(Some(&view))
        })
        .await
    }
}

impl RemoteSpendingHost for RemoteSpendingService {
    fn chat<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.status(ScopeKind::Chat, chat_id))
    }

    fn allow_more_chat<'a>(&'a self, chat_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.allow_more(ScopeKind::Chat, chat_id, revision))
    }

    fn bot<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            (self.require_bot)(bot_id.to_owned()).await?;
            self.status(ScopeKind::Bot, bot_id).await
        })
    }

    fn allow_more_bot<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            (self.require_bot)(bot_id.to_owned()).await?;
            self.allow_more(ScopeKind::Bot, bot_id, revision).await
        })
    }

    fn supports_bot_list(&self) -> bool {
        true
    }

    /// What each listed Bot spent this spending month, from the ledger and never the usage store,
    /// whether or not a limit applies. A Bot that spent $0, or that is not listed, is left out.
    fn bots<'a>(&'a self, listed: &'a HashSet<String>) -> BoxFut<'a, HostResult<Value>> {
        let listed = listed.clone();
        Box::pin(self.ledger(move |ledger| {
            let month = ledger.bot_month_spends().map_err(|error| HostError::msg(error.to_string()))?;
            let (period_start, period_end) = (iso(month.period_start)?, iso(month.period_end)?);
            let bots: Vec<Value> = month
                .bots
                .iter()
                .map(|row| (row, cents(row.spent_usd) / 100.0))
                .filter(|(row, spent)| listed.contains(&row.bot_id) && *spent > 0.0)
                .take(BOT_SPENDING_MAX_ROWS)
                .map(|(row, spent)| {
                    json!({
                        "botId": row.bot_id.as_str(),
                        "spentUsd": spent,
                        "periodStart": period_start.clone(),
                        "periodEnd": period_end.clone(),
                        "limitUsd": row.limit_usd.map_or(Value::Null, |limit| (cents(limit) / 100.0).into()),
                    })
                })
                .collect();
            Ok(json!({ "periodStart": period_start, "bots": bots }))
        }))
    }
}
