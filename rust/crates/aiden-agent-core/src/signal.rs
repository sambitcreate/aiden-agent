//! A run's cancellation, as an opaque handle (the APIs feature crates see carry no tokio types).

use tokio_util::sync::CancellationToken;

/// `AbortSignal` of one run.
#[derive(Debug, Clone, Default)]
pub struct CancelSignal(CancellationToken);

impl CancelSignal {
    /// A live signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// `abort()`.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// `signal.aborted`.
    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }

    /// Resolves once cancelled.
    pub async fn cancelled(&self) {
        self.0.cancelled().await;
    }

    /// A signal cancelled with this one (and on its own).
    pub fn child(&self) -> Self {
        Self(self.0.child_token())
    }
}
