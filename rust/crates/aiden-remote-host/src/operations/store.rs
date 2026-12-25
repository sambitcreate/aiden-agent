//! `aiden-remote-operation-store.ts`: `aiden-remote-operations-v1.json` on the shared `DataStore`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::Value;

use super::contract::{IdempotencyLedger, LedgerOptions, MAX_SNAPSHOT_BYTES};
use crate::error::{HostError, HostResult};

/// The desktop's operations ledger file.
pub const OPERATIONS_FILE: &str = "aiden-remote-operations-v1.json";
/// `aiden serve`'s operations ledger file (`packages/cli/src/remote.ts`).
pub const SERVER_OPERATIONS_FILE: &str = "remote-operations.json";

/// `aidenRemoteOperationStoreOptions()`: normalizes through a ledger, rejects unsafe writes.
pub fn operation_store_options(ledger_options: LedgerOptions) -> DataStoreOptions<Value> {
    let normalize_options = ledger_options.clone();
    let safe_options = ledger_options;
    DataStoreOptions {
        max_bytes: Some(MAX_SNAPSHOT_BYTES as u64),
        file_mode: Some(0o600),
        normalize: Some(Arc::new(move |value: &Value| {
            IdempotencyLedger::new(Some(value), normalize_options.clone())
                .and_then(|ledger| ledger.snapshot())
                .unwrap_or_else(|_| value.clone())
        })),
        is_safe: Some(Arc::new(move |value: &Value| IdempotencyLedger::new(Some(value), safe_options.clone()).is_ok())),
        reject_corrupt_write: true,
        reject_unsafe_write: true,
        ..DataStoreOptions::default()
    }
}

/// The empty ledger document a fresh store seeds.
pub fn empty_snapshot(now: i64) -> Value {
    aiden_json::json!({ "version": 1, "lastObservedAt": now, "entries": [] })
}

/// `openAidenRemoteOperationLedger(store)`: reload, restore, and write back the normalized snapshot.
pub fn open_operation_ledger(
    root: impl Into<PathBuf>,
    options: LedgerOptions,
) -> HostResult<(DataStore<Value>, IdempotencyLedger)> {
    open_operation_ledger_file(root, OPERATIONS_FILE, false, options)
}

/// [`open_operation_ledger`] for the host's own `file_name`, `compact` for single-line JSON.
pub(crate) fn open_operation_ledger_file(
    root: impl Into<PathBuf>,
    file_name: &str,
    compact: bool,
    options: LedgerOptions,
) -> HostResult<(DataStore<Value>, IdempotencyLedger)> {
    let now = (options.now)();
    let store_options = DataStoreOptions { compact, ..operation_store_options(options.clone()) };
    let store = DataStore::at(file_name, empty_snapshot(now), root, store_options);
    let loaded = store.load().map_err(|e| HostError::msg(e.to_string()))?;
    let ledger = IdempotencyLedger::new(Some(&loaded), options)
        .map_err(|code| HostError::msg(format!("Aiden could not restore its operation ledger ({}).", code.as_str())))?;
    let snapshot = ledger.snapshot().map_err(|code| HostError::msg(code.as_str()))?;
    store.save(snapshot, &|| true).map_err(|e| HostError::msg(e.to_string()))?;
    Ok((store, ledger))
}
