//! `<agentDir>/usage.json` (`packages/cli/src/usage-ledger.ts`).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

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

#[cfg(test)]
mod tests;

/// `ACCOUNTED_ATTEMPT_WINDOW`: several times what the advisor remembers of its attempts.
const ACCOUNTED_ATTEMPT_WINDOW: usize = MAX_ADVISOR_ATTEMPTS * 8;
const ACCOUNTED_ATTEMPTS: &str = "accountedAttempts";

/// Whether these requests ran on this computer, by their provider's name.
pub(super) fn is_local_provider(provider_id: &str) -> bool {
    matches!(provider_id, "ollama" | "lmstudio")
}

/// Builds a [`UsageRequestRecord`] from a completed, failed, or cancelled [`AssistantMessage`].
pub(super) fn usage_record_for(source: &str, message: &AssistantMessage) -> UsageRequestRecord {
    let tokens = reported_tokens(Some(&message.usage));
    let has_cost = tokens.is_some() || message.usage.cost.total > 0.0;
    let status = match message.stop_reason {
        StopReason::Aborted => UsageRequestStatus::Cancelled,
        StopReason::Error => UsageRequestStatus::Failed,
        // A cache refresh asks for one token, so this is how a good one ends.
        StopReason::Length if source != "cache-warm" => UsageRequestStatus::Failed,
        _ => UsageRequestStatus::Completed,
    };
    UsageRequestRecord {
        // Without one the store takes the time it is recorded at.
        timestamp: (message.timestamp > 0.0).then_some(message.timestamp),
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

/// `usage.json`, read and written afresh each time.
trait LedgerFile {
    fn read(&self) -> Result<Value, String>;
    fn write(&self, ledger: Value) -> Result<(), String>;
}

/// The one in an agent directory.
struct AgentLedger<'a>(&'a Path);

impl AgentLedger<'_> {
    fn open(&self) -> DataStoreUsagePersistence {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn IdSource> = Arc::new(RandomIds);
        DataStoreUsagePersistence(usage_store_file(self.0, StoreSeams { clock, ids, sync_directory: None }))
    }
}

impl LedgerFile for AgentLedger<'_> {
    fn read(&self) -> Result<Value, String> {
        self.open().0.load().map_err(|error| error.to_string())
    }

    fn write(&self, ledger: Value) -> Result<(), String> {
        self.open().0.save(ledger, &|| true).map_err(|error| error.to_string())
    }
}

/// A ledger that was read, and what the records of one write make of it.
struct Draft {
    read: Value,
    next: Mutex<Option<UsageDatabase>>,
}

impl UsagePersistence for Draft {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(Some(self.read.clone()))
    }

    fn save(&self, database: &UsageDatabase) -> Result<(), String> {
        *lock(&self.next) = Some(database.clone());
        Ok(())
    }
}

fn store(persistence: Arc<dyn UsagePersistence>) -> UsageStore {
    UsageStore::new(persistence, Arc::new(SystemClock::new()), Arc::new(UTC), UsageStoreOptions::default())
}

/// A write that failed, and whether the file may hold it all the same.
struct Failed {
    error: String,
    may_have_landed: bool,
}

impl From<String> for Failed {
    fn from(error: String) -> Self {
        Self { error, may_have_landed: false }
    }
}

/// Records every produced assistant message's usage under the cross-process `usage-writer` lease
/// into `<agentDir>/usage.json` (`packages/cli/src/usage-ledger.ts` `recordUsages`).
///
/// # Errors
/// Returns why a request could not be counted.
pub fn record_usages(agent_dir: &Path, source: &str, messages: &[AssistantMessage]) -> Result<(), String> {
    let records: Vec<UsageRequestRecord> = messages.iter().map(|m| usage_record_for(source, m)).collect();
    record_batch(agent_dir, &AgentLedger(agent_dir), &records)
}

/// Records one request that no assistant message stands for (`recordUsageRecord`).
///
/// # Errors
/// Returns why it could not be counted.
pub(crate) fn record_usage_request(agent_dir: &Path, record: UsageRequestRecord) -> Result<(), String> {
    record_batch(agent_dir, &AgentLedger(agent_dir), &[record])
}

/// One write for all of `records`. When that write cannot have reached the file, each is tried once more
/// on its own; a write that may have is never repeated, so nothing counts twice.
fn record_batch(agent_dir: &Path, file: &dyn LedgerFile, records: &[UsageRequestRecord]) -> Result<(), String> {
    match commit(agent_dir, file, records, None) {
        Err(failed) if !failed.may_have_landed => {
            let mut written = Ok(());
            for record in records {
                written = commit(agent_dir, file, std::slice::from_ref(record), None).and(written);
            }
            written.map_err(|failed| failed.error)
        }
        written => written.map_err(|failed| failed.error),
    }
}

/// Records what one advisor attempt used, once (`recordUsageRecord` with an attempt id).
pub(super) fn record_attempt(agent_dir: &Path, attempt_id: &str, record: UsageRequestRecord) -> Result<(), String> {
    let key = sha256_hex(format!("{}\0{attempt_id}", record.source).as_bytes());
    commit(agent_dir, &AgentLedger(agent_dir), &[record], Some(key)).map_err(|failed| failed.error)
}

fn commit(
    agent_dir: &Path,
    file: &dyn LedgerFile,
    records: &[UsageRequestRecord],
    attempt: Option<String>,
) -> Result<(), Failed> {
    if records.is_empty() {
        return Ok(());
    }
    let writers = writers_of(agent_dir);
    let _writer = lock(&writers);
    let lease = acquire_lease(&agent_dir.join("usage-writer"))?;
    let written = write(file, records, attempt);
    lease.release().ok();
    written
}

/// `tails`: this process's writers of one profile wait for each other; only another process is
/// refused. A chat of one profile never waits for the disk of another.
fn writers_of(agent_dir: &Path) -> Arc<Mutex<()>> {
    static WRITERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Mutex::default);
    Arc::clone(lock(&WRITERS).entry(agent_dir.to_path_buf()).or_default())
}

/// `applyUsageRecords`: one read and one write.
fn write(file: &dyn LedgerFile, records: &[UsageRequestRecord], attempt: Option<String>) -> Result<(), Failed> {
    let read = file.read()?;
    let mut accounted = accounted_attempts(&read);
    if let Some(attempt) = attempt {
        if accounted.contains(&attempt) {
            return Ok(());
        }
        accounted.push_back(attempt);
    }
    let draft = Arc::new(Draft { read, next: Mutex::default() });
    let store = store(Arc::clone(&draft) as Arc<dyn UsagePersistence>);
    for record in records {
        store.record(record)?;
    }
    store.flush()?;
    let Some(database) = lock(&draft.next).take() else { return Ok(()) };
    accounted.drain(..accounted.len().saturating_sub(ACCOUNTED_ATTEMPT_WINDOW));
    let mut next = database.to_value();
    if let Some(fields) = next.as_object_mut() {
        let ids = accounted.iter().map(|id| Value::from(id.as_str())).collect();
        fields.insert(ACCOUNTED_ATTEMPTS, Value::Array(ids));
    }
    let Err(error) = file.write(next.clone()) else { return Ok(()) };
    // The new file may be in place although its directory could not be synced. Only the old one in its
    // place proves that nothing was counted (`writeLanded`).
    match file.read() {
        Ok(found) if found == next => Ok(()),
        found => Err(Failed { error, may_have_landed: found.is_err() }),
    }
}

/// The advisor attempts `ledger` already counts, which `UsageStore` knows nothing about.
fn accounted_attempts(ledger: &Value) -> VecDeque<String> {
    let listed = ledger.get(ACCOUNTED_ATTEMPTS).and_then(Value::as_array);
    let ids = listed.into_iter().flatten().filter_map(Value::as_str);
    ids.filter(|id| id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .map(str::to_owned)
        .collect()
}

/// Reads the aggregated `"all"` usage summary from `<agentDir>/usage.json`.
pub fn usage_summary(agent_dir: &Path) -> Result<UsageSummary, String> {
    usage_summary_for_range(agent_dir, "all")
}

/// Computes the usage summary for `range` (`"24h"`, `"7d"`, `"30d"`, `"all"`, etc.).
pub fn usage_summary_for_range(agent_dir: &Path, range: &str) -> Result<UsageSummary, String> {
    store(Arc::new(AgentLedger(agent_dir).open())).summary(range)
}
