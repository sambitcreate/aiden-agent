//! Port of `main/services/peer-stream-liveness.ts`: per-stream inbound SSE activity tracking
//! so wake probes recycle only silent sockets without tearing down active streams or supervisors.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::routes::PeerRouteKind;
use crate::run_subscriptions::PeerRunTimers;

/// Grace window above the 15 s SSE heartbeat on local LAN routes (`PEER_STREAM_LIVENESS_LAN_GRACE_MS`).
pub const PEER_STREAM_LIVENESS_LAN_GRACE_MS: u64 = 20_000;
/// Grace window above the 15 s SSE heartbeat on Tailscale/WAN routes (`PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS`).
pub const PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS: u64 = 30_000;

/// Returns the wake-probe liveness grace window for `route_kind` (`peerStreamLivenessGraceMs`).
#[must_use]
pub const fn peer_stream_liveness_grace_ms(route_kind: Option<PeerRouteKind>) -> u64 {
    match route_kind {
        Some(PeerRouteKind::Lan) => PEER_STREAM_LIVENESS_LAN_GRACE_MS,
        Some(PeerRouteKind::Tailscale) | None => PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS,
    }
}

struct TrackedStream {
    id: u64,
    host_id: String,
    on_recycle: Arc<dyn Fn() + Send + Sync>,
    activity_count: AtomicU64,
    active: AtomicBool,
}

#[derive(Default)]
struct LivenessState {
    next_id: u64,
    streams_by_host: HashMap<String, Vec<Arc<TrackedStream>>>,
    pending_checks: HashMap<String, u64>,
}

/// Registration handle for one active SSE stream (`PeerStreamLivenessEntry`).
///
/// Unregisters automatically on [`Drop`] if [`Self::unregister`] was not called explicitly.
pub struct PeerStreamLivenessEntry {
    liveness: Weak<PeerStreamLiveness>,
    record: Arc<TrackedStream>,
}

impl PeerStreamLivenessEntry {
    /// Increments this stream's inbound activity counter (open, frame, or heartbeat comment).
    pub fn record_activity(&self) {
        if self.record.active.load(Ordering::SeqCst) {
            self.record.activity_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Number of inbound frames/heartbeats/opens recorded on this stream.
    #[must_use]
    pub fn activity_count(&self) -> u64 {
        self.record.activity_count.load(Ordering::SeqCst)
    }

    /// Returns a cloneable callback that records inbound activity on this stream.
    #[must_use]
    pub fn activity_callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let record = Arc::clone(&self.record);
        Arc::new(move || {
            if record.active.load(Ordering::SeqCst) {
                record.activity_count.fetch_add(1, Ordering::SeqCst);
            }
        })
    }

    /// Unregisters this stream when its connection closes.
    pub fn unregister(&self) {
        if !self.record.active.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Some(liveness) = self.liveness.upgrade() {
            let mut st = liveness.lock();
            if let Some(list) = st.streams_by_host.get_mut(&self.record.host_id) {
                list.retain(|entry| entry.id != self.record.id);
                if list.is_empty() {
                    st.streams_by_host.remove(&self.record.host_id);
                }
            }
        }
    }
}

impl Drop for PeerStreamLivenessEntry {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Tracks per-stream inbound SSE activity across host feeds, run streams, and Bot session streams
/// (`PeerStreamLiveness`).
pub struct PeerStreamLiveness {
    timers: Arc<dyn PeerRunTimers>,
    state: Mutex<LivenessState>,
}

impl PeerStreamLiveness {
    /// Creates a new liveness tracker backed by `timers`.
    #[must_use]
    pub fn new(timers: Arc<dyn PeerRunTimers>) -> Arc<Self> {
        Arc::new(Self { timers, state: Mutex::new(LivenessState::default()) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LivenessState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers an active SSE stream on `host_id` with its recycle callback.
    pub fn register(
        self: &Arc<Self>,
        host_id: &str,
        on_recycle: Arc<dyn Fn() + Send + Sync>,
    ) -> PeerStreamLivenessEntry {
        let record = {
            let mut st = self.lock();
            st.next_id += 1;
            let record = Arc::new(TrackedStream {
                id: st.next_id,
                host_id: host_id.to_owned(),
                on_recycle,
                activity_count: AtomicU64::new(0),
                active: AtomicBool::new(true),
            });
            st.streams_by_host.entry(host_id.to_owned()).or_default().push(Arc::clone(&record));
            record
        };
        PeerStreamLivenessEntry { liveness: Arc::downgrade(self), record }
    }

    /// Snapshots inbound activity counters for all currently registered streams on `host_id` and
    /// recycles any stream that records zero activity during `grace_ms`.
    pub fn check_host(
        self: &Arc<Self>,
        host_id: &str,
        grace_ms: u64,
        should_recycle: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) {
        self.cancel_host(host_id);
        let baseline: Vec<(Arc<TrackedStream>, u64)> = {
            let st = self.lock();
            let Some(streams) = st.streams_by_host.get(host_id) else {
                return;
            };
            if streams.is_empty() {
                return;
            }
            streams.iter().map(|s| (Arc::clone(s), s.activity_count.load(Ordering::SeqCst))).collect()
        };

        let weak = Arc::downgrade(self);
        let hid = host_id.to_owned();
        let timer_slot: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let timer_slot_cb = Arc::clone(&timer_slot);
        let handle = self.timers.set(
            Box::new(move || {
                let Some(liveness) = weak.upgrade() else {
                    return;
                };
                let expected = *timer_slot_cb.lock().unwrap_or_else(PoisonError::into_inner);
                {
                    let mut st = liveness.lock();
                    if expected.is_some() && st.pending_checks.get(&hid).copied() == expected {
                        st.pending_checks.remove(&hid);
                    }
                }
                if let Some(check) = &should_recycle
                    && !check()
                {
                    return;
                }
                for (stream, count_before) in &baseline {
                    if !stream.active.load(Ordering::SeqCst)
                        || stream.activity_count.load(Ordering::SeqCst) > *count_before
                    {
                        continue;
                    }
                    let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (stream.on_recycle)()));
                }
            }),
            grace_ms,
        );
        *timer_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        self.lock().pending_checks.insert(host_id.to_owned(), handle);
    }

    /// Cancels any pending wake liveness check for `host_id`.
    pub fn cancel_host(&self, host_id: &str) {
        let timer = self.lock().pending_checks.remove(host_id);
        if let Some(handle) = timer {
            self.timers.clear(handle);
        }
    }

    /// Cancels all pending checks and marks all tracked streams inactive.
    pub fn close(&self) {
        let timers: Vec<u64> = {
            let mut st = self.lock();
            for list in st.streams_by_host.values() {
                for stream in list {
                    stream.active.store(false, Ordering::SeqCst);
                }
            }
            st.streams_by_host.clear();
            st.pending_checks.drain().map(|(_, h)| h).collect()
        };
        for handle in timers {
            self.timers.clear(handle);
        }
    }
}
