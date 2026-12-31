//! Bot spending (`createCliBotSpending`, packages/cli/src/bot-spending.ts).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_limits::dispatch_ledger::parse_durable_spending_document;
use aiden_limits::spending::{SpendingLimitsSettings, parse_spending_limits_settings};
use aiden_limits::spending_core::{SpendingLedger, SpendingOwner, spending_block_message, spending_month};
use aiden_limits::spending_service::{response_cost_usd, spend_counts};
use aiden_limits::zone::LocalZone;
use aiden_schedule::tz::{system_timezone, utc_offset_secs};

use super::*;

/// What the Bots of this server spent, in the `spending.json` that Electron's `aiden serve` uses too. That
/// one reads version 1 only, so no journal of requests is kept here. A file that can't be read refuses
/// every request and is never replaced.
#[derive(Clone)]
pub struct CliBotSpending {
    agent_dir: PathBuf,
    /// Held from reading the file to writing it.
    writing: Arc<Mutex<()>>,
    /// A Bot's month begins at midnight here, as in Electron (`spendingMonth`).
    zone: Arc<dyn LocalZone>,
}

impl CliBotSpending {
    /// Opens Bot spending backed by `<agentDir>/spending.json` and `<agentDir>/aiden.json`.
    pub fn new(agent_dir: &Path) -> Self {
        Self::in_zone(agent_dir, system_timezone())
    }

    fn in_zone(agent_dir: &Path, name: String) -> Self {
        let offset = move |utc_ms: i64| {
            utc_offset_secs(&name, utc_ms.div_euclid(1_000)).map_or(0, |seconds| i64::from(seconds) * 1_000)
        };
        Self { agent_dir: agent_dir.to_path_buf(), writing: Arc::default(), zone: Arc::new(offset) }
    }

    fn limits(&self) -> Result<SpendingLimitsSettings, String> {
        let file = self.agent_dir.join("aiden.json");
        if !file.exists() {
            return Ok(SpendingLimitsSettings::default());
        }
        let raw = fs::read_to_string(&file).map_err(|error| format!("Cannot read {}: {error}", file.display()))?;
        let settings = aiden_json::parse(&raw).map_err(|error| error.to_string())?;
        let Some(limits) = settings.get("spendingLimits") else { return Ok(SpendingLimitsSettings::default()) };
        parse_spending_limits_settings(limits).ok_or_else(|| "Bot spending settings are unreadable.".to_owned())
    }

    /// The saved spending. Earlier versions of this server wrote version 2; that is read as version 1.
    fn ledger(&self, limits: &SpendingLimitsSettings, now: f64) -> Result<SpendingLedger, String> {
        let file = self.spending_file();
        let saved = if file.exists() {
            let raw = fs::read_to_string(&file).map_err(|error| format!("Cannot read {}: {error}", file.display()))?;
            Some(aiden_json::parse(&raw).map_err(|error| format!("Cannot read {}: {error}", file.display()))?)
        } else {
            None
        };
        let document = parse_durable_spending_document(saved.as_ref()).map_err(|error| error.message)?;
        let zone = Arc::clone(&self.zone);
        let period = spending_month(zone.as_ref(), now, limits.month_start_day).key;
        Ok(SpendingLedger::new(document.into_version_1(&period), zone))
    }

    fn save(&self, ledger: &SpendingLedger) -> Result<(), String> {
        atomic_json(&self.spending_file(), &aj_to_sj(&ledger.document().to_value()))
    }

    /// Whether `bot_id` or its routine run has reached a limit, and what to say then.
    ///
    /// # Errors
    /// Returns an error if what was spent, or the limits, can't be read.
    pub fn refusal(
        &self,
        bot_id: &str,
        bot_name: Option<&str>,
        run_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        let (limits, now) = (self.limits()?, now_ms() as f64);
        let block = self.ledger(&limits, now)?.block(&spender(bot_id, run_id), &limits, now);
        Ok(block.map(|block| spending_block_message(&block, bot_name)))
    }

    /// Counts what one answer cost, unless it came from a model on this computer or through an account's
    /// sign-in. It counts too when the limit was reached while it was on its way.
    ///
    /// # Errors
    /// Returns an error if `spending.json` can't be read or written.
    pub fn record_request(
        &self,
        bot_id: &str,
        run_id: Option<&str>,
        cost_usd: f64,
        local: bool,
        auth_type: Option<&str>,
    ) -> Result<(), String> {
        let cost = response_cost_usd(Some(cost_usd));
        if cost <= 0.0 || !spend_counts(local, || Ok(auth_type.map(ToOwned::to_owned))) {
            return Ok(());
        }
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let (limits, now) = (self.limits()?, now_ms() as f64);
        let mut ledger = self.ledger(&limits, now)?;
        ledger.record(&spender(bot_id, run_id), cost, &limits, now, None);
        self.save(&ledger)
    }

    /// Forgets what a deleted Bot spent.
    ///
    /// # Errors
    /// Returns an error if `spending.json` can't be read or written.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut ledger = self.ledger(&self.limits().unwrap_or_default(), now_ms() as f64)?;
        if ledger.forget_bot(bot_id) { self.save(&ledger) } else { Ok(()) }
    }

    /// Returns the `spending.json` path.
    pub fn spending_file(&self) -> PathBuf {
        self.agent_dir.join("spending.json")
    }
}

fn spender(bot_id: &str, run_id: Option<&str>) -> SpendingOwner {
    run_id.map_or_else(|| SpendingOwner::bot(bot_id), |run| SpendingOwner::bot_run(bot_id, run))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `spendingMonth` reads the computer's own calendar (`new Date(now).getDate()`).
    #[test]
    fn a_bots_month_begins_at_midnight_where_the_server_is() {
        let folder = tempfile::tempdir().unwrap();
        let limits =
            SpendingLimitsSettings { month_start_day: Some(1), bot_month_usd: Some(1.0), ..Default::default() };
        let before_midnight_in_utc = 1_767_222_000_000.0; // 2025-12-31T23:00:00Z
        for (zone, month) in [("Asia/Tokyo", "2026-01-01"), ("UTC", "2025-12-01"), ("America/New_York", "2025-12-01")] {
            let spending = CliBotSpending::in_zone(folder.path(), zone.to_owned());
            let mut ledger = spending.ledger(&limits, before_midnight_in_utc).unwrap();
            ledger.record(&SpendingOwner::bot(zone), 0.5, &limits, before_midnight_in_utc, None);
            let saved = aj_to_sj(&ledger.document().to_value());
            assert_eq!(saved["bots"][zone]["period"], month, "{zone}");
        }
    }
}
