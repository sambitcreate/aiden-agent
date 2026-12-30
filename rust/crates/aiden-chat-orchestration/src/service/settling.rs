//! Runs that are over but whose host has not heard how they ended, or whose helpers still stop.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{GenerationService, Live, lock};

/// How many such runs there are.
#[derive(Clone, Default)]
pub(super) struct Unreported(Arc<AtomicUsize>);

/// A run between leaving the live ones and its host having heard how it ended, or its helpers
/// having stopped.
pub(super) struct Settling(Unreported);

impl Drop for Settling {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl GenerationService {
    /// Whether a run is still going, its end has not been handed to the sink yet, or its helpers
    /// have not stopped yet (`await chatBatch?.close()` before `settleRun`).
    pub fn has_unsettled_runs(&self) -> bool {
        // A starting turn first: one on its way to `live` is in both, never in neither.
        if !lock(&self.0.starting).is_empty() {
            return true;
        }
        let live = lock(&self.0.live);
        !live.is_empty() || self.0.settling.0.load(Ordering::SeqCst) > 0
    }

    /// Counts one run as unsettled until the guard goes.
    pub(super) fn settling(&self) -> Settling {
        self.0.settling.0.fetch_add(1, Ordering::SeqCst);
        Settling(self.0.settling.clone())
    }

    /// Takes `stream_id` out of the live runs to settle it. The run counts as unsettled until the
    /// guard goes, which must be after its end was emitted.
    pub(super) fn begin_settling(&self, stream_id: &str) -> (Settling, Option<Arc<Live>>) {
        let (settling, live) = {
            let mut live = lock(&self.0.live);
            (self.settling(), live.remove(stream_id))
        };
        if live.is_some() {
            self.continuation_ended(stream_id);
        }
        (settling, live)
    }

    /// Whether the settled turn of `stream_id` waits for [`Self::commit_visible_turn`], which marks
    /// its saved reply. A host marks the reply of any other run itself. It must not mark this one:
    /// what the commit still journals would come after the marker, and a fork cuts there.
    pub fn holds_visible_turn(&self, stream_id: &str) -> bool {
        lock(&self.0.pending_pi_turns).contains_key(stream_id)
    }
}
