//! `withCanonicalFileMutationQueue` (`main/services/coding-tool-edit.ts`): writes and edits of one
//! real file run one after the other, in the order they were called.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;

use super::check_aborted;
use crate::foreground::Gate;
use crate::seam::ToolError;

const CANCELLED: &str = "File mutation cancelled.";

/// The calls on each file: the first one runs, the others wait.
type Queues = HashMap<String, VecDeque<Arc<Gate>>>;

static QUEUES: LazyLock<Mutex<Queues>> = LazyLock::new(Mutex::default);

fn queues() -> MutexGuard<'static, Queues> {
    QUEUES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Two spellings of one file share a queue where the filesystem ignores case.
fn queue_key(canonical: &Path) -> String {
    let path = canonical.to_string_lossy();
    if cfg!(target_os = "macos") { path.to_lowercase() } else { path.into_owned() }
}

/// A call's place in a queue. Leaving it, however the call ended, lets the next one run.
struct Turn {
    key: String,
    gate: Arc<Gate>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut queues = queues();
        let Some(queue) = queues.get_mut(&self.key) else { return };
        queue.retain(|gate| !Arc::ptr_eq(gate, &self.gate));
        match queue.front() {
            Some(next) => next.open(),
            None => {
                queues.remove(&self.key);
            }
        }
    }
}

/// Runs `operation` once every earlier call on `canonical` has ended. A call cancelled while it
/// waits returns at once and leaves the others in their order.
pub(super) fn with_file_mutation_queue<T>(
    canonical: &Path,
    signal: Option<&AbortSignal>,
    operation: impl FnOnce() -> Result<T, ToolError>,
) -> Result<T, ToolError> {
    check_aborted(signal, CANCELLED)?;
    let turn = Turn { key: queue_key(canonical), gate: Arc::new(Gate::default()) };
    {
        let mut queues = queues();
        let queue = queues.entry(turn.key.clone()).or_default();
        queue.push_back(Arc::clone(&turn.gate));
        if queue.len() == 1 {
            turn.gate.open();
        }
    }
    let wake = Arc::clone(&turn.gate);
    let listener = signal.map(move |signal| signal.add_listener(move || wake.notify()));
    while !turn.gate.is_open() && !signal.is_some_and(AbortSignal::aborted) {
        turn.gate.wait(Duration::from_millis(20));
    }
    if let (Some(signal), Some(listener)) = (signal, listener) {
        signal.remove_listener(listener);
    }
    check_aborted(signal, CANCELLED)?;
    operation()
}
