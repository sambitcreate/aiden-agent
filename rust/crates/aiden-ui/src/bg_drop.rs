//! Lightweight off-UI-thread background drop queue (`W4-3`).
//!
//! Dropping large decoded image buffers, syntax/diff tables, or evicted transcript payloads on the
//! UI thread can cause frame-time spikes inside the allocator. [`drop_off_ui`] moves owned values
//! to either an installed host blocking pool (e.g., the desktop's existing Tokio blocking pool via
//! [`install_dispatcher`]) or a lazy fallback worker thread that spawns **zero threads while idle**
//! and exits automatically after a brief idle window.

use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

/// Host-provided sink for background drops (e.g., `runtime.spawn_blocking(move || drop(item))`).
pub type DropDispatcher = Arc<dyn Fn(Box<dyn Any + Send>) + Send + Sync>;

/// How long the lazy fallback worker waits for another drop before exiting cleanly.
const FALLBACK_IDLE_TIMEOUT: Duration = Duration::from_secs(2);

static DISPATCHER: OnceLock<DropDispatcher> = OnceLock::new();
static FALLBACK_TX: Mutex<Option<Sender<Box<dyn Any + Send>>>> = Mutex::new(None);
static DISPATCHED_COUNT: AtomicU64 = AtomicU64::new(0);
static FALLBACK_SPAWNS: AtomicU64 = AtomicU64::new(0);

/// Installs the process-wide off-UI drop dispatcher (typically the desktop's existing Tokio
/// blocking pool). Returns `true` if installed, or `false` if a dispatcher was already registered.
pub fn install_dispatcher(dispatcher: DropDispatcher) -> bool {
    DISPATCHER.set(dispatcher).is_ok()
}

/// Number of payloads handed to the off-UI drop path (diagnostics & tests).
#[must_use]
pub fn dispatched_count() -> u64 {
    DISPATCHED_COUNT.load(Ordering::Relaxed)
}

/// Number of times the lazy fallback thread was spawned (remains `0` when idle or when a host
/// dispatcher is installed).
#[must_use]
pub fn fallback_thread_spawns() -> u64 {
    FALLBACK_SPAWNS.load(Ordering::Relaxed)
}

/// Moves a boxed `Send` payload off the calling thread so its `Drop` runs in the background.
pub fn drop_boxed_off_ui(item: Box<dyn Any + Send>) {
    DISPATCHED_COUNT.fetch_add(1, Ordering::Relaxed);
    if let Some(dispatcher) = DISPATCHER.get() {
        dispatcher(item);
        return;
    }
    send_to_fallback(item);
}

/// Moves `value` off the calling thread so its `Drop` runs in the background.
pub fn drop_off_ui<T: Send + 'static>(value: T) {
    if std::mem::size_of::<T>() == 0 || !std::mem::needs_drop::<T>() {
        drop(value);
        return;
    }
    drop_boxed_off_ui(Box::new(value));
}

/// Moves a non-empty `Vec<T>` off the calling thread in one send; empty vectors do zero work and
/// spawn no threads.
pub fn drop_if_nonempty_off_ui<T: Send + 'static>(items: Vec<T>) {
    if items.is_empty() && items.capacity() == 0 {
        return;
    }
    drop_boxed_off_ui(Box::new(items));
}

fn send_to_fallback(mut item: Box<dyn Any + Send>) {
    let mut slot = FALLBACK_TX.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(tx) = slot.as_ref() {
        match tx.send(item) {
            Ok(()) => return,
            Err(err) => item = err.0,
        }
    }
    // Either no worker is running or the previous worker exited after its idle timeout; spawn one
    // lazily and send the pending item directly.
    let (tx, rx) = mpsc::channel::<Box<dyn Any + Send>>();
    let spawn = std::thread::Builder::new().name("aiden-bg-drop".to_owned()).spawn(move || {
        loop {
            match rx.recv_timeout(FALLBACK_IDLE_TIMEOUT) {
                Ok(payload) => drop(payload),
                Err(RecvTimeoutError::Timeout) => {
                    // Detach under the lock so no sender races against exit, but drop any
                    // drained payloads strictly *after* releasing `FALLBACK_TX`.
                    let drained = {
                        let mut guard = FALLBACK_TX.lock().unwrap_or_else(PoisonError::into_inner);
                        let mut pending = Vec::new();
                        while let Ok(payload) = rx.try_recv() {
                            pending.push(payload);
                        }
                        *guard = None;
                        pending
                    };
                    drop(drained);
                    return;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    match spawn {
        Ok(_handle) => {
            FALLBACK_SPAWNS.fetch_add(1, Ordering::Relaxed);
            // Send only fails if the thread panicked immediately; dropping `item` safely is fine.
            drop(tx.send(item));
            *slot = Some(tx);
        }
        Err(_) => {
            // Thread creation failed (e.g. OS resource limit): fall back to dropping inline.
            drop(item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc as std_mpsc;
    use std::thread::ThreadId;

    struct TrackDrop {
        tx: std_mpsc::Sender<ThreadId>,
    }

    impl Drop for TrackDrop {
        fn drop(&mut self) {
            let _sent = self.tx.send(std::thread::current().id());
        }
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn empty_vec_does_not_dispatch_or_spawn() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let before_count = dispatched_count();
        let before_spawns = fallback_thread_spawns();
        drop_if_nonempty_off_ui(Vec::<Vec<u8>>::new());
        assert_eq!(dispatched_count(), before_count);
        assert_eq!(fallback_thread_spawns(), before_spawns);
    }

    #[test]
    fn drop_off_ui_runs_drop_on_background_thread() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let caller = std::thread::current().id();
        let (tx, rx) = std_mpsc::channel();
        drop_off_ui(TrackDrop { tx });
        let dropper = rx.recv_timeout(Duration::from_secs(2)).expect("background drop completes");
        assert_ne!(dropper, caller, "Drop must run off the calling UI thread");
    }

    #[test]
    fn drop_if_nonempty_off_ui_frees_nonempty_batch_off_thread() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let caller = std::thread::current().id();
        let (tx, rx) = std_mpsc::channel();
        drop_if_nonempty_off_ui(vec![TrackDrop { tx }]);
        let dropper = rx.recv_timeout(Duration::from_secs(2)).expect("batch drop completes");
        assert_ne!(dropper, caller);
    }
}
