//! `AbortController` and `AbortSignal` for image requests: sync to raise and check, async to wait
//! on, with the reason the user's Stop, quit or a timeout gave.

use std::sync::{Arc, OnceLock};

use tokio_util::sync::CancellationToken;

/// Why a signal was raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbortReason {
    /// `abort()` without a reason.
    Default,
    /// `abort("…")`.
    Message(String),
    /// `AbortSignal.timeout`.
    Timeout,
}

/// The error of work stopped by a signal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("This operation was aborted")]
pub struct AbortError {
    /// Why.
    pub reason: AbortReason,
}

#[derive(Debug, Default)]
struct Source {
    token: CancellationToken,
    reason: OnceLock<AbortReason>,
}

/// `AbortController`.
#[derive(Debug, Clone, Default)]
pub struct AbortController(Arc<Source>);

impl AbortController {
    /// A controller whose signal is not raised.
    pub fn new() -> Self {
        Self::default()
    }

    /// `controller.abort()`.
    pub fn abort(&self) {
        self.abort_with(AbortReason::Default);
    }

    /// `controller.abort(reason)`. Only the first reason counts.
    pub fn abort_with(&self, reason: AbortReason) {
        if self.0.reason.set(reason).is_ok() {
            self.0.token.cancel();
        }
    }

    /// `controller.signal`.
    pub fn signal(&self) -> AbortSignal {
        AbortSignal { sources: vec![Arc::clone(&self.0)] }
    }
}

/// `AbortSignal`: raised once any of its controllers is.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal {
    sources: Vec<Arc<Source>>,
}

impl AbortSignal {
    /// A signal nothing raises.
    pub fn never() -> Self {
        Self::default()
    }

    /// `AbortSignal.any([self, other])`.
    #[must_use]
    pub fn or(&self, other: &Self) -> Self {
        Self { sources: self.sources.iter().chain(&other.sources).cloned().collect() }
    }

    /// `signal.reason`, when raised.
    pub fn reason(&self) -> Option<AbortReason> {
        self.sources.iter().find_map(|source| source.reason.get().cloned())
    }

    /// `signal.aborted`.
    pub fn aborted(&self) -> bool {
        self.sources.iter().any(|source| source.reason.get().is_some())
    }

    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> Result<(), AbortError> {
        self.reason().map_or(Ok(()), |reason| Err(AbortError { reason }))
    }

    /// Resolves once raised; pending for ever when nothing raises it.
    pub async fn cancelled(&self) {
        if self.sources.is_empty() {
            return std::future::pending().await;
        }
        let waits = self.sources.iter().map(|source| Box::pin(source.token.cancelled()));
        futures_util::future::select_all(waits).await;
    }

    /// `work`, or the abort if it comes first.
    pub async fn race<T>(&self, work: impl Future<Output = T>) -> Result<T, AbortError> {
        tokio::select! {
            biased;
            () = self.cancelled() => Err(AbortError { reason: self.reason().unwrap_or(AbortReason::Default) }),
            value = work => Ok(value),
        }
    }
}

/// `AbortSignal.timeout(ms)`: raised with [`AbortReason::Timeout`] after `limit`, for as long as
/// this is held. Needs a tokio runtime.
#[derive(Debug)]
pub struct TimeoutSignal {
    signal: AbortSignal,
    timer: tokio::task::JoinHandle<()>,
}

impl TimeoutSignal {
    /// Start the timer.
    pub fn after(limit: std::time::Duration) -> Self {
        let controller = AbortController::new();
        let signal = controller.signal();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            controller.abort_with(AbortReason::Timeout);
        });
        Self { signal, timer }
    }

    /// The signal.
    pub const fn signal(&self) -> &AbortSignal {
        &self.signal
    }
}

impl Drop for TimeoutSignal {
    fn drop(&mut self) {
        self.timer.abort();
    }
}
