//! Port of `main/services/shortcut-transaction-core.ts`: runtime-backed settings transactions
//! run one at a time from their first read through persistence and any rollback, so a failed
//! older write never overwrites a newer runtime state.

use std::sync::{Condvar, Mutex, PoisonError};

/// `ShortcutPersistenceRollbackError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutPersistenceRollbackError {
    pub persistence_error: String,
    pub rollback_error: String,
}

impl std::fmt::Display for ShortcutPersistenceRollbackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Settings could not be saved ({}), and the previous shortcuts could not be restored ({}). Restart Aiden before changing shortcuts again.",
            self.persistence_error, self.rollback_error
        )
    }
}

/// Why a transaction failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransactionError {
    /// A step failed (the persistence error after a successful rollback, or a read, prepare or
    /// apply error).
    Failed(String),
    /// Persistence and the rollback both failed.
    Rollback(ShortcutPersistenceRollbackError),
}

impl std::fmt::Display for TransactionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(message) => f.write_str(message),
            Self::Rollback(error) => error.fmt(f),
        }
    }
}

/// What `prepare` returns.
pub struct Prepared<State, Value> {
    pub next: State,
    pub persist: Box<dyn FnOnce() -> Result<(), String> + Send>,
    pub value: Value,
}

/// `createShortcutTransactionQueue`: one transaction at a time, in arrival order. TS chains
/// promises (`tail = tail.then(operation)`), which is strictly first come, first served; a
/// mutex wakes waiters in no set order, so each caller takes a ticket and waits for its turn.
#[derive(Debug, Default)]
pub struct ShortcutTransactionQueue {
    /// (next ticket to hand out, ticket being served).
    tickets: Mutex<(u64, u64)>,
    turn: Condvar,
}

/// Serves the next ticket when the running operation ends, however it ends.
struct Turn<'a>(&'a ShortcutTransactionQueue);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut tickets = self.0.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        tickets.1 += 1;
        self.0.turn.notify_all();
    }
}

impl ShortcutTransactionQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// `run`: `operation` alone on the queue, after every operation that arrived before it.
    pub fn run<R>(&self, operation: impl FnOnce() -> R) -> R {
        let mut tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        let ticket = tickets.0;
        tickets.0 += 1;
        while tickets.1 != ticket {
            tickets = self.turn.wait(tickets).unwrap_or_else(PoisonError::into_inner);
        }
        drop(tickets);
        let _turn = Turn(self);
        operation()
    }

    /// Operations running or waiting now (tests and diagnostics).
    pub fn pending(&self) -> u64 {
        let tickets = self.tickets.lock().unwrap_or_else(PoisonError::into_inner);
        tickets.0 - tickets.1
    }

    /// `transact({ read, prepare, apply })`.
    pub fn transact<State: Clone, Applied, Value>(
        &self,
        read: impl FnOnce() -> Result<State, String>,
        prepare: impl FnOnce(&State) -> Result<Prepared<State, Value>, String>,
        mut apply: impl FnMut(&State) -> Result<Applied, String>,
    ) -> Result<(Applied, Value), TransactionError> {
        self.run(|| {
            let previous = read().map_err(TransactionError::Failed)?;
            let prepared = prepare(&previous).map_err(TransactionError::Failed)?;
            let applied = apply(&prepared.next).map_err(TransactionError::Failed)?;
            if let Err(error) = (prepared.persist)() {
                if let Err(rollback_error) = apply(&previous) {
                    return Err(TransactionError::Rollback(ShortcutPersistenceRollbackError {
                        persistence_error: error,
                        rollback_error,
                    }));
                }
                return Err(TransactionError::Failed(error));
            }
            Ok((applied, prepared.value))
        })
    }
}
