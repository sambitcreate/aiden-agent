//! The running child session, where its own tools, hooks and event listener can reach it.
//!
//! The session owns those tools and listeners, so a strong reference kept in one of them would
//! keep every finished helper alive: its messages, its model runtime and the app's stores behind
//! it. They hold this slot instead, and the run empties it when it ends.

use std::sync::{Arc, Mutex, PoisonError};

use super::SubagentChildSession;

pub(super) type ChildSlot = Arc<Mutex<Option<Arc<dyn SubagentChildSession>>>>;

/// Empties the slot when the run ends, on every path out of it (a dropped run too).
#[derive(Default)]
pub(super) struct LiveChild(ChildSlot);

impl LiveChild {
    pub(super) fn slot(&self) -> ChildSlot {
        Arc::clone(&self.0)
    }
}

impl Drop for LiveChild {
    fn drop(&mut self) {
        // The session is dropped after the lock is released: its teardown may look here again.
        let ended = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(ended);
    }
}

/// Cancels the session in `slot`, with the reason that stopped it when there is one.
pub(super) fn cancel(slot: &ChildSlot, reason: Option<&str>) {
    let child = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
    match (child, reason) {
        (Some(child), Some(reason)) => child.cancel_with_reason(reason),
        (Some(child), None) => child.cancel(),
        (None, _) => {}
    }
}
