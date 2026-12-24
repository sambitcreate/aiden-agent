//! Bounded-concurrency helpers for Settings -> Storage scans (#1101).
//!
//! Keeps filesystem walks, Git worktree probes, and transcript image-attribution
//! reads within explicit concurrency and in-flight memory caps while preserving
//! deterministic input order and honoring scan budget exhaustion.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use tokio::sync::Notify;
use tokio::task::JoinSet;

/// Default concurrent `read_dir` calls across one directory frontier.
pub const DEFAULT_DIRECTORY_CONCURRENCY: usize = 16;

/// Default concurrent `symlink_metadata` calls for regular files.
pub const DEFAULT_FILE_CONCURRENCY: usize = 32;

/// Default concurrent Git status probes when a host does not supply a batch reader.
pub const WORKTREE_GIT_FALLBACK_CONCURRENCY: usize = 6;

/// Default concurrent chat transcript stat/read workers.
pub const THREAD_READ_CONCURRENCY: usize = 16;

/// Clamp a caller-supplied concurrency limit to at least 1.
pub fn clamp_concurrency(value: Option<usize>, fallback: usize) -> usize {
    value.unwrap_or(fallback).max(1)
}

/// Run an async worker over `items` with at most `concurrency` operations in
/// flight, preserving input index order.
///
/// When `should_stop` returns `true`, workers stop picking up new items and
/// leave unstarted slots as `None`.
pub async fn map_with_concurrency<T, R, F, Fut, S>(
    items: Vec<T>,
    concurrency: usize,
    worker: F,
    should_stop: S,
) -> Vec<Option<R>>
where
    T: Send + Sync + 'static,
    R: Send + 'static,
    F: Fn(T, usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    S: Fn() -> bool + Send + Sync + 'static,
{
    let total = items.len();
    if total == 0 {
        return Vec::new();
    }
    let limit = concurrency.max(1).min(total);
    let slots: Arc<Vec<StdMutex<Option<T>>>> =
        Arc::new(items.into_iter().map(|item| StdMutex::new(Some(item))).collect());
    let next_index = Arc::new(AtomicUsize::new(0));
    let worker = Arc::new(worker);
    let should_stop = Arc::new(should_stop);

    let mut join_set = JoinSet::new();
    for _ in 0..limit {
        let slots = Arc::clone(&slots);
        let next_index = Arc::clone(&next_index);
        let worker = Arc::clone(&worker);
        let should_stop = Arc::clone(&should_stop);
        join_set.spawn(async move {
            let mut local: Vec<(usize, R)> = Vec::new();
            loop {
                if should_stop() {
                    break;
                }
                let index = next_index.fetch_add(1, Ordering::Relaxed);
                if index >= total {
                    break;
                }
                let maybe_item = slots[index].lock().unwrap_or_else(PoisonError::into_inner).take();
                let Some(item) = maybe_item else {
                    break;
                };
                let value = worker(item, index).await;
                local.push((index, value));
            }
            local
        });
    }

    let mut results: Vec<Option<R>> = (0..total).map(|_| None).collect();
    while let Some(joined) = join_set.join_next().await {
        if let Ok(entries) = joined {
            for (index, value) in entries {
                if let Some(slot) = results.get_mut(index) {
                    *slot = Some(value);
                }
            }
        }
    }
    results
}

/// Bounds total transcript bytes held in memory across concurrent attribution reads.
///
/// A single file larger than `max_bytes` is still permitted once `in_flight == 0`
/// so forward progress is guaranteed (matching TS `withTranscriptBytes`).
#[derive(Clone)]
pub struct TranscriptByteGate {
    max_bytes: usize,
    in_flight: Arc<StdMutex<usize>>,
    notify: Arc<Notify>,
}

impl TranscriptByteGate {
    /// Create a byte gate capping concurrent in-flight transcript buffers.
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes: max_bytes.max(1), in_flight: Arc::new(StdMutex::new(0)), notify: Arc::new(Notify::new()) }
    }

    /// Acquire capacity for `bytes` bytes, returning an RAII permit that releases on drop.
    pub async fn acquire(&self, bytes: usize) -> TranscriptBytePermit {
        if bytes == 0 {
            return TranscriptBytePermit {
                bytes: 0,
                in_flight: Arc::clone(&self.in_flight),
                notify: Arc::clone(&self.notify),
            };
        }
        loop {
            let notified = self.notify.notified();
            {
                let mut current = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
                if *current == 0 || current.saturating_add(bytes) <= self.max_bytes {
                    *current = current.saturating_add(bytes);
                    return TranscriptBytePermit {
                        bytes,
                        in_flight: Arc::clone(&self.in_flight),
                        notify: Arc::clone(&self.notify),
                    };
                }
            }
            notified.await;
        }
    }
}

/// RAII release guard for [`TranscriptByteGate`].
pub struct TranscriptBytePermit {
    bytes: usize,
    in_flight: Arc<StdMutex<usize>>,
    notify: Arc<Notify>,
}

impl Drop for TranscriptBytePermit {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let mut current = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        *current = current.saturating_sub(self.bytes);
        drop(current);
        self.notify.notify_waiters();
    }
}
