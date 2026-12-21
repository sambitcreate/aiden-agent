//! Per-guest background throttling lease manager (`main/services/browser/background-throttling.ts`).
//!
//! Ownership is per guest, but the host window's compositor throttling is also disabled while ANY
//! guest owns an exception. Keep leases scoped to active operations; recording intentionally
//! retains this window-wide exception until it stops.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Guest web contents target whose background throttling can be toggled.
pub trait BackgroundThrottlingTarget: Send + Sync {
    /// Whether the underlying guest/page has been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Enable (`true`) or disable (`false`) background throttling.
    fn set_background_throttling(&self, enabled: bool);
}

type Listener = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct SignalState {
    aborted: bool,
    listeners: Vec<(u64, Listener)>,
}

/// An `AbortSignal` whose `abort` listeners run synchronously, like the DOM's
/// (`signal.addEventListener("abort", release, { once: true })`).
#[derive(Clone, Default)]
pub struct ThrottlingAbortSignal {
    state: Arc<Mutex<SignalState>>,
}

impl std::fmt::Debug for ThrottlingAbortSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThrottlingAbortSignal").field("aborted", &self.is_aborted()).finish()
    }
}

static NEXT_LISTENER: AtomicU64 = AtomicU64::new(1);

impl ThrottlingAbortSignal {
    /// A live signal (`new AbortController().signal`).
    pub fn new() -> Self {
        Self::default()
    }

    /// `controller.abort()`: marks the signal aborted and runs each listener once, synchronously.
    pub fn abort(&self) {
        let listeners = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.aborted {
                return;
            }
            state.aborted = true;
            std::mem::take(&mut state.listeners)
        };
        for (_, listener) in listeners {
            listener();
        }
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).aborted
    }

    fn add_listener(&self, listener: Listener) -> u64 {
        let id = NEXT_LISTENER.fetch_add(1, Ordering::Relaxed);
        self.state.lock().unwrap_or_else(PoisonError::into_inner).listeners.push((id, listener));
        id
    }

    fn remove_listener(&self, id: u64) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).listeners.retain(|(other, _)| *other != id);
    }
}

struct Inner<T> {
    target: T,
    /// Live releases, in acquisition order (TS `Set<() => void>`).
    active: Mutex<Vec<u64>>,
    next_id: AtomicU64,
}

/// Ref-counted background throttling exception manager (`BrowserBackgroundThrottling`).
pub struct BrowserBackgroundThrottling<T: BackgroundThrottlingTarget + 'static> {
    inner: Arc<Inner<T>>,
    releases: Arc<Mutex<Vec<(u64, Listener)>>>,
}

impl<T: BackgroundThrottlingTarget + 'static> BrowserBackgroundThrottling<T> {
    /// Create a manager wrapping `target`.
    pub fn new(target: T) -> Self {
        Self {
            inner: Arc::new(Inner { target, active: Mutex::new(Vec::new()), next_id: AtomicU64::new(1) }),
            releases: Arc::default(),
        }
    }

    /// Borrow the underlying target.
    pub fn target(&self) -> &T {
        &self.inner.target
    }

    /// `acquire(signal?)`: disables background throttling while held; returns an idempotent
    /// release. An abort of `signal` releases synchronously.
    pub fn acquire(&self, signal: Option<&ThrottlingAbortSignal>) -> Arc<dyn Fn() + Send + Sync> {
        if signal.is_some_and(ThrottlingAbortSignal::is_aborted) || self.inner.target.is_destroyed() {
            return Arc::new(|| {});
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        {
            let mut active = self.inner.active.lock().unwrap_or_else(PoisonError::into_inner);
            if active.is_empty() {
                self.inner.target.set_background_throttling(false);
            }
            active.push(id);
        }
        let listener_id = Arc::new(Mutex::new(None::<u64>));
        let release: Listener = {
            let inner = Arc::clone(&self.inner);
            let releases = Arc::clone(&self.releases);
            let signal = signal.cloned();
            let listener_id = Arc::clone(&listener_id);
            Arc::new(move || {
                if let (Some(signal), Some(listener)) =
                    (&signal, *listener_id.lock().unwrap_or_else(PoisonError::into_inner))
                {
                    signal.remove_listener(listener);
                }
                releases.lock().unwrap_or_else(PoisonError::into_inner).retain(|(other, _)| *other != id);
                let mut active = inner.active.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(position) = active.iter().position(|other| *other == id) else { return };
                active.remove(position);
                if active.is_empty() && !inner.target.is_destroyed() {
                    inner.target.set_background_throttling(true);
                }
            })
        };
        self.releases.lock().unwrap_or_else(PoisonError::into_inner).push((id, Arc::clone(&release)));
        if let Some(signal) = signal {
            let registered = signal.add_listener(Arc::clone(&release));
            *listener_id.lock().unwrap_or_else(PoisonError::into_inner) = Some(registered);
            // An abort between the check above and the registration ran no listener: nobody else
            // would ever release this lease.
            if signal.is_aborted() {
                release();
            }
        }
        release
    }

    /// `reset()`: runs every outstanding release (crash or teardown).
    pub fn reset(&self) {
        let releases: Vec<Listener> =
            self.releases.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|(_, r)| Arc::clone(r)).collect();
        for release in releases {
            release();
        }
    }
}
