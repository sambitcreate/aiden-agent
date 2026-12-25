//! `<agentDir>/usage.json` (`packages/cli/src/usage-ledger.ts`).

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use aiden_extensions::advisor::MAX_ADVISOR_ATTEMPTS;
use aiden_json::Value;
use aiden_limits::persistence::StoreSeams;
use aiden_limits::ports::{DataStoreUsagePersistence, usage_store_file};
use aiden_limits::usage_accounting::reported_tokens;
use aiden_limits::usage_store::{
    UsageCostStatus, UsageDatabase, UsagePersistence, UsageRequestRecord, UsageRequestStatus, UsageStore,
    UsageStoreOptions, UsageSummary,
};
use aiden_limits::zone::UTC;
use aiden_pi_ai::types::{AssistantMessage, StopReason};

use super::{IdSource, RandomIds, acquire_lease, lock};
use crate::serve_parity::sha256_hex;

/// `ACCOUNTED_ATTEMPT_WINDOW`: several times what the advisor remembers of its attempts.
const ACCOUNTED_ATTEMPT_WINDOW: usize = MAX_ADVISOR_ATTEMPTS * 8;
const ACCOUNTED_ATTEMPTS: &str = "accountedAttempts";

/// Whether these requests ran on this computer, by their provider's name.
pub(super) fn is_local_provider(provider_id: &str) -> bool {
    matches!(provider_id, "ollama" | "lmstudio")
}

/// Builds a [`UsageRequestRecord`] from a completed, failed, or cancelled [`AssistantMessage`].
fn usage_record_for(source: &str, message: &AssistantMessage, now_ms: f64) -> UsageRequestRecord {
    let tokens = reported_tokens(Some(&message.usage));
    let has_cost = tokens.is_some() || message.usage.cost.total > 0.0;
    let status = match message.stop_reason {
        StopReason::Aborted => UsageRequestStatus::Cancelled,
        StopReason::Error | StopReason::Length => UsageRequestStatus::Failed,
        _ => UsageRequestStatus::Completed,
    };
    let timestamp = if message.timestamp > 0.0 { message.timestamp } else { now_ms };
    UsageRequestRecord {
        timestamp: Some(timestamp),
        source: source.to_owned(),
        provider_id: message.provider.clone(),
        provider_label: message.provider.clone(),
        model_id: message.model.clone(),
        model_label: message.model.clone(),
        local: is_local_provider(&message.provider),
        status,
        tokens,
        cost_status: if has_cost { UsageCostStatus::Reported } else { UsageCostStatus::Unavailable },
        cost_usd: has_cost.then_some(message.usage.cost.total),
    }
}

/// `usage.json` with the list of advisor attempts it already counts, which `UsageStore` knows
/// nothing about.
struct Ledger {
    file: DataStoreUsagePersistence,
    /// The attempts in the file, with those of this write.
    accounted: Mutex<VecDeque<String>>,
    counting: Option<String>,
}

impl Ledger {
    fn open(agent_dir: &Path, counting: Option<String>) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn IdSource> = Arc::new(RandomIds);
        let seams = StoreSeams { clock, ids, sync_directory: None };
        let file = DataStoreUsagePersistence(usage_store_file(agent_dir, seams));
        Self { file, accounted: Mutex::default(), counting }
    }
}

impl UsagePersistence for Ledger {
    fn load(&self) -> Result<Option<Value>, String> {
        let database = self.file.load()?;
        let listed = database.as_ref().and_then(|database| database.get(ACCOUNTED_ATTEMPTS)?.as_array());
        let ids = listed.into_iter().flatten().filter_map(Value::as_str);
        *lock(&self.accounted) = ids
            .filter(|id| id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .map(str::to_owned)
            .collect();
        Ok(database)
    }

    fn save(&self, database: &UsageDatabase) -> Result<(), String> {
        let mut accounted = lock(&self.accounted);
        if let Some(attempt) = self.counting.as_ref().filter(|attempt| !accounted.contains(attempt)) {
            accounted.push_back(attempt.clone());
        }
        let extra = accounted.len().saturating_sub(ACCOUNTED_ATTEMPT_WINDOW);
        accounted.drain(..extra);
        let mut value = database.to_value();
        if let Some(fields) = value.as_object_mut() {
            let ids = accounted.iter().map(|id| Value::from(id.as_str())).collect();
            fields.insert(ACCOUNTED_ATTEMPTS, Value::Array(ids));
        }
        self.file.0.save(value, &|| true).map_err(|error| error.to_string())
    }
}

fn store(ledger: Arc<Ledger>) -> UsageStore {
    UsageStore::new(ledger, Arc::new(SystemClock::new()), Arc::new(UTC), UsageStoreOptions::default())
}

/// Records every produced assistant message's usage under the cross-process `usage-writer` lease
/// into `<agentDir>/usage.json` (`packages/cli/src/usage-ledger.ts` `recordUsages`).
pub fn record_usages(agent_dir: &Path, source: &str, messages: &[AssistantMessage]) -> Result<(), String> {
    let now_ms = SystemClock::new().now_ms() as f64;
    let records: Vec<UsageRequestRecord> = messages.iter().map(|m| usage_record_for(source, m, now_ms)).collect();
    commit(agent_dir, &records, None)
}

/// Records what one advisor attempt used, once (`recordUsage` with an attempt id).
pub(super) fn record_attempt(agent_dir: &Path, attempt_id: &str, used: AttemptUsage<'_>) -> Result<(), String> {
    let record = match used {
        AttemptUsage::Reported(message) => {
            usage_record_for(ADVISOR_USAGE_SOURCE, message, SystemClock::new().now_ms() as f64)
        }
        AttemptUsage::Unreported(record) => record,
    };
    let key = sha256_hex(format!("{}\0{attempt_id}", record.source).as_bytes());
    commit(agent_dir, &[record], Some(key))
}

/// The source an advisor attempt is recorded under.
pub(super) const ADVISOR_USAGE_SOURCE: &str = "advisor";

/// What is known about the cost of one attempt.
pub(super) enum AttemptUsage<'a> {
    Reported(&'a AssistantMessage),
    Unreported(UsageRequestRecord),
}

fn commit(agent_dir: &Path, records: &[UsageRequestRecord], attempt: Option<String>) -> Result<(), String> {
    // `tails`: writers in this process wait for each other. Only another process is refused.
    static WRITER: Mutex<()> = Mutex::new(());
    if records.is_empty() {
        return Ok(());
    }
    let _writer = lock(&WRITER);
    let lease = acquire_lease(&agent_dir.join("usage-writer"))?;
    let ledger = Arc::new(Ledger::open(agent_dir, attempt));
    let written = write(&ledger, records);
    lease.release().ok();
    written
}

fn write(ledger: &Arc<Ledger>, records: &[UsageRequestRecord]) -> Result<(), String> {
    if let Some(attempt) = &ledger.counting {
        ledger.load()?;
        if lock(&ledger.accounted).contains(attempt) {
            return Ok(());
        }
    }
    let store = store(Arc::clone(ledger));
    let failed = records.iter().filter_map(|record| store.record(record).err()).last();
    store.flush()?;
    failed.map_or(Ok(()), Err)
}

/// Reads the aggregated `"all"` usage summary from `<agentDir>/usage.json`.
pub fn usage_summary(agent_dir: &Path) -> Result<UsageSummary, String> {
    usage_summary_for_range(agent_dir, "all")
}

/// Computes the usage summary for `range` (`"24h"`, `"7d"`, `"30d"`, `"all"`, etc.).
pub fn usage_summary_for_range(agent_dir: &Path, range: &str) -> Result<UsageSummary, String> {
    store(Arc::new(Ledger::open(agent_dir, None))).summary(range)
}
