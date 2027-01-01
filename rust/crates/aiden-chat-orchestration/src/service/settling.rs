//! Runs that are over but whose host has not heard how they ended, or whose helpers still stop.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_runtime::{OutcomeKind, TerminalOutcome};
use aiden_json::Value;
use aiden_protocol::GenerationCancellationOrigin;

use super::{GenerationService, Live, Projector, lock};
use crate::generation::{GenerationContextTransform, generation_emergency_user_error};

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

/// What a run's reply is saved as. It is settled when the run ends, before its files are recorded:
/// a Stop that comes later is not the reply's, and the recording is not part of its time.
pub(super) struct RunEnded {
    /// What the person reads instead of a reply whose request had to be cut down too far.
    pub(super) emergency_error: Option<&'static str>,
    /// Why the run was stopped, if it was.
    pub(super) recorded_origin: Option<GenerationCancellationOrigin>,
    /// Whether the reply counts as stopped.
    pub(super) cancelled: bool,
    /// Why, as its reply says.
    pub(super) origin: Option<GenerationCancellationOrigin>,
    /// The timeline's status.
    pub(super) status: &'static str,
    /// What [`Projector::finish_timeline`] returned.
    pub(super) timeline: (Option<Value>, Value, usize),
}

impl GenerationService {
    pub(super) fn run_ended(
        &self,
        stream_id: &str,
        projector: &Projector,
        outcome: &TerminalOutcome,
        context_transform: &GenerationContextTransform,
    ) -> RunEnded {
        let emergency_error = (outcome.kind == OutcomeKind::Completed)
            .then(|| generation_emergency_user_error(Some(&context_transform.take_last_emergency_projection())))
            .flatten();
        let recorded_origin = lock(&self.0.live).get(stream_id).and_then(|live| *lock(&live.cancellation));
        // `wasCancelled`: a Stop accepted after the model finished, but before the run ended,
        // still stopped the turn. A failure is reported as one either way.
        let stopped_late = outcome.kind == OutcomeKind::Completed && emergency_error.is_none();
        let cancelled = outcome.kind == OutcomeKind::AppCancelled || (stopped_late && recorded_origin.is_some());
        let origin = cancelled.then(|| recorded_origin.unwrap_or(GenerationCancellationOrigin::UserStop));
        let origin_wire =
            origin.and_then(|o| aiden_json::to_value(&o).ok()).and_then(|v| v.as_str().map(str::to_owned));
        let status = match outcome.kind {
            _ if cancelled => "cancelled",
            OutcomeKind::Completed if emergency_error.is_none() => "completed",
            _ => "failed",
        };
        let timeline = projector.finish_timeline(status, origin_wire.as_deref());
        RunEnded { emergency_error, recorded_origin, cancelled, origin, status, timeline }
    }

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
