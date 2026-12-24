//! One profile's operation ledger: every Remote service of a host replays the same recorded
//! requests and writes the same file, as TS hands one `idempotency` and one `persistIdempotency`
//! to all of them.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::Clock;
use aiden_remote_crypto::RandomSource;

use super::contract::{IdempotencyLedger, LedgerOptions};
use super::durable::{DurableOwner, PersistLedger};
use super::store::{OPERATIONS_FILE, SERVER_OPERATIONS_FILE, open_operation_ledger_file};
use crate::error::{HostError, HostResult};
use crate::util::b64url;

/// An opened ledger and its writer. Clones share both.
#[derive(Clone)]
pub struct OperationLedger {
    /// The requests this host has handled.
    pub ledger: IdempotencyLedger,
    /// Writes the ledger as it is at the time of the write.
    pub persist: PersistLedger,
}

impl OperationLedger {
    fn open(root: PathBuf, file_name: &str, compact: bool, options: LedgerOptions) -> HostResult<Self> {
        let (store, ledger) = open_operation_ledger_file(root, file_name, compact, options)?;
        let store = Arc::new(Mutex::new(store));
        let recorded = ledger.clone();
        let write = Arc::new(move || {
            // The snapshot is taken with the file held, so a slower write never puts back an
            // older ledger over a newer one.
            let store = store.lock().unwrap_or_else(PoisonError::into_inner);
            let snapshot = recorded.snapshot().map_err(|code| HostError::msg(code.as_str()))?;
            store.save(snapshot, &|| true).map_err(|error| HostError::msg(error.to_string()))
        });
        let persist: PersistLedger = Arc::new(move |_| {
            let write = Arc::clone(&write);
            Box::pin(async move {
                if tokio::runtime::Handle::try_current().is_err() {
                    return write();
                }
                tokio::task::spawn_blocking(move || write()).await.map_err(|error| HostError::msg(error.to_string()))?
            })
        });
        Ok(Self { ledger, persist })
    }

    /// The owner one Remote service runs its requests through.
    pub fn owner(&self, not_prepared: &str, unrecorded: &str) -> DurableOwner {
        DurableOwner::new(self.ledger.clone(), Some(Arc::clone(&self.persist)), not_prepared, unrecorded)
    }
}

/// The profile's ledger, opened by whichever Remote service asks first and then shared.
///
/// A file that cannot be restored is left as it is and every caller hears why; the next call reads
/// it again (TS `openAidenRemoteOperationLedger` runs once per attempt to serve).
pub struct ProfileOperations {
    root: PathBuf,
    file_name: &'static str,
    compact: bool,
    options: LedgerOptions,
    opened: Mutex<Option<OperationLedger>>,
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
        Self { root, file_name, compact, options, opened: Mutex::new(None) }
    }

    /// The shared ledger.
    pub fn open(&self) -> HostResult<OperationLedger> {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ledger) = opened.as_ref() {
            return Ok(ledger.clone());
        }
        let ledger = OperationLedger::open(self.root.clone(), self.file_name, self.compact, self.options.clone())?;
        *opened = Some(ledger.clone());
        Ok(ledger)
    }

    /// The shared ledger, or one that refuses every request while the file cannot be restored: a
    /// request that might have run before is never run again on a guess.
    pub fn open_or_refuse(&self) -> OperationLedger {
        self.open().unwrap_or_else(|error| {
            let reason = error.to_string();
            eprintln!("aiden: the Remote operations ledger could not be restored: {reason}");
            OperationLedger {
                ledger: IdempotencyLedger::empty(self.options.clone()),
                persist: Arc::new(move |_| {
                    let refused = HostError::msg(reason.clone());
                    Box::pin(async move { Err(refused) })
                }),
            }
        })
    }
}
