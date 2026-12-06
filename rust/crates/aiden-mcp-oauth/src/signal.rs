//! A cooperative cancellation flag with a reason (`AbortSignal` + `AbortController`), shared by
//! the OAuth operation gate, the loopback listener and the provider.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

/// Why a signal was aborted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbortReason {
    /// The user cancelled the sign-in (`McpOAuthCancelledError`).
    Cancelled,
    /// Any other reason, as its message.
    Message(String),
}

impl AbortReason {
    /// The message the reason reads as.
    pub fn message(&self) -> &str {
        match self {
            Self::Cancelled => "Sign-in was cancelled.",
            Self::Message(message) => message,
        }
    }

    /// The error a cancelled sign-in reports.
    pub fn into_error(self) -> Box<dyn std::error::Error + Send + Sync> {
        match self {
            Self::Cancelled => Box::new(crate::session::McpOAuthCancelledError),
            Self::Message(message) => Box::new(std::io::Error::other(message)),
        }
    }
}

#[derive(Debug, Default)]
struct SignalInner {
    aborted: Mutex<bool>,
    reason: Mutex<Option<AbortReason>>,
    changed: Condvar,
}

/// `AbortSignal`: clones share one flag.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal(Arc<SignalInner>);

impl AbortSignal {
    /// A signal that is not aborted.
    pub fn new() -> Self {
        Self::default()
    }

    /// Abort with `reason`. The first reason wins, as `AbortController.abort()`.
    pub fn abort(&self, reason: AbortReason) {
        let mut aborted = self.0.aborted.lock().unwrap_or_else(PoisonError::into_inner);
        if *aborted {
            return;
        }
        *self.0.reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
        *aborted = true;
        drop(aborted);
        self.0.changed.notify_all();
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        *self.0.aborted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `signal.reason`, when aborted.
    pub fn reason(&self) -> Option<AbortReason> {
        if !self.is_aborted() {
            return None;
        }
        self.0.reason.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `signal.throwIfAborted()`: the reason when aborted.
    pub fn check(&self) -> Result<(), AbortReason> {
        if self.is_aborted() {
            return Err(self.reason().unwrap_or(AbortReason::Cancelled));
        }
        Ok(())
    }

    /// Block until aborted or `timeout` elapses; `Err(reason)` once aborted.
    pub fn wait(&self, timeout: Duration) -> Result<(), AbortReason> {
        let mut aborted = self.0.aborted.lock().unwrap_or_else(PoisonError::into_inner);
        if *aborted {
            drop(aborted);
            return Err(self.reason().unwrap_or(AbortReason::Cancelled));
        }
        // `wait_timeout_while` absorbs spurious wakeups, so only an abort or the deadline ends it.
        let (guard, _) = self
            .0
            .changed
            .wait_timeout_while(aborted, timeout, |aborted| !*aborted)
            .unwrap_or_else(PoisonError::into_inner);
        aborted = guard;
        if *aborted {
            drop(aborted);
            return Err(self.reason().unwrap_or(AbortReason::Cancelled));
        }
        Ok(())
    }
}
