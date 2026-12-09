//! Single-worker serialization lane with queued vs active cancellation
//! (`main/services/local-speech-lane.ts`).

use std::collections::VecDeque;

/// Unique handle for one enqueued item in [`LocalSpeechLane`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LaneTaskId(pub u64);

/// Error returned when a lane task is cancelled.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("On-device transcription was cancelled.")]
pub struct LaneAbortError;

struct LaneEntry {
    id: LaneTaskId,
    aborted: bool,
    cancel_active_fired: bool,
}

/// Serializes every consumer of the single local speech worker.
///
/// Cancelling a queued task removes only that task without touching the active one;
/// cancelling the active task triggers `on_cancel_active` once and lets queued work proceed.
#[derive(Default)]
pub struct LocalSpeechLane {
    next_id: u64,
    active: Option<LaneEntry>,
    queue: VecDeque<LaneEntry>,
}

impl LocalSpeechLane {
    /// Create an empty lane.
    #[must_use]
    pub const fn new() -> Self {
        Self { next_id: 0, active: None, queue: VecDeque::new() }
    }

    /// Enqueue a task. Returns `(id, started_immediately)`.
    pub fn enqueue(&mut self) -> (LaneTaskId, bool) {
        self.next_id += 1;
        let id = LaneTaskId(self.next_id);
        let entry = LaneEntry { id, aborted: false, cancel_active_fired: false };
        if self.active.is_none() {
            self.active = Some(entry);
            (id, true)
        } else {
            self.queue.push_back(entry);
            (id, false)
        }
    }

    /// Currently active task id, if any.
    #[must_use]
    pub fn active_id(&self) -> Option<LaneTaskId> {
        self.active.as_ref().map(|e| e.id)
    }

    /// Cancel `id`. Returns `true` if `id` was the active task and its `on_cancel_active`
    /// hook should fire now (at most once).
    pub fn cancel(&mut self, id: LaneTaskId) -> bool {
        if let Some(active) = self.active.as_mut()
            && active.id == id
        {
            active.aborted = true;
            if !active.cancel_active_fired {
                active.cancel_active_fired = true;
                return true;
            }
            return false;
        }
        if let Some(pos) = self.queue.iter().position(|e| e.id == id) {
            self.queue.remove(pos);
        }
        false
    }

    /// Whether `id` was aborted while active.
    #[must_use]
    pub fn is_aborted(&self, id: LaneTaskId) -> bool {
        self.active.as_ref().is_some_and(|e| e.id == id && e.aborted)
    }

    /// Finish the currently active task and promote the next non-aborted queued task, if any.
    pub fn complete_active(&mut self, id: LaneTaskId) -> Option<LaneTaskId> {
        if self.active.as_ref().is_some_and(|e| e.id == id) {
            self.active = self.queue.pop_front();
            self.active.as_ref().map(|e| e.id)
        } else {
            None
        }
    }
}
