//! `main/services/generation-bound-connection-cache.ts`: one live connection per configured server
//! ([`GenerationBoundConnectionCache`]) and one-shot connect/use/close cycles
//! ([`GenerationBoundConnectionAttempts`], Settings status probes), both bound to a per-id
//! generation so a superseded attempt can never publish over, or answer for, its replacement.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use aiden_core::{Clock, SweepPhase, SystemClock, Warmth, WarmthConfig, WarmthTracker};
use futures_util::future::BoxFuture;
use tokio::sync::{Notify, watch};

use crate::rpc::McpError;

/// `ConnectionLifecycleEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionLifecycleEvent {
    /// An attempt started.
    Connecting,
    /// An attempt published.
    Connected,
    /// An attempt failed with this message.
    Failed(String),
    /// The connection ended or was superseded.
    Closed,
}

/// Bounds of one attempt (`ConnectionBounds`).
#[derive(Debug, Clone, Copy)]
pub struct ConnectionBounds {
    /// Deadline for one whole connection attempt, including transport start (a stdio spawn, an
    /// OAuth refresh) which the initialize request timeout does not cover. A timed-out attempt is
    /// cancelled and never cached.
    pub connect_timeout_ms: Option<u64>,
    /// How long a disconnect waits for an in-flight attempt to finish tearing down.
    pub disconnect_wait_ms: u64,
}

impl Default for ConnectionBounds {
    fn default() -> Self {
        Self { connect_timeout_ms: None, disconnect_wait_ms: DEFAULT_DISCONNECT_WAIT_MS }
    }
}

/// `ConnectionCacheOptions`.
#[derive(Default)]
pub struct ConnectionCacheOptions {
    /// The attempt bounds.
    pub bounds: ConnectionBounds,
    /// Observes each id's current connection: attempts that start, publish, fail or end.
    /// Superseded attempts report `Closed`, never `Failed`.
    pub on_lifecycle: Option<LifecycleListener>,
}

/// A pushed-status/lifecycle listener.
pub type LifecycleListener = Arc<dyn Fn(&str, ConnectionLifecycleEvent) + Send + Sync>;
/// `isCurrent` handed to a transport.
pub type Current = Arc<dyn Fn() -> bool + Send + Sync>;
/// `onClosed` handed to a transport.
pub type OnClosed = Arc<dyn Fn() + Send + Sync>;

type RecordClose<T> = Arc<dyn Fn(Arc<T>) -> BoxFuture<'static, ()> + Send + Sync>;
type CloseFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

const DEFAULT_DISCONNECT_WAIT_MS: u64 = 2_000;
const SHUT_DOWN: &str = "MCP connections are shut down.";
const SUPERSEDED: &str = "The MCP connection was superseded.";
const DEADLINE_LABEL: &str = "The MCP connection";

/// The errors the cache and the attempts raise themselves. Implemented for `String` (callers
/// that only carry a message) and [`McpError`] (whose deadline keeps the `TimeoutError` class
/// diagnostics classify).
pub trait ConnectionError: Clone + std::fmt::Display + Send + Sync + 'static {
    /// `The MCP connection was superseded.`
    fn superseded() -> Self;
    /// `MCP connections are shut down.`
    fn shut_down() -> Self;
    /// `new McpDeadlineError("The MCP connection", ms)`.
    fn deadline(ms: u64) -> Self;
}

impl ConnectionError for String {
    fn superseded() -> Self {
        SUPERSEDED.to_owned()
    }

    fn shut_down() -> Self {
        SHUT_DOWN.to_owned()
    }

    fn deadline(ms: u64) -> Self {
        McpError::deadline(DEADLINE_LABEL, ms).message().to_owned()
    }
}

impl ConnectionError for McpError {
    fn superseded() -> Self {
        McpError::io(SUPERSEDED)
    }

    fn shut_down() -> Self {
        McpError::io(SHUT_DOWN)
    }

    fn deadline(ms: u64) -> Self {
        McpError::deadline(DEADLINE_LABEL, ms)
    }
}

/// `closeAgainAfterSettled`: run `close` once `operation` settles, whatever its outcome. The
/// returned handle lets a caller observe the teardown; dropping it does not cancel it.
pub fn close_again_after_settled<O>(
    operation: O,
    close: impl FnOnce() -> BoxFuture<'static, ()> + Send + 'static,
) -> tokio::task::JoinHandle<()>
where
    O: Future + Send + 'static,
    O::Output: Send,
{
    tokio::spawn(async move {
        let _settled = operation.await;
        close().await;
    })
}

fn lock<S>(mutex: &Mutex<S>) -> MutexGuard<'_, S> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Per-id generation counters drawn from one monotonic sequence. An id is assigned a fresh value
/// the first time it is observed, so a forgotten id can be pruned without a stale caller's
/// captured generation ever matching again.
#[derive(Default)]
struct GenerationCounters {
    values: BTreeMap<String, u64>,
    last: u64,
}

impl GenerationCounters {
    fn get(&mut self, id: &str) -> u64 {
        if let Some(value) = self.values.get(id) {
            return *value;
        }
        self.last += 1;
        self.values.insert(id.to_owned(), self.last);
        self.last
    }

    fn advance(&mut self, id: &str) {
        self.last += 1;
        self.values.insert(id.to_owned(), self.last);
    }

    fn forget(&mut self, id: &str) {
        self.values.remove(id);
    }

    fn len(&self) -> usize {
        self.values.len()
    }
}

/// Resolve once `receiver` reports settlement, or its sender is gone (the attempt was dropped).
async fn settled(mut receiver: watch::Receiver<bool>) {
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// GenerationBoundConnectionCache
// ---------------------------------------------------------------------------------------------

/// One attempt; once published, the same allocation is the connected record, so "the pending
/// slot holds this attempt" and "the connected slot holds this record" are both pointer checks.
struct Attempt<T, E> {
    generation: u64,
    value: Arc<T>,
    close: RecordClose<T>,
    cancelled: AtomicBool,
    closed_after_connect: AtomicBool,
    /// Callers waiting for the outcome. Raised under the cache's lock.
    waiting: AtomicUsize,
    /// Nobody wants the outcome: the connect itself is given up.
    unwanted: Notify,
    done: watch::Sender<Option<Result<Arc<T>, E>>>,
}

/// One caller's wait for an attempt.
struct Waiting<T, E>(Arc<Attempt<T, E>>);

impl<T, E> Waiting<T, E> {
    fn new(attempt: &Arc<Attempt<T, E>>) -> Self {
        attempt.waiting.fetch_add(1, Ordering::SeqCst);
        Self(attempt.clone())
    }
}

impl<T, E> Drop for Waiting<T, E> {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<T, E> Attempt<T, E> {
    /// `closeOnce`: the record's close runs at most once.
    async fn close_once(&self) {
        if !self.closed_after_connect.swap(true, Ordering::SeqCst) {
            (self.close)(self.value.clone()).await;
        }
    }

    /// `cancel`: best effort close of a transport that already exists. The attempt still closes
    /// again once its connect settles, since a pre-connect close may be a no-op.
    async fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        (self.close)(self.value.clone()).await;
    }
}

struct CacheState<T, E> {
    generations: GenerationCounters,
    connected: BTreeMap<String, Arc<Attempt<T, E>>>,
    pending: BTreeMap<String, Arc<Attempt<T, E>>>,
    warmth: WarmthTracker,
    closed: bool,
}

impl<T, E> CacheState<T, E> {
    fn pending_is(&self, id: &str, attempt: &Arc<Attempt<T, E>>) -> bool {
        self.pending.get(id).is_some_and(|current| Arc::ptr_eq(current, attempt))
    }

    fn connected_is(&self, id: &str, attempt: &Arc<Attempt<T, E>>) -> bool {
        self.connected.get(id).is_some_and(|current| Arc::ptr_eq(current, attempt))
    }

    /// `isCurrent` (without the attempt's own cancellation flag).
    fn owns(&mut self, id: &str, attempt: &Arc<Attempt<T, E>>) -> bool {
        self.generations.get(id) == attempt.generation
            && (self.pending_is(id, attempt) || self.connected_is(id, attempt))
    }
}

struct CacheInner<T, E> {
    bounds: ConnectionBounds,
    on_lifecycle: Option<LifecycleListener>,
    clock: Arc<dyn Clock>,
    state: Mutex<CacheState<T, E>>,
}

impl<T, E> CacheInner<T, E> {
    fn state(&self) -> MutexGuard<'_, CacheState<T, E>> {
        lock(&self.state)
    }

    /// Observers never change connection outcomes.
    fn lifecycle(&self, id: &str, event: ConnectionLifecycleEvent) {
        if let Some(listener) = &self.on_lifecycle {
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(id, event))));
        }
    }

    fn is_current(&self, id: &str, attempt: &Arc<Attempt<T, E>>) -> bool {
        !attempt.cancelled.load(Ordering::SeqCst) && self.state().owns(id, attempt)
    }
}

/// `GenerationBoundConnectionCache`.
pub struct GenerationBoundConnectionCache<T: Send + Sync + 'static, E: ConnectionError = String> {
    inner: Arc<CacheInner<T, E>>,
}

impl<T: Send + Sync + 'static, E: ConnectionError> Clone for GenerationBoundConnectionCache<T, E> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<T: Send + Sync + 'static, E: ConnectionError> Default for GenerationBoundConnectionCache<T, E> {
    fn default() -> Self {
        Self::new(ConnectionCacheOptions::default())
    }
}

enum Admission<T, E> {
    Ready(Arc<T>),
    Join(Waiting<T, E>),
    Start(Waiting<T, E>),
}

impl<T: Send + Sync + 'static, E: ConnectionError> GenerationBoundConnectionCache<T, E> {
    /// A cache with `options`.
    pub fn new(options: ConnectionCacheOptions) -> Self {
        Self::with_warmth(options, Arc::new(SystemClock::new()), WarmthConfig::default())
    }

    /// A cache with explicit `clock` and [`WarmthConfig`] (used by tests and custom sweep policies).
    pub fn with_warmth(options: ConnectionCacheOptions, clock: Arc<dyn Clock>, warmth: WarmthConfig) -> Self {
        Self {
            inner: Arc::new(CacheInner {
                bounds: options.bounds,
                on_lifecycle: options.on_lifecycle,
                clock,
                state: Mutex::new(CacheState {
                    generations: GenerationCounters::default(),
                    connected: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    warmth: WarmthTracker::new(warmth),
                    closed: false,
                }),
            }),
        }
    }

    /// Records usage of a connected server id, refreshing its warmth and updating ping-pong backoff.
    pub fn touch(&self, id: &str) -> SweepPhase {
        let now = self.inner.clock.now_ms();
        let mut state = self.inner.state();
        if state.connected.contains_key(id) { state.warmth.record_use(id, now) } else { state.warmth.phase(now) }
    }

    /// Marks `id` busy (in-flight tool/RPC call — shielded from idle eviction) or idle again.
    pub fn set_busy(&self, id: &str, busy: bool) -> SweepPhase {
        let now = self.inner.clock.now_ms();
        let mut state = self.inner.state();
        if state.connected.contains_key(id) { state.warmth.set_busy(id, busy, now) } else { state.warmth.phase(now) }
    }

    /// Current warmth tier of `id`, or `None` when not connected.
    pub fn warmth(&self, id: &str) -> Option<Warmth> {
        let now = self.inner.clock.now_ms();
        self.inner.state().warmth.warmth(id, now)
    }

    /// Next idle-sweep scheduling phase (`SweepPhase::Idle` when empty -> zero idle wake timers).
    pub fn sweep_phase(&self) -> SweepPhase {
        let now = self.inner.clock.now_ms();
        self.inner.state().warmth.phase(now)
    }

    /// Runs one warmth-governed idle sweep (respecting the `20 s` cadence, `10 min` idle timeout,
    /// `15 s..=960 s` ping-pong cooldown, and `MAX_EVICT_PER_SWEEP = 1`), atomically selecting and
    /// removing idle victims under the state lock without superseding their generations.
    ///
    /// Note: live MCP idle-sweep scheduling in `aiden-chat-orchestration/src/mcp.rs` will adopt
    /// `sweep_idle` / `set_busy` in its follow-up wiring pass (outside W4-3's owned files).
    pub async fn sweep_idle(&self) -> Vec<String> {
        let now = self.inner.clock.now_ms();
        let to_close: Vec<(String, Arc<Attempt<T, E>>)> = {
            let mut state = self.inner.state();
            let victims = state.warmth.sweep(now).evict;
            let mut out = Vec::with_capacity(victims.len());
            for id in victims {
                if state.pending.contains_key(&id) {
                    state.warmth.cancel_eviction_and_mark_busy(&id, now);
                    continue;
                }
                if let Some(record) = state.connected.remove(&id) {
                    out.push((id, record));
                }
            }
            out
        };
        let mut closed = Vec::with_capacity(to_close.len());
        for (id, record) in to_close {
            self.inner.lifecycle(&id, ConnectionLifecycleEvent::Closed);
            record.close_once().await;
            closed.push(id);
        }
        closed
    }

    /// The id's current generation.
    pub fn generation(&self, id: &str) -> u64 {
        self.inner.state().generations.get(id)
    }

    /// Observe an already initialized client without starting or repairing a connection.
    pub fn peek_connected(&self, id: &str) -> Option<Arc<T>> {
        self.inner.state().connected.get(id).map(|record| record.value.clone())
    }

    /// Ids with a live connection.
    pub fn connected_ids(&self) -> Vec<String> {
        self.inner.state().connected.keys().cloned().collect()
    }

    /// Whether `value` is the id's live connection.
    pub fn is_connected(&self, id: &str, value: &Arc<T>) -> bool {
        self.inner.state().connected.get(id).is_some_and(|record| Arc::ptr_eq(&record.value, value))
    }

    /// Every id with an attempt or connection.
    pub fn ids(&self) -> Vec<String> {
        let state = self.inner.state();
        let ids: BTreeSet<String> = state.pending.keys().chain(state.connected.keys()).cloned().collect();
        ids.into_iter().collect()
    }

    /// Number of ids with generation bookkeeping; bounded by configured servers.
    pub fn tracked_id_count(&self) -> usize {
        self.inner.state().generations.len()
    }

    /// Connect `id` or reuse its live connection (`getOrConnect`).
    ///
    /// `expected_generation` defaults to the current one; a caller admitted under an older
    /// generation is refused before `create` runs. `create` runs under the cache's lock and must
    /// not call back into the cache. The attempt runs on its own task, so it settles (and tears
    /// down) even when every caller stops waiting.
    pub async fn get_or_connect(
        &self,
        id: &str,
        create: impl FnOnce() -> T,
        connect: impl FnOnce(Arc<T>, Current, OnClosed) -> BoxFuture<'static, Result<(), E>> + Send + 'static,
        close: impl Fn(Arc<T>) -> BoxFuture<'static, ()> + Send + Sync + 'static,
        expected_generation: Option<u64>,
    ) -> Result<Arc<T>, E> {
        let admission = {
            let mut state = self.inner.state();
            if state.closed {
                return Err(E::shut_down());
            }
            let current = state.generations.get(id);
            let generation = expected_generation.unwrap_or(current);
            if generation != current {
                return Err(E::superseded());
            }
            if let Some(ready) = state.connected.get(id).cloned() {
                let now = self.inner.clock.now_ms();
                state.warmth.record_use(id, now);
                Admission::Ready(ready.value.clone())
            } else if let Some(in_flight) =
                state.pending.get(id).filter(|attempt| attempt.generation == generation).cloned()
            {
                Admission::Join(Waiting::new(&in_flight))
            } else {
                let attempt = Arc::new(Attempt {
                    generation,
                    value: Arc::new(create()),
                    close: Arc::new(close),
                    cancelled: AtomicBool::new(false),
                    closed_after_connect: AtomicBool::new(false),
                    waiting: AtomicUsize::new(0),
                    unwanted: Notify::new(),
                    done: watch::channel(None).0,
                });
                state.pending.insert(id.to_owned(), attempt.clone());
                Admission::Start(Waiting::new(&attempt))
            }
        };
        let waiting = match admission {
            Admission::Ready(value) => return Ok(value),
            Admission::Join(waiting) => return wait_for_attempt(&waiting.0).await,
            Admission::Start(waiting) => waiting,
        };
        self.inner.lifecycle(id, ConnectionLifecycleEvent::Connecting);
        tokio::spawn(run_cache_attempt(self.inner.clone(), id.to_owned(), waiting.0.clone(), connect));
        wait_for_attempt(&waiting.0).await
    }

    /// Ends the attempt to connect `id` when no caller waits for it any more (the person stopped the
    /// turn that did), and closes what it opened. The generation stays, so the next caller connects
    /// anew. Returns whether there was one.
    pub async fn end_unwanted_attempt(&self, id: &str) -> bool {
        let attempt = {
            let mut state = self.inner.state();
            if !state.pending.get(id).is_some_and(|attempt| attempt.waiting.load(Ordering::SeqCst) == 0) {
                return false;
            }
            state.pending.remove(id)
        };
        let Some(attempt) = attempt else { return false };
        self.inner.lifecycle(id, ConnectionLifecycleEvent::Closed);
        attempt.unwanted.notify_one();
        attempt.cancel().await;
        true
    }

    /// Disconnect `id`, superseding its generation (`disconnect`). Waits, up to the bound, for a
    /// cancelled attempt's own teardown, so a caller that disconnects and then exits does not
    /// leave a half-open transport behind.
    pub async fn disconnect(&self, id: &str) {
        let (pending, connected) = {
            let now = self.inner.clock.now_ms();
            let mut state = self.inner.state();
            state.generations.advance(id);
            state.warmth.remove(id, now);
            (state.pending.remove(id), state.connected.remove(id))
        };
        if pending.is_some() || connected.is_some() {
            self.inner.lifecycle(id, ConnectionLifecycleEvent::Closed);
        }
        futures_util::future::join(
            async {
                if let Some(attempt) = &pending {
                    attempt.cancel().await;
                }
            },
            async {
                if let Some(record) = &connected {
                    record.close_once().await;
                }
            },
        )
        .await;
        if let Some(attempt) = pending {
            drop(
                tokio::time::timeout(
                    Duration::from_millis(self.inner.bounds.disconnect_wait_ms),
                    wait_for_attempt(&attempt),
                )
                .await,
            );
        }
    }

    /// Close everything and refuse any later connection (application shutdown).
    pub async fn shutdown(&self) {
        let ids = {
            let mut state = self.inner.state();
            state.closed = true;
            state.warmth.clear_live();
            let ids: BTreeSet<String> = state.pending.keys().chain(state.connected.keys()).cloned().collect();
            ids
        };
        futures_util::future::join_all(ids.iter().map(|id| self.disconnect(id))).await;
    }

    /// Close an established connection that is no longer in use without superseding its
    /// generation: callers holding that generation may reconnect transparently. An in-flight
    /// connection attempt is left alone (`closeIdle`).
    pub async fn close_idle(&self, id: &str) -> bool {
        let record = {
            let mut state = self.inner.state();
            if state.pending.contains_key(id) {
                return false;
            }
            let Some(record) = state.connected.remove(id) else {
                return false;
            };
            let now = self.inner.clock.now_ms();
            state.warmth.remove(id, now);
            record
        };
        self.inner.lifecycle(id, ConnectionLifecycleEvent::Closed);
        record.close_once().await;
        true
    }

    /// Disconnect and drop all bookkeeping for an id that is no longer configured (`forget`).
    pub async fn forget(&self, id: &str) {
        self.disconnect(id).await;
        let mut state = self.inner.state();
        if !state.pending.contains_key(id) && !state.connected.contains_key(id) {
            state.generations.forget(id);
            state.warmth.forget(id);
        }
    }
}

/// The attempt body (`attempt.promise`): connect within the deadline, then publish only if the
/// attempt still owns its slot under its generation.
async fn run_cache_attempt<T, E>(
    inner: Arc<CacheInner<T, E>>,
    id: String,
    attempt: Arc<Attempt<T, E>>,
    connect: impl FnOnce(Arc<T>, Current, OnClosed) -> BoxFuture<'static, Result<(), E>>,
) where
    T: Send + Sync + 'static,
    E: ConnectionError,
{
    // The callbacks hold weak references: a client may keep them for its whole life, and the
    // attempt owns that client.
    let is_current: Current = {
        let inner = Arc::downgrade(&inner);
        let attempt = Arc::downgrade(&attempt);
        let id = id.clone();
        Arc::new(move || match (inner.upgrade(), attempt.upgrade()) {
            (Some(inner), Some(attempt)) => inner.is_current(&id, &attempt),
            _ => false,
        })
    };
    let on_closed: OnClosed = {
        let inner = Arc::downgrade(&inner);
        let attempt = Arc::downgrade(&attempt);
        let id = id.clone();
        Arc::new(move || on_transport_closed(&inner, &attempt, &id))
    };
    let generation = attempt.generation;
    let connect = connect(attempt.value.clone(), is_current, on_closed);
    let connecting = async {
        tokio::select! {
            biased;
            () = attempt.unwanted.notified() => Err(E::superseded()),
            connected = connect => connected,
        }
    };
    let result = match inner.bounds.connect_timeout_ms {
        Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), connecting).await {
            Ok(result) => result,
            Err(_elapsed) => {
                // The raw attempt was dropped (it has settled); close for real now, as TS does
                // once the raw attempt settles.
                attempt.cancelled.store(true, Ordering::SeqCst);
                (attempt.close)(attempt.value.clone()).await;
                Err(E::deadline(ms))
            }
        },
        None => connecting.await,
    };
    let outcome = match result {
        Err(error) => {
            let current = {
                let mut state = inner.state();
                state.generations.get(&id) == generation && state.pending_is(&id, &attempt)
            };
            attempt.close_once().await;
            if current {
                inner.lifecycle(&id, ConnectionLifecycleEvent::Failed(error.to_string()));
            }
            Err(error)
        }
        Ok(()) => {
            let published = {
                let mut state = inner.state();
                let current = !attempt.cancelled.load(Ordering::SeqCst) && state.owns(&id, &attempt);
                if current {
                    state.connected.insert(id.clone(), attempt.clone());
                    let now = inner.clock.now_ms();
                    state.warmth.record_use(&id, now);
                    if state.pending_is(&id, &attempt) {
                        state.pending.remove(&id);
                    }
                }
                current
            };
            if published {
                inner.lifecycle(&id, ConnectionLifecycleEvent::Connected);
                Ok(attempt.value.clone())
            } else {
                attempt.close_once().await;
                Err(E::superseded())
            }
        }
    };
    {
        let mut state = inner.state();
        if state.pending_is(&id, &attempt) {
            state.pending.remove(&id);
        }
    }
    attempt.done.send_replace(Some(outcome));
}

/// `onClosed`: transport loss expires this client's lease, not its configuration. It never
/// closes the transport (SDK close callbacks must not recurse), and a delayed callback from an old
/// client cannot evict its replacement.
fn on_transport_closed<T, E>(inner: &Weak<CacheInner<T, E>>, attempt: &Weak<Attempt<T, E>>, id: &str) {
    let (Some(inner), Some(attempt)) = (inner.upgrade(), attempt.upgrade()) else { return };
    attempt.cancelled.store(true, Ordering::SeqCst);
    let was_current = {
        let mut state = inner.state();
        let pending = state.pending_is(id, &attempt);
        let connected = state.connected_is(id, &attempt);
        if pending {
            state.pending.remove(id);
        }
        if connected {
            state.connected.remove(id);
            let now = inner.clock.now_ms();
            state.warmth.remove(id, now);
        }
        pending || connected
    };
    if was_current {
        inner.lifecycle(id, ConnectionLifecycleEvent::Closed);
    }
}

async fn wait_for_attempt<T, E: ConnectionError>(attempt: &Attempt<T, E>) -> Result<Arc<T>, E> {
    let mut receiver = attempt.done.subscribe();
    loop {
        if let Some(result) = receiver.borrow_and_update().clone() {
            return result;
        }
        if receiver.changed().await.is_err() {
            // The attempt owns the sender, so this cannot happen while we hold it.
            return Err(E::shut_down());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// GenerationBoundConnectionAttempts
// ---------------------------------------------------------------------------------------------

/// `ConnectionAttempt`.
struct OneShot {
    cancelled: AtomicBool,
    /// The attempt's connect, once it started: reports `true` when it settles; a dropped sender
    /// (the run was dropped) also counts as settled.
    connection: Mutex<Option<watch::Receiver<bool>>>,
    close: CloseFn,
}

struct AttemptsState {
    generations: GenerationCounters,
    attempts: BTreeMap<String, Vec<Arc<OneShot>>>,
    closed: bool,
}

impl AttemptsState {
    fn remove(&mut self, id: &str, attempt: &Arc<OneShot>) {
        if let Some(records) = self.attempts.get_mut(id) {
            records.retain(|record| !Arc::ptr_eq(record, attempt));
            if records.is_empty() {
                self.attempts.remove(id);
            }
        }
    }
}

struct AttemptsInner {
    bounds: ConnectionBounds,
    state: Mutex<AttemptsState>,
}

impl AttemptsInner {
    fn state(&self) -> MutexGuard<'_, AttemptsState> {
        lock(&self.state)
    }
}

/// `GenerationBoundConnectionAttempts`: one-shot connection attempts (Settings status probes)
/// that must be invalidated as a group, so a status a disconnect superseded can never be returned
/// to a replacement.
pub struct GenerationBoundConnectionAttempts<T> {
    inner: Arc<AttemptsInner>,
    _value: PhantomData<fn() -> T>,
}

impl<T: Send + Sync + 'static> Default for GenerationBoundConnectionAttempts<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Removes a run's record and tears it down if the run is dropped before it finishes.
struct RunGuard {
    inner: Arc<AttemptsInner>,
    id: String,
    attempt: Arc<OneShot>,
    armed: bool,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.attempt.cancelled.store(true, Ordering::SeqCst);
        self.inner.state().remove(&self.id, &self.attempt);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            drop(runtime.spawn((self.attempt.close)()));
        }
    }
}

impl<T: Send + Sync + 'static> GenerationBoundConnectionAttempts<T> {
    /// No attempts and no generations yet, with the default bounds.
    pub fn new() -> Self {
        Self::with_bounds(ConnectionBounds::default())
    }

    /// No attempts yet, with `bounds` (`new GenerationBoundConnectionAttempts(bounds)`).
    pub fn with_bounds(bounds: ConnectionBounds) -> Self {
        Self {
            inner: Arc::new(AttemptsInner {
                bounds,
                state: Mutex::new(AttemptsState {
                    generations: GenerationCounters::default(),
                    attempts: BTreeMap::new(),
                    closed: false,
                }),
            }),
            _value: PhantomData,
        }
    }

    /// The current generation for `id`; `disconnect` advances it.
    pub fn generation(&self, id: &str) -> u64 {
        self.inner.state().generations.get(id)
    }

    /// Run `connect` and then `use_value` under `expected_generation`; a disconnect during either
    /// cancels it. The value is always closed when the run ends, after its `is_current` turned
    /// false.
    pub async fn run<R, E: ConnectionError>(
        &self,
        id: &str,
        expected_generation: u64,
        create: impl FnOnce() -> T,
        connect: impl FnOnce(Arc<T>, Current) -> BoxFuture<'static, Result<(), E>>,
        use_value: impl FnOnce(Arc<T>, Current) -> BoxFuture<'static, Result<R, E>>,
        close: impl Fn(Arc<T>) -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) -> Result<R, E> {
        {
            let mut state = self.inner.state();
            if state.closed {
                return Err(E::shut_down());
            }
            if expected_generation != state.generations.get(id) {
                return Err(E::superseded());
            }
        }
        let value = Arc::new(create());
        let attempt = Arc::new(OneShot {
            cancelled: AtomicBool::new(false),
            connection: Mutex::new(None),
            close: {
                let value = value.clone();
                let close = Arc::new(close);
                Arc::new(move || close(value.clone()))
            },
        });
        let current: Current = {
            let inner = Arc::downgrade(&self.inner);
            let attempt = Arc::downgrade(&attempt);
            let id = id.to_owned();
            Arc::new(move || match (inner.upgrade(), attempt.upgrade()) {
                (Some(inner), Some(attempt)) => {
                    !attempt.cancelled.load(Ordering::SeqCst)
                        && expected_generation == inner.state().generations.get(&id)
                }
                _ => false,
            })
        };
        self.inner.state().attempts.entry(id.to_owned()).or_default().push(attempt.clone());
        let mut guard =
            RunGuard { inner: self.inner.clone(), id: id.to_owned(), attempt: attempt.clone(), armed: true };

        let result = async {
            if !current() {
                return Err(E::superseded());
            }
            let (settle, connection) = watch::channel(false);
            *lock(&attempt.connection) = Some(connection);
            let connecting = connect(value.clone(), current.clone());
            let connected = match self.inner.bounds.connect_timeout_ms {
                Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), connecting).await {
                    Ok(result) => result,
                    Err(_elapsed) => {
                        // The raw attempt was dropped (settled): close it again now.
                        attempt.cancelled.store(true, Ordering::SeqCst);
                        settle.send_replace(true);
                        (attempt.close)().await;
                        Err(E::deadline(ms))
                    }
                },
                None => connecting.await,
            };
            settle.send_replace(true);
            connected?;
            if !current() {
                return Err(E::superseded());
            }
            let result = use_value(value.clone(), current.clone()).await?;
            if !current() {
                return Err(E::superseded());
            }
            Ok(result)
        }
        .await;

        guard.armed = false;
        attempt.cancelled.store(true, Ordering::SeqCst);
        (attempt.close)().await;
        self.inner.state().remove(id, &attempt);
        result
    }

    /// Supersede the generation and close every in-flight attempt; each closes again once its
    /// connect settles, and the disconnect waits for that up to its bound.
    pub async fn disconnect(&self, id: &str) {
        let records = {
            let mut state = self.inner.state();
            state.generations.advance(id);
            state.attempts.remove(id).unwrap_or_default()
        };
        let mut connections = Vec::new();
        for attempt in &records {
            attempt.cancelled.store(true, Ordering::SeqCst);
            let connection = lock(&attempt.connection).clone();
            if let Some(connection) = connection {
                let attempt = attempt.clone();
                drop(close_again_after_settled(settled(connection.clone()), move || (attempt.close)()));
                connections.push(connection);
            }
        }
        futures_util::future::join_all(records.iter().map(|attempt| (attempt.close)())).await;
        let wait = Duration::from_millis(self.inner.bounds.disconnect_wait_ms);
        futures_util::future::join_all(
            connections.into_iter().map(|connection| tokio::time::timeout(wait, settled(connection))),
        )
        .await;
    }

    /// Close every attempt and refuse later ones (application shutdown).
    pub async fn shutdown(&self) {
        let ids: Vec<String> = {
            let mut state = self.inner.state();
            state.closed = true;
            state.attempts.keys().cloned().collect()
        };
        futures_util::future::join_all(ids.iter().map(|id| self.disconnect(id))).await;
    }

    /// Disconnect and drop all bookkeeping for an id that is no longer configured (`forget`).
    pub async fn forget(&self, id: &str) {
        self.disconnect(id).await;
        let mut state = self.inner.state();
        if !state.attempts.contains_key(id) {
            state.generations.forget(id);
        }
    }

    /// Ids with an attempt in flight.
    pub fn ids(&self) -> Vec<String> {
        self.inner.state().attempts.keys().cloned().collect()
    }

    /// Number of ids with generation bookkeeping.
    pub fn tracked_id_count(&self) -> usize {
        self.inner.state().generations.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::{FakeClock, IDLE_TIMEOUT_MS, PING_PONG_COOLDOWN_INITIAL_MS, SWEEP_CADENCE_MS};
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn warmth_sweep_enforces_one_per_sweep_and_ping_pong_backoff_with_zero_idle_timers() {
        let clock = Arc::new(FakeClock::new(0));
        let cache: GenerationBoundConnectionCache<usize> = GenerationBoundConnectionCache::with_warmth(
            ConnectionCacheOptions::default(),
            clock.clone(),
            WarmthConfig::default(),
        );
        assert_eq!(cache.sweep_phase(), SweepPhase::Idle);

        let closed = Arc::new(AtomicUsize::new(0));
        let connect_id = |id: &'static str| {
            let cache = cache.clone();
            let closed = closed.clone();
            async move {
                cache
                    .get_or_connect(
                        id,
                        || 1usize,
                        |_, _, _| Box::pin(async { Ok(()) }),
                        move |_| {
                            let closed = closed.clone();
                            Box::pin(async move {
                                closed.fetch_add(1, Ordering::SeqCst);
                            })
                        },
                        None,
                    )
                    .await
                    .expect("connected")
            }
        };

        connect_id("alpha").await;
        clock.advance(1_000);
        connect_id("beta").await;
        assert!(matches!(cache.sweep_phase(), SweepPhase::Scheduled { .. }));

        // Advance past 10-min idle: MAX_EVICT_PER_SWEEP == 1 evicts only `alpha`.
        clock.advance((IDLE_TIMEOUT_MS + 1_000) as u64);
        let first = cache.sweep_idle().await;
        assert_eq!(first, vec!["alpha".to_owned()]);
        assert_eq!(closed.load(Ordering::SeqCst), 1);

        // Rapid reconnect of `alpha` triggers 15s ping-pong cooldown.
        clock.advance(2_000);
        connect_id("alpha").await;
        assert_eq!(cache.warmth("alpha"), Some(Warmth::Hot));

        // After 20s cadence, `beta` is evicted while `alpha` stays live.
        clock.advance(SWEEP_CADENCE_MS as u64);
        let second = cache.sweep_idle().await;
        assert_eq!(second, vec!["beta".to_owned()]);
        assert!(cache.peek_connected("alpha").is_some());
        assert!(cache.peek_connected("beta").is_none());

        // Advance past idle + ping-pong cooldown -> `alpha` evicts and phase returns to Idle.
        clock.advance((IDLE_TIMEOUT_MS + PING_PONG_COOLDOWN_INITIAL_MS + SWEEP_CADENCE_MS) as u64);
        let third = cache.sweep_idle().await;
        assert_eq!(third, vec!["alpha".to_owned()]);
        assert_eq!(cache.sweep_phase(), SweepPhase::Idle);
    }
}
