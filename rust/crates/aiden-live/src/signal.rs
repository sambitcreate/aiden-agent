//! Minimal abort signal/controller used by the Live tools, app control, and approvals.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Inner {
    aborted: AtomicBool,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: Mutex<u64>,
    notify: tokio::sync::Notify,
}

/// A cancellation signal shared between callers and handlers.
#[derive(Clone)]
pub struct AbortSignal {
    inner: Arc<Inner>,
}

impl Default for AbortSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl AbortSignal {
    /// Creates a fresh, un-aborted signal.
    pub fn new() -> Self {
        Self { inner: Arc::new(Inner::default()) }
    }

    /// Whether the signal has been aborted.
    pub fn is_aborted(&self) -> bool {
        self.inner.aborted.load(Ordering::SeqCst)
    }

    /// Adds a listener run once when the signal aborts (immediately if already aborted).
    pub fn on_abort(&self, listener: impl Fn() + Send + Sync + 'static) {
        if self.is_aborted() {
            listener();
            return;
        }
        let id = {
            let mut next = self.inner.next_listener.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        let listener: Listener = Arc::new(listener);
        self.inner.listeners.lock().unwrap_or_else(|e| e.into_inner()).push((id, listener));
        // An abort between the check above and the push has already drained its listeners.
        if self.is_aborted() {
            self.run_listeners();
        }
    }

    /// Waits until the signal aborts.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.is_aborted() {
                return;
            }
            notified.await;
            if self.is_aborted() {
                return;
            }
        }
    }

    fn abort(&self) {
        if self.inner.aborted.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.notify.notify_waiters();
        self.run_listeners();
    }

    /// Runs every registered listener once, outside the lock.
    fn run_listeners(&self) {
        let listeners: Vec<Listener> =
            self.inner.listeners.lock().unwrap_or_else(|e| e.into_inner()).drain(..).map(|(_, l)| l).collect();
        for listener in listeners {
            listener();
        }
    }
}

/// A controller that owns an [`AbortSignal`].
#[derive(Clone, Default)]
pub struct AbortController {
    signal: AbortSignal,
}

impl AbortController {
    /// Creates a controller with a fresh signal.
    pub fn new() -> Self {
        Self { signal: AbortSignal::new() }
    }

    /// The controlled signal.
    pub fn signal(&self) -> AbortSignal {
        self.signal.clone()
    }

    /// Aborts the signal and runs its listeners once.
    pub fn abort(&self) {
        self.signal.abort();
    }
}
