//! The quit fence (`main/process-quit-fence.ts`): once quitting can no longer be cancelled, no
//! service starts new work.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether this app's quit is committed. Clones share one fence; a committed fence never reopens.
///
/// One per app rather than one per process, because tests run several apps in one process.
#[derive(Debug, Clone, Default)]
pub struct QuitFence(Arc<AtomicBool>);

impl QuitFence {
    /// An open fence.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The quit is final: refuse new work from now on. Calling it again changes nothing.
    pub fn commit(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether the quit is final.
    #[must_use]
    pub fn is_committed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_clone_sees_the_commit_and_another_app_does_not() {
        let fence = QuitFence::new();
        let service = fence.clone();
        assert!(!service.is_committed());
        fence.commit();
        fence.commit();
        assert!(service.is_committed());
        assert!(!QuitFence::new().is_committed());
    }
}
