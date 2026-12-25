//! One profile's operation ledger: every Remote service of a host replays the same recorded
//! requests and writes the same file, as TS hands one `idempotency` and one `persistIdempotency`
//! to all of them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::Clock;
use aiden_fs::store::DataStore;
use aiden_json::Value;
use aiden_remote_crypto::RandomSource;

use super::contract::{IdempotencyLedger, LedgerOptions};
use super::durable::{DurableOwner, PersistLedger};
use super::store::{OPERATIONS_FILE, SERVER_OPERATIONS_FILE, open_operation_ledger_file};
use crate::error::{HostError, HostResult};
use crate::util::b64url;

/// A ledger and its writer. Clones share both.
#[derive(Clone)]
pub struct OperationLedger {
    /// The requests this host has handled.
    pub ledger: IdempotencyLedger,
    /// Writes the ledger as it is at the time of the write.
    pub persist: PersistLedger,
}

impl OperationLedger {
    /// The owner one Remote service runs its requests through.
    pub fn owner(&self, not_prepared: &str, unrecorded: &str) -> DurableOwner {
        DurableOwner::new(self.ledger.clone(), Some(Arc::clone(&self.persist)), not_prepared, unrecorded)
    }
}

/// The ledger's file, read by whoever needs it first.
struct LedgerFile {
    root: PathBuf,
    file_name: &'static str,
    compact: bool,
    options: LedgerOptions,
    /// `None` until the file could be read.
    store: Mutex<Option<DataStore<Value>>>,
    /// Whether it was: asked before every request, which must not wait for a write.
    read: AtomicBool,
}

impl LedgerFile {
    /// Reads the file into `ledger`, once.
    fn read_into(&self, ledger: &IdempotencyLedger) -> HostResult<()> {
        if self.read.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        if store.is_none() {
            let (opened, saved) =
                open_operation_ledger_file(self.root.clone(), self.file_name, self.compact, self.options.clone())?;
            ledger.adopt(&saved);
            *store = Some(opened);
            self.read.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn write(&self, ledger: &IdempotencyLedger) -> HostResult<()> {
        // The snapshot is taken with the file held, so a slower write never puts back an older
        // ledger over a newer one.
        let store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        let store = store.as_ref().ok_or_else(|| HostError::msg("The saved Remote requests have not been read."))?;
        let snapshot = ledger.snapshot().map_err(|code| HostError::msg(code.as_str()))?;
        store.save(snapshot, &|| true).map_err(|error| HostError::msg(error.to_string()))
    }
}

/// The profile's ledger, read by whichever Remote service asks first and then shared.
///
/// A file that cannot be restored is left as it is and every caller hears why; the next call or
/// request reads it again (TS `openAidenRemoteOperationLedger` runs once per attempt to serve).
pub struct ProfileOperations {
    file: Arc<LedgerFile>,
    shared: OperationLedger,
}

impl ProfileOperations {
    /// The desktop's `aiden-remote-operations-v1.json`.
    pub fn desktop(user_data: impl Into<PathBuf>, clock: Arc<dyn Clock>, random: Arc<dyn RandomSource>) -> Self {
        Self::named(user_data.into(), OPERATIONS_FILE, false, clock, random)
    }

    /// `aiden serve`'s `remote-operations.json`.
    pub fn server(agent_dir: impl Into<PathBuf>, clock: Arc<dyn Clock>, random: Arc<dyn RandomSource>) -> Self {
        Self::named(agent_dir.into(), SERVER_OPERATIONS_FILE, true, clock, random)
    }

    fn named(
        root: PathBuf,
        file_name: &'static str,
        compact: bool,
        clock: Arc<dyn Clock>,
        random: Arc<dyn RandomSource>,
    ) -> Self {
        let options = LedgerOptions::new(
            Arc::new(move || clock.now_ms()),
            Arc::new(move || format!("op_{}", random.bytes(24).map(|bytes| b64url(&bytes)).unwrap_or_default())),
        );
        let (store, read) = (Mutex::new(None), AtomicBool::new(false));
        let file = Arc::new(LedgerFile { root, file_name, compact, options, store, read });
        let mut ledger = IdempotencyLedger::empty(file.options.clone());
        let unread = Arc::clone(&file);
        ledger.ready = Some(Arc::new(move |ledger| unread.read_into(ledger).is_ok()));
        let (written, recorded) = (Arc::clone(&file), ledger.clone());
        let persist: PersistLedger = Arc::new(move |_| {
            let (file, ledger) = (Arc::clone(&written), recorded.clone());
            Box::pin(async move {
                if tokio::runtime::Handle::try_current().is_err() {
                    return file.write(&ledger);
                }
                tokio::task::spawn_blocking(move || file.write(&ledger))
                    .await
                    .map_err(|error| HostError::msg(error.to_string()))?
            })
        });
        Self { file, shared: OperationLedger { ledger, persist } }
    }

    /// The shared ledger, with everything the file holds.
    pub fn open(&self) -> HostResult<OperationLedger> {
        self.file.read_into(&self.shared.ledger)?;
        Ok(self.shared.clone())
    }

    /// The shared ledger, also while the file cannot be restored. Until it can, every request is
    /// refused: one that might have run before is never run again on a guess.
    pub fn open_or_refuse(&self) -> OperationLedger {
        if let Err(error) = self.open() {
            eprintln!("aiden: the Remote operations ledger could not be restored: {error}");
        }
        self.shared.clone()
    }
}
