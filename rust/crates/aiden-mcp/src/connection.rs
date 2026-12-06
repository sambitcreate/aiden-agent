//! `main/services/generation-bound-connection-cache.ts`: one live connection per configured server,
//! bound to a generation so a superseded attempt can never publish over its replacement.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;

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
    /// Deadline for one whole connection attempt.
    pub connect_timeout_ms: Option<u64>,
    /// How long a disconnect waits for an in-flight attempt to finish tearing down.
    pub disconnect_wait_ms: u64,
}

impl Default for ConnectionBounds {
    fn default() -> Self {
        Self { connect_timeout_ms: None, disconnect_wait_ms: 2_000 }
    }
}

/// `ConnectionCacheOptions`.
#[derive(Default)]
pub struct ConnectionCacheOptions {
    /// The attempt bounds.
    pub bounds: ConnectionBounds,
    /// Observes each id's current connection.
    pub on_lifecycle: Option<LifecycleListener>,
}

type CloseFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;
type RecordClose<T> = Arc<dyn Fn(Arc<T>) -> BoxFuture<'static, ()> + Send + Sync>;
type ConnectFn<T> = Arc<dyn Fn(Arc<T>, Current, OnClosed) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
/// A pushed-status/lifecycle listener.
pub type LifecycleListener = Arc<dyn Fn(&str, ConnectionLifecycleEvent) + Send + Sync>;
/// `isCurrent` handed to a transport.
pub type Current = Arc<dyn Fn() -> bool + Send + Sync>;
/// `onClosed` handed to a transport.
pub type OnClosed = Arc<dyn Fn() + Send + Sync>;

struct Record<T> {
    value: Arc<T>,
    close: RecordClose<T>,
}

impl<T> Clone for Record<T> {
    fn clone(&self) -> Self {
        Self { value: self.value.clone(), close: self.close.clone() }
    }
}

struct Attempt<T> {
    generation: u64,
    record: Record<T>,
    cancelled: AtomicBool,
    done: tokio::sync::watch::Sender<Option<Result<Arc<T>, String>>>,
    cancel: CloseFn,
}

struct Inner<T> {
    bounds: ConnectionBounds,
    on_lifecycle: Option<LifecycleListener>,
    generations: Mutex<(BTreeMap<String, u64>, u64)>,
    connected: Mutex<BTreeMap<String, Record<T>>>,
    pending: Mutex<BTreeMap<String, Arc<Attempt<T>>>>,
    closed: AtomicBool,
}

const SHUT_DOWN: &str = "MCP connections are shut down.";

/// `GenerationBoundConnectionCache`.
pub struct GenerationBoundConnectionCache<T: Send + Sync + 'static> {
    inner: Arc<Inner<T>>,
}

impl<T: Send + Sync + 'static> Clone for GenerationBoundConnectionCache<T> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<T: Send + Sync + 'static> GenerationBoundConnectionCache<T> {
    /// A cache with `options`.
    pub fn new(options: ConnectionCacheOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                bounds: options.bounds,
                on_lifecycle: options.on_lifecycle,
                generations: Mutex::new((BTreeMap::new(), 0)),
                connected: Mutex::new(BTreeMap::new()),
                pending: Mutex::new(BTreeMap::new()),
                closed: AtomicBool::new(false),
            }),
        }
    }

    fn lifecycle(&self, id: &str, event: ConnectionLifecycleEvent) {
        if let Some(listener) = &self.inner.on_lifecycle {
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(id, event))));
        }
    }

    /// The id's current generation.
    pub fn generation(&self, id: &str) -> u64 {
        let mut guard = self.inner.generations.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = guard.0.get(id) {
            return *value;
        }
        guard.1 += 1;
        let value = guard.1;
        guard.0.insert(id.to_owned(), value);
        value
    }

    fn advance(&self, id: &str) {
        let mut guard = self.inner.generations.lock().unwrap_or_else(PoisonError::into_inner);
        guard.1 += 1;
        let value = guard.1;
        guard.0.insert(id.to_owned(), value);
    }

    /// Observe an already initialized client without starting or repairing a connection.
    pub fn peek_connected(&self, id: &str) -> Option<Arc<T>> {
        self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).get(id).map(|record| record.value.clone())
    }

    /// Ids with a live connection.
    pub fn connected_ids(&self) -> Vec<String> {
        self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect()
    }

    /// Whether `value` is the id's live connection.
    pub fn is_connected(&self, id: &str, value: &Arc<T>) -> bool {
        self.inner
            .connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .is_some_and(|record| Arc::ptr_eq(&record.value, value))
    }

    /// Every id with an attempt or connection.
    pub fn ids(&self) -> Vec<String> {
        let mut ids: BTreeSet<String> =
            self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        ids.extend(self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned());
        ids.into_iter().collect()
    }

    /// Number of ids with generation bookkeeping.
    pub fn tracked_id_count(&self) -> usize {
        self.inner.generations.lock().unwrap_or_else(PoisonError::into_inner).0.len()
    }

    /// Connect `id` or reuse its live connection (`getOrConnect`).
    pub async fn get_or_connect(
        &self,
        id: &str,
        create: impl FnOnce() -> T,
        connect: impl Fn(Arc<T>, Current, OnClosed) -> BoxFuture<'static, Result<(), String>> + Send + Sync + 'static,
        close: impl Fn(Arc<T>) -> BoxFuture<'static, ()> + Send + Sync + 'static,
        expected_generation: Option<u64>,
    ) -> Result<Arc<T>, String> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(SHUT_DOWN.to_owned());
        }
        let generation = expected_generation.unwrap_or_else(|| self.generation(id));
        if generation != self.generation(id) {
            return Err("The MCP connection was superseded.".to_owned());
        }
        if let Some(record) = self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).get(id) {
            return Ok(record.value.clone());
        }
        let existing = {
            let pending = self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner);
            pending.get(id).filter(|attempt| attempt.generation == generation).cloned()
        };
        if let Some(attempt) = existing {
            return wait_for_attempt(attempt).await;
        }

        let value = Arc::new(create());
        let close: RecordClose<T> = Arc::new(close);
        let record = Record { value: value.clone(), close: close.clone() };
        let cancel: CloseFn = {
            let value = value.clone();
            let close = close.clone();
            Arc::new(move || close(value.clone()))
        };
        let attempt = Arc::new(Attempt {
            generation,
            record: record.clone(),
            cancelled: AtomicBool::new(false),
            done: tokio::sync::watch::channel(None).0,
            cancel,
        });
        self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), attempt.clone());
        self.lifecycle(id, ConnectionLifecycleEvent::Connecting);

        let inner = self.inner.clone();
        let id_owned = id.to_owned();
        let connect: ConnectFn<T> = Arc::new(connect);
        let attempt_for_task = attempt.clone();
        let value_for_task = value.clone();
        tokio::spawn(async move {
            let is_current: Current = {
                let inner = inner.clone();
                let id = id_owned.clone();
                let attempt = attempt_for_task.clone();
                Arc::new(move || attempt_is_current(&inner, &id, &attempt))
            };
            let on_closed: OnClosed = {
                let inner = inner.clone();
                let id = id_owned.clone();
                let attempt = attempt_for_task.clone();
                Arc::new(move || {
                    let was_current = attempt_owns_slot(&inner, &id, &attempt);
                    attempt.cancelled.store(true, Ordering::SeqCst);
                    {
                        let mut pending = inner.pending.lock().unwrap_or_else(PoisonError::into_inner);
                        if pending.get(&id).is_some_and(|current| Arc::ptr_eq(current, &attempt)) {
                            pending.remove(&id);
                        }
                    }
                    {
                        let mut connected = inner.connected.lock().unwrap_or_else(PoisonError::into_inner);
                        if connected.get(&id).is_some_and(|current| Arc::ptr_eq(&current.value, &attempt.record.value))
                        {
                            connected.remove(&id);
                        }
                    }
                    if was_current && let Some(listener) = &inner.on_lifecycle {
                        listener(&id, ConnectionLifecycleEvent::Closed);
                    }
                })
            };
            let connecting = (connect)(value_for_task.clone(), is_current.clone(), on_closed);
            let result = match inner.bounds.connect_timeout_ms {
                Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), connecting).await {
                    Ok(result) => result,
                    Err(_) => {
                        attempt_for_task.cancelled.store(true, Ordering::SeqCst);
                        (attempt_for_task.record.close)(attempt_for_task.record.value.clone()).await;
                        Err("The MCP connection did not respond within its deadline.".to_owned())
                    }
                },
                None => connecting.await,
            };
            let outcome = match result {
                Err(error) => {
                    let current = attempt_owns_slot(&inner, &id_owned, &attempt_for_task);
                    (attempt_for_task.record.close)(attempt_for_task.record.value.clone()).await;
                    if current && let Some(listener) = &inner.on_lifecycle {
                        listener(&id_owned, ConnectionLifecycleEvent::Failed(error.clone()));
                    }
                    Err(error)
                }
                Ok(()) => {
                    if !attempt_is_current(&inner, &id_owned, &attempt_for_task) {
                        (attempt_for_task.record.close)(attempt_for_task.record.value.clone()).await;
                        Err("The MCP connection was superseded.".to_owned())
                    } else {
                        inner
                            .connected
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(id_owned.clone(), attempt_for_task.record.clone());
                        if let Some(listener) = &inner.on_lifecycle {
                            listener(&id_owned, ConnectionLifecycleEvent::Connected);
                        }
                        Ok(value_for_task)
                    }
                }
            };
            {
                let mut pending = inner.pending.lock().unwrap_or_else(PoisonError::into_inner);
                if pending.get(&id_owned).is_some_and(|current| Arc::ptr_eq(current, &attempt_for_task)) {
                    pending.remove(&id_owned);
                }
            }
            attempt_for_task.done.send_replace(Some(outcome));
        });
        wait_for_attempt(attempt).await
    }

    /// Disconnect `id`, superseding its generation (`disconnect`).
    pub async fn disconnect(&self, id: &str) {
        self.advance(id);
        let pending = self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
        let connected = self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
        if pending.is_some() || connected.is_some() {
            self.lifecycle(id, ConnectionLifecycleEvent::Closed);
        }
        if let Some(attempt) = &pending {
            attempt.cancelled.store(true, Ordering::SeqCst);
            (attempt.cancel)().await;
        }
        if let Some(record) = &connected {
            (record.close)(record.value.clone()).await;
        }
        if let Some(attempt) = pending {
            drop(
                tokio::time::timeout(
                    Duration::from_millis(self.inner.bounds.disconnect_wait_ms),
                    wait_for_attempt_signal(attempt),
                )
                .await,
            );
        }
    }

    /// Close everything and refuse any later connection (`shutdown`).
    pub async fn shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        for id in self.ids() {
            self.disconnect(&id).await;
        }
    }

    /// Close an established connection that is no longer in use (`closeIdle`).
    pub async fn close_idle(&self, id: &str) -> bool {
        if self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).contains_key(id) {
            return false;
        }
        let Some(record) = self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).remove(id) else {
            return false;
        };
        self.lifecycle(id, ConnectionLifecycleEvent::Closed);
        (record.close)(record.value.clone()).await;
        true
    }

    /// Disconnect and drop all bookkeeping for an id that is no longer configured (`forget`).
    pub async fn forget(&self, id: &str) {
        self.disconnect(id).await;
        let idle = !self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).contains_key(id)
            && !self.inner.connected.lock().unwrap_or_else(PoisonError::into_inner).contains_key(id);
        if idle {
            self.inner.generations.lock().unwrap_or_else(PoisonError::into_inner).0.remove(id);
        }
    }
}

/// Whether this attempt still owns the id's pending or connected slot.
fn attempt_owns_slot<T>(inner: &Arc<Inner<T>>, id: &str, attempt: &Arc<Attempt<T>>) -> bool {
    let generation = inner.generations.lock().unwrap_or_else(PoisonError::into_inner).0.get(id).copied();
    if generation != Some(attempt.generation) {
        return false;
    }
    if inner
        .pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .is_some_and(|current| Arc::ptr_eq(current, attempt))
    {
        return true;
    }
    inner
        .connected
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .is_some_and(|record| Arc::ptr_eq(&record.value, &attempt.record.value))
}

fn attempt_is_current<T>(inner: &Arc<Inner<T>>, id: &str, attempt: &Arc<Attempt<T>>) -> bool {
    !attempt.cancelled.load(Ordering::SeqCst) && attempt_owns_slot(inner, id, attempt)
}

async fn wait_for_attempt_signal<T>(attempt: Arc<Attempt<T>>) {
    let mut receiver = attempt.done.subscribe();
    loop {
        if receiver.borrow_and_update().is_some() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_for_attempt<T>(attempt: Arc<Attempt<T>>) -> Result<Arc<T>, String> {
    let mut receiver = attempt.done.subscribe();
    loop {
        if let Some(result) = receiver.borrow_and_update().clone() {
            return result;
        }
        if receiver.changed().await.is_err() {
            return Err(SHUT_DOWN.to_owned());
        }
    }
}
