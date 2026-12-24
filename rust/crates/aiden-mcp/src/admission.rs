//! `main/services/mcp-admission-queue.ts`: ordering for MCP credential cleanup and configured
//! server admission. Kept free of config and credential imports so the ordering contract can be
//! exercised directly.
//!
//! Exclusive operations (config/credential mutations, journal reconciliation) run one at a time,
//! after every operation queued before them. Shared operations (admitting one server's connection)
//! run after every exclusive operation queued before them and after earlier shared operations for
//! the same key, but concurrently with other keys. An exclusive operation also waits for shared
//! operations already in flight.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use futures_util::future::Shared;
use tokio::sync::oneshot;

struct Job {
    key: Option<String>,
    gate: oneshot::Sender<()>,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Job>,
    exclusive_running: bool,
    exclusive_queued: usize,
    running_keys: HashMap<String, usize>,
    shared_running: usize,
}

/// One caller's place in the queue. TS operations are promises, which settle even when nobody waits
/// for them any more; a Rust caller can be dropped half-way (a turn's discovery budget ran out), so
/// the place is given back on drop and never blocks the key for later callers.
struct Slot {
    queue: McpAdmissionQueue,
    key: Option<String>,
    gate: oneshot::Receiver<()>,
    started: bool,
}

impl Slot {
    async fn start(&mut self) {
        // The slot keeps its queue alive, so the gate always opens.
        self.started = (&mut self.gate).await.is_ok();
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // After `close` the queue sees this caller is gone; a gate opened before it is ours to give
        // back.
        self.gate.close();
        if self.started || self.gate.try_recv().is_ok() {
            self.queue.release(self.key.as_deref());
        }
    }
}

/// `createMcpAdmissionQueue`.
#[derive(Clone, Default)]
pub struct McpAdmissionQueue {
    state: Arc<Mutex<State>>,
}

impl McpAdmissionQueue {
    /// A fresh queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Start every operation whose dependencies are satisfied.
    fn drain(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut started = Vec::new();
        let mut index = 0usize;
        while index < state.pending.len() {
            let (is_exclusive, key) = {
                let job = &state.pending[index];
                (job.key.is_none(), job.key.clone())
            };
            if is_exclusive {
                // Waits for the previous exclusive and for every shared operation queued before it.
                if state.exclusive_running || state.shared_running > 0 || index > 0 {
                    break;
                }
                let Some(job) = state.pending.remove(index) else { break };
                state.exclusive_running = true;
                started.push(job);
                break;
            }
            let Some(key) = key else {
                index += 1;
                continue;
            };
            if state.exclusive_running || state.running_keys.get(&key).is_some_and(|count| *count > 0) {
                index += 1;
                continue;
            }
            let Some(job) = state.pending.remove(index) else { break };
            *state.running_keys.entry(key).or_default() += 1;
            state.shared_running += 1;
            started.push(job);
        }
        drop(state);
        for job in started {
            let Job { key, gate } = job;
            if gate.send(()).is_err() {
                // The caller gave up while it was queued, so nothing will run in this slot.
                self.release(key.as_deref());
            }
        }
    }

    /// Give back the slot of an operation that ran, or that will never run, and start what waited
    /// for it.
    fn release(&self, key: Option<&str>) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            match key {
                None => {
                    state.exclusive_running = false;
                    state.exclusive_queued = state.exclusive_queued.saturating_sub(1);
                }
                Some(key) => {
                    if let Some(count) = state.running_keys.get_mut(key) {
                        *count -= 1;
                        if *count == 0 {
                            state.running_keys.remove(key);
                        }
                    }
                    state.shared_running = state.shared_running.saturating_sub(1);
                }
            }
        }
        self.drain();
    }

    /// Queue `operation` as an exclusive operation and await its result.
    pub async fn exclusive<R>(&self, operation: impl Future<Output = R>) -> R {
        let mut slot = self.enqueue(None);
        slot.start().await;
        operation.await
    }

    /// Queue `operation` under `key` as a shared operation and await its result.
    pub async fn shared<R>(&self, key: &str, operation: impl Future<Output = R>) -> R {
        let mut slot = self.enqueue(Some(key.to_owned()));
        slot.start().await;
        operation.await
    }

    fn enqueue(&self, key: Option<String>) -> Slot {
        let (sender, receiver) = oneshot::channel();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if key.is_none() {
            state.exclusive_queued += 1;
        }
        state.pending.push_back(Job { key: key.clone(), gate: sender });
        drop(state);
        let slot = Slot { queue: self.clone(), key, gate: receiver, started: false };
        self.drain();
        slot
    }

    /// True while an exclusive operation is queued or running.
    pub fn exclusive_busy(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).exclusive_queued > 0
    }
}

/// What this process knows about the pending-cleanup journal (`McpPendingJournalState`).
///
/// It is the only writer, so after one read (or its own write/clear) it need not re-read the file.
/// `Unknown` (startup, or after an I/O failure) always reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JournalKnowledge {
    /// Startup or an I/O failure.
    #[default]
    Unknown,
    /// Known empty.
    Empty,
    /// Known to hold pending work.
    Pending,
}

/// `McpPendingJournalState`.
#[derive(Debug, Default)]
pub struct McpPendingJournalState {
    state: Mutex<JournalKnowledge>,
}

impl McpPendingJournalState {
    /// A fresh state (unknown).
    pub fn new() -> Self {
        Self::default()
    }

    /// `knownEmpty`.
    pub fn known_empty(&self) -> bool {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) == JournalKnowledge::Empty
    }

    /// `observed(pending)`.
    pub fn observed(&self, pending: bool) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) =
            if pending { JournalKnowledge::Pending } else { JournalKnowledge::Empty };
    }

    /// `written`.
    pub fn written(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = JournalKnowledge::Pending;
    }

    /// `cleared`.
    pub fn cleared(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = JournalKnowledge::Empty;
    }

    /// `uncertain`: a failed read or write leaves the file's content uncertain.
    pub fn uncertain(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = JournalKnowledge::Unknown;
    }
}

type SharedRun = Shared<BoxFuture<'static, ()>>;

/// `singleFlight`: concurrent callers share one in-flight run; the next call starts afresh.
#[derive(Default)]
pub struct SingleFlight {
    in_flight: tokio::sync::Mutex<Option<SharedRun>>,
}

impl SingleFlight {
    /// A fresh single flight.
    pub fn new() -> Self {
        Self::default()
    }

    /// Join the run in flight, or start `run` and join it.
    pub async fn run<F, Fut>(&self, run: F)
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut slot = self.in_flight.lock().await;
        if let Some(shared) = slot.clone() {
            drop(slot);
            shared.await;
            return;
        }
        let shared = run().boxed().shared();
        *slot = Some(shared.clone());
        drop(slot);
        shared.clone().await;
        let mut slot = self.in_flight.lock().await;
        if slot.as_ref().is_some_and(|current| current.ptr_eq(&shared)) {
            *slot = None;
        }
    }
}
