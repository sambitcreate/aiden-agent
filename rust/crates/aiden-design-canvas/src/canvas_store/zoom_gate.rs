//! Per-zoom concurrency gate for hidden export/inspect windows
//! (`main/services/design-canvas/zoom-gate.ts`).
//!
//! Lets windows at the same zoom level run together while making windows of a different zoom wait
//! until all currently open windows close. Waiters are admitted in arrival order so a stream of
//! one zoom cannot starve another.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::{Notify, oneshot};

/// Error returned when a zoom-gate wait is cancelled via [`ZoomGateAbortSignal`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("The inspect was stopped.")]
pub struct ZoomGateAbortedError;

/// Cooperative abort signal for [`DesignZoomGate::enter`].
#[derive(Clone, Default)]
pub struct ZoomGateAbortSignal {
    aborted: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl ZoomGateAbortSignal {
    /// Creates a new un-aborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns an already-aborted signal.
    pub fn aborted() -> Self {
        Self { aborted: Arc::new(AtomicBool::new(true)), notify: Arc::new(Notify::new()) }
    }

    /// Marks the signal aborted and wakes waiters.
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// True if already aborted.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_aborted() {
                return;
            }
            notified.await;
        }
    }
}

struct Waiter {
    id: u64,
    zoom: f64,
    tx: Option<oneshot::Sender<ZoomGuard>>,
}

struct GateState {
    zoom: Option<f64>,
    open: usize,
    waiting: Vec<Waiter>,
}

struct GateInner {
    state: Mutex<GateState>,
    next_id: AtomicU64,
}

impl GateInner {
    fn take_next_batch_locked(inner: &Arc<Self>, st: &mut GateState) -> Vec<(oneshot::Sender<ZoomGuard>, ZoomGuard)> {
        let Some(next_zoom) = st.waiting.first().map(|w| w.zoom) else {
            return Vec::new();
        };
        let mut to_send = Vec::new();
        let mut i = 0;
        while i < st.waiting.len() {
            if st.waiting[i].zoom == next_zoom {
                let mut waiter = st.waiting.remove(i);
                if let Some(tx) = waiter.tx.take() {
                    st.zoom = Some(next_zoom);
                    st.open += 1;
                    to_send.push((tx, ZoomGuard::new(Arc::clone(inner))));
                }
            } else {
                i += 1;
            }
        }
        to_send
    }

    fn take_front_matching_open_locked(
        inner: &Arc<Self>,
        st: &mut GateState,
    ) -> Vec<(oneshot::Sender<ZoomGuard>, ZoomGuard)> {
        let mut to_send = Vec::new();
        while st.open > 0
            && let Some(open_zoom) = st.zoom
            && st.waiting.first().is_some_and(|w| w.zoom == open_zoom)
        {
            let mut waiter = st.waiting.remove(0);
            if let Some(tx) = waiter.tx.take() {
                st.open += 1;
                to_send.push((tx, ZoomGuard::new(Arc::clone(inner))));
            }
        }
        to_send
    }

    /// Sends admitted guards strictly outside `inner.state` so dropped receivers never re-enter the
    /// mutex through `ZoomGuard::drop`, and iteratively reclaims any failed sends without recursion.
    fn deliver_admitted(inner: &Arc<Self>, mut batch: Vec<(oneshot::Sender<ZoomGuard>, ZoomGuard)>) {
        loop {
            let mut failed = 0usize;
            for (tx, guard) in batch {
                if let Err(returned_guard) = tx.send(guard) {
                    returned_guard.disarm();
                    failed += 1;
                }
            }
            if failed == 0 {
                return;
            }
            let next_batch = {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.open = st.open.saturating_sub(failed);
                if st.open == 0 {
                    st.zoom = None;
                    Self::take_next_batch_locked(inner, &mut st)
                } else {
                    Vec::new()
                }
            };
            if next_batch.is_empty() {
                return;
            }
            batch = next_batch;
        }
    }

    fn leave(inner: &Arc<Self>) {
        let to_send = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.open = st.open.saturating_sub(1);
            if st.open > 0 {
                return;
            }
            st.zoom = None;
            Self::take_next_batch_locked(inner, &mut st)
        };
        if !to_send.is_empty() {
            Self::deliver_admitted(inner, to_send);
        }
    }

    fn cancel_waiter(inner: &Arc<Self>, waiter_id: u64) {
        let to_send = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = st.waiting.iter().position(|w| w.id == waiter_id) {
                st.waiting.remove(pos);
                // Whoever queued behind it at the open zoom need not wait any more.
                Self::take_front_matching_open_locked(inner, &mut st)
            } else {
                Vec::new()
            }
        };
        if !to_send.is_empty() {
            Self::deliver_admitted(inner, to_send);
        }
    }
}

struct WaiterDropGuard {
    inner: Arc<GateInner>,
    waiter_id: u64,
    active: bool,
}

impl WaiterDropGuard {
    fn disarm(&mut self) {
        self.active = false;
    }

    fn cancel(&mut self) {
        if self.active {
            self.active = false;
            GateInner::cancel_waiter(&self.inner, self.waiter_id);
        }
    }
}

impl Drop for WaiterDropGuard {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Release token returned by [`DesignZoomGate::enter`]. Leaving twice counts once; dropping also releases.
pub struct ZoomGuard {
    inner: Arc<GateInner>,
    left: AtomicBool,
}

impl ZoomGuard {
    fn new(inner: Arc<GateInner>) -> Self {
        Self { inner, left: AtomicBool::new(false) }
    }

    fn disarm(&self) {
        self.left.store(true, Ordering::Release);
    }

    /// Explicitly releases the zoom slot (idempotent).
    pub fn leave(&self) {
        if !self.left.swap(true, Ordering::AcqRel) {
            GateInner::leave(&self.inner);
        }
    }
}

impl Drop for ZoomGuard {
    fn drop(&mut self) {
        self.leave();
    }
}

/// Fair per-zoom concurrency gate for hidden offline windows.
#[derive(Clone)]
pub struct DesignZoomGate {
    inner: Arc<GateInner>,
}

impl Default for DesignZoomGate {
    fn default() -> Self {
        Self::new()
    }
}

impl DesignZoomGate {
    /// Creates a new zoom gate.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(GateInner {
                state: Mutex::new(GateState { zoom: None, open: 0, waiting: Vec::new() }),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    /// Waits until a window at `wanted` zoom may open; returns a [`ZoomGuard`] whose [`ZoomGuard::leave`]
    /// (or `Drop`) releases the slot.
    pub async fn enter(
        &self,
        wanted: f64,
        signal: Option<ZoomGateAbortSignal>,
    ) -> Result<ZoomGuard, ZoomGateAbortedError> {
        if signal.as_ref().is_some_and(ZoomGateAbortSignal::is_aborted) {
            return Err(ZoomGateAbortedError);
        }
        let (waiter_id, rx) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.open == 0 || (st.zoom == Some(wanted) && st.waiting.is_empty()) {
                st.zoom = Some(wanted);
                st.open += 1;
                return Ok(ZoomGuard::new(Arc::clone(&self.inner)));
            }
            let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            st.waiting.push(Waiter { id, zoom: wanted, tx: Some(tx) });
            (id, rx)
        };

        let mut waiter_guard = WaiterDropGuard { inner: Arc::clone(&self.inner), waiter_id, active: true };

        match signal {
            None => match rx.await {
                Ok(guard) => {
                    waiter_guard.disarm();
                    Ok(guard)
                }
                Err(_) => {
                    waiter_guard.cancel();
                    Err(ZoomGateAbortedError)
                }
            },
            Some(sig) => {
                tokio::select! {
                    biased;
                    res = rx => match res {
                        Ok(guard) => {
                            waiter_guard.disarm();
                            Ok(guard)
                        }
                        Err(_) => {
                            waiter_guard.cancel();
                            Err(ZoomGateAbortedError)
                        }
                    },
                    () = sig.cancelled() => {
                        waiter_guard.cancel();
                        Err(ZoomGateAbortedError)
                    }
                }
            }
        }
    }
}

static SHARED_DESIGN_ZOOM_GATE: LazyLock<Arc<DesignZoomGate>> = LazyLock::new(|| Arc::new(DesignZoomGate::new()));

/// Process-wide shared zoom gate coordinating all hidden export/inspect/snapshot windows.
pub fn shared_design_zoom_gate() -> Arc<DesignZoomGate> {
    Arc::clone(&SHARED_DESIGN_ZOOM_GATE)
}

/// Factory mirroring `createDesignZoomGate()`.
pub fn create_design_zoom_gate() -> DesignZoomGate {
    DesignZoomGate::new()
}
