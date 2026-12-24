//! A cooperative cancellation flag with a reason (`AbortSignal` + `AbortController`), shared by
//! the OAuth operation gate, the loopback listener and the provider.

use std::sync::{Arc, Mutex, PoisonError};

use crate::session::McpOAuthCancelledError;

/// Runs once, with the reason, when a signal aborts.
type AbortListener = Box<dyn FnOnce(AbortReason) + Send>;

/// Why a signal was aborted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbortReason {
    /// The user cancelled the sign-in (`McpOAuthCancelledError`).
    Cancelled,
    /// Another sign-in for the same server committed first (`completedElsewhere`).
    CompletedElsewhere,
    /// Any other reason, as its message.
    Message(String),
}

impl AbortReason {
    /// The message the reason reads as.
    pub fn message(&self) -> &str {
        match self {
            Self::Cancelled => "Sign-in was cancelled.",
            Self::CompletedElsewhere => "Sign-in completed in another window.",
            Self::Message(message) => message,
        }
    }

    /// The error a cancelled sign-in reports.
    pub fn into_error(self) -> Box<dyn std::error::Error + Send + Sync> {
        match self {
            Self::Cancelled => Box::new(McpOAuthCancelledError { completed_elsewhere: false }),
            Self::CompletedElsewhere => Box::new(McpOAuthCancelledError { completed_elsewhere: true }),
            Self::Message(message) => Box::new(std::io::Error::other(message)),
        }
    }
}

#[derive(Default)]
struct SignalInner {
    aborted: Mutex<bool>,
    reason: Mutex<Option<AbortReason>>,
    listeners: Mutex<Vec<AbortListener>>,
}

impl std::fmt::Debug for SignalInner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SignalInner").field("reason", &self.reason).finish_non_exhaustive()
    }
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
        *self.0.reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason.clone());
        *aborted = true;
        let listeners = std::mem::take(&mut *self.0.listeners.lock().unwrap_or_else(PoisonError::into_inner));
        drop(aborted);
        for listener in listeners {
            listener(reason.clone());
        }
    }

    /// `addEventListener("abort", …, { once: true })`: run `listener` when this aborts, on the
    /// aborting thread; at once when it already has.
    pub fn on_abort(&self, listener: impl FnOnce(AbortReason) + Send + 'static) {
        let aborted = self.0.aborted.lock().unwrap_or_else(PoisonError::into_inner);
        if *aborted {
            drop(aborted);
            listener(self.reason().unwrap_or(AbortReason::Cancelled));
            return;
        }
        self.0.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(Box::new(listener));
    }

    /// Whether `other` is a clone of this signal.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
}
