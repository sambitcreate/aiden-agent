//! Token refreshes: one at a time for each server, and what is kept of one whose request is on its way.
//!
//! An authorization server that rotates refresh tokens takes the old one with the request. From then on
//! the tokens in the answer are the only sign-in there is, so whoever ends the process waits for them
//! first. Main does not.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

/// How long an ending process waits for tokens on their way.
pub const RENEWALS_AT_QUIT: Duration = Duration::from_secs(5);

/// The refreshes of one process, from their request until their tokens are saved.
#[derive(Debug, Default)]
pub struct Renewals {
    state: Mutex<State>,
    settled: Condvar,
}

#[derive(Debug, Default)]
struct State {
    open: usize,
    ended: bool,
}

/// One refresh. Dropped when its tokens are saved, or when it failed.
#[derive(Debug)]
pub struct Renewal<'a>(&'a Renewals);

impl Renewals {
    /// No refresh yet.
    pub const fn new() -> Self {
        Self { state: Mutex::new(State { open: 0, ended: false }), settled: Condvar::new() }
    }

    /// Announces a refresh that is about to be sent. `None` once the process ends: nothing would save its
    /// tokens.
    pub fn begin(&self) -> Option<Renewal<'_>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.ended {
            return None;
        }
        state.open += 1;
        Some(Renewal(self))
    }

    /// Sends no further refresh, and waits at most `limit` for those on their way. False when one still
    /// has no answer. Blocks.
    pub fn finish(&self, limit: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.ended = true;
        let waited = self.settled.wait_timeout_while(state, limit, |state| state.open > 0);
        waited.unwrap_or_else(PoisonError::into_inner).0.open == 0
    }
}

impl Drop for Renewal<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner).open -= 1;
        self.0.settled.notify_all();
    }
}

/// The per-server refresh locks of this process.
#[derive(Debug, Default)]
pub struct RefreshLocks {
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The refreshes on their way.
    pub renewals: Renewals,
}

impl RefreshLocks {
    /// The lock for one server.
    pub fn lock_for(&self, server_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(server_id.to_owned()).or_default())
    }

    /// Hold one server's refresh lock for `operation`.
    pub fn with<T>(&self, server_id: &str, operation: impl FnOnce() -> T) -> T {
        let lock = self.lock_for(server_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        operation()
    }
}
