//! A run's [`CancelSignal`] as the token the hook runner races a hook's process against.

use aiden_agent_core::CancelSignal;
use tokio_util::sync::CancellationToken;

/// Cancelled with the run's signal, for as long as this is held. A stopped run may let go of it
/// before the hook answered, and the hook's process must end then too.
pub struct HookSignal {
    run: CancelSignal,
    token: CancellationToken,
    watch: tokio::task::JoinHandle<()>,
}

impl HookSignal {
    /// Follows `run`. Must be called on a tokio runtime.
    pub fn of(run: &CancelSignal) -> Self {
        let token = CancellationToken::new();
        if run.is_cancelled() {
            token.cancel();
        }
        let (signal, child) = (run.clone(), token.clone());
        let watch = tokio::spawn(async move {
            signal.cancelled().await;
            child.cancel();
        });
        Self { run: run.clone(), token, watch }
    }

    /// The token to pass to a dispatch.
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}

impl Drop for HookSignal {
    fn drop(&mut self) {
        self.watch.abort();
        if self.run.is_cancelled() {
            self.token.cancel();
        }
    }
}
