//! `spending.json` and `usage.json` on the shared [`DataStore`] with the options TS uses
//! (`spending-main.ts`, `usage-store.ts`).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::{Clock, IdSource};
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value};

use crate::dispatch_ledger::{BYTES_LIMIT, parse_durable_spending_document};
use crate::spending_core::SpendingDocument;
use crate::spending_service::{SPENDING_FILE, SpendingPersistence};

/// The usage file.
pub const USAGE_FILE: &str = "usage.json";

/// `{ version: 1, chats: {}, bots: {}, botLimits: {}, runs: {} }`.
pub fn default_spending_value() -> Value {
    let mut o = Object::new();
    o.insert("version", Value::Number(1.0));
    for key in ["chats", "bots", "botLimits", "runs"] {
        o.insert(key, Value::Object(Object::new()));
    }
    Value::Object(o)
}

/// Options shared by the stores here.
#[derive(Clone)]
pub struct StoreSeams {
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Id source for temp files.
    pub ids: Arc<dyn IdSource>,
    /// Directory sync hook (tests inject failures).
    pub sync_directory: Option<aiden_fs::store::DirectorySync>,
}

/// The spending store with `spending-main.ts`'s options: 32 MiB, mode 0600, compact, strict
/// safety, and refusal to overwrite a corrupt or unsafe file.
pub fn spending_store(root: impl Into<PathBuf>, seams: StoreSeams, strict: bool) -> DataStore<Value> {
    let options = DataStoreOptions {
        max_bytes: Some(BYTES_LIMIT as u64),
        file_mode: Some(0o600),
        compact: true,
        is_safe: strict.then(|| -> aiden_fs::store::IsSafe {
            Arc::new(|v: &Value| parse_durable_spending_document(Some(v)).is_ok())
        }),
        reject_corrupt_write: strict,
        reject_unsafe_write: strict,
        sync_directory: seams.sync_directory,
        clock: seams.clock,
        ids: seams.ids,
        ..DataStoreOptions::default()
    };
    DataStore::at(SPENDING_FILE, default_spending_value(), root, options)
}

/// [`SpendingPersistence`] on a [`DataStore`]. With `strict`, a corrupt or unsafe file is an
/// error, never an empty ledger (`loadSpending`).
pub struct DataStoreSpendingPersistence {
    store: DataStore<Value>,
    strict: bool,
}

impl std::fmt::Debug for DataStoreSpendingPersistence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataStoreSpendingPersistence").finish_non_exhaustive()
    }
}

impl DataStoreSpendingPersistence {
    /// Over `store`.
    pub fn new(store: DataStore<Value>, strict: bool) -> Self {
        Self { store, strict }
    }

    fn load_checked(&self) -> Result<Option<Value>, String> {
        let value = self.store.load().map_err(|e| e.to_string())?;
        if self.strict
            && (self.store.loaded_from_corrupt_file().map_err(|e| e.to_string())?
                || self.store.loaded_from_unsafe_file().map_err(|e| e.to_string())?)
        {
            return Err("Saved spending data is unavailable. Restore the last valid backup.".into());
        }
        Ok(Some(value))
    }
}

impl SpendingPersistence for DataStoreSpendingPersistence {
    fn load(&self) -> Result<Option<Value>, String> {
        self.load_checked()
    }

    fn reload(&self) -> Result<Option<Value>, String> {
        self.store.reload().map_err(|e| e.to_string())?;
        self.load_checked()
    }

    fn save(&self, document: &SpendingDocument) -> Result<(), String> {
        self.store.save(document.to_value(), &|| true).map_err(|e: StoreError| e.to_string())
    }
}
