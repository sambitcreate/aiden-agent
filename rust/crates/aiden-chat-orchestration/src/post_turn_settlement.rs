//! Background per-chat FIFO queue that decouples non-critical post-turn side effects from turn
//! settlement with bounded retries and exponential backoff
//! (`main/services/post-turn-settlement-queue.ts`, origin/main `#1165`).
//!
//! Tasks for the same `chat_id` execute strictly in FIFO order while tasks for different chats run
//! concurrently. `drain_chat(chat_id, timeout_ms)` expedites any pending retry backoff and waits
//! for queued work to finish (used before chat deletion, workspace moves, or recovery).
//! `cancel_chat(chat_id)` drops queued work and aborts active backoff for deleted or taken-back
//! chats. `flush_all(timeout_ms)` drains all active chats during shutdown.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Default maximum retry attempts after an initial task failure.
pub const DEFAULT_POST_TURN_MAX_RETRIES: usize = 5;
/// Default initial exponential backoff delay in milliseconds.
pub const DEFAULT_POST_TURN_BASE_DELAY_MS: u64 = 100;
/// Default maximum exponential backoff delay cap in milliseconds.
pub const DEFAULT_POST_TURN_MAX_DELAY_MS: u64 = 5_000;
/// Default timeout for [`PostTurnSettlementQueue::drain_chat`] in milliseconds.
pub const DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS: u64 = 5_000;
/// Default shutdown budget for [`PostTurnSettlementQueue::flush_all`] in milliseconds.
pub const DEFAULT_POST_TURN_SHUTDOWN_TIMEOUT_MS: u64 = 1_000;

/// Boxed async task closure executed by [`PostTurnSettlementQueue`].
pub type PostTurnTaskFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Injectable sleep hook for deterministic testing (`(delay_ms, cancel_token) -> Future`).
pub type PostTurnSleepFn =
    Arc<dyn Fn(u64, CancellationToken) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Diagnostic payload passed to `on_retry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostTurnRetryInfo {
    pub chat_id: String,
    pub label: String,
    pub attempt: usize,
    pub max_retries: usize,
    pub delay_ms: u64,
    pub error: String,
}

/// Diagnostic payload passed to `on_exhausted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostTurnExhaustedInfo {
    pub chat_id: String,
    pub label: String,
    pub attempts: usize,
    pub error: String,
}

/// Per-task enqueue options.
#[derive(Debug, Clone, Copy, Default)]
pub struct PostTurnSettlementTaskOptions {
    pub max_retries: Option<usize>,
}

/// Queue configuration (`PostTurnSettlementQueueOptions`).
pub struct PostTurnSettlementQueueOptions {
    pub max_retries: usize,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub sleep: Option<PostTurnSleepFn>,
    pub on_retry: Option<Arc<dyn Fn(PostTurnRetryInfo) + Send + Sync>>,
    pub on_exhausted: Option<Arc<dyn Fn(PostTurnExhaustedInfo) + Send + Sync>>,
}

impl Default for PostTurnSettlementQueueOptions {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_POST_TURN_MAX_RETRIES,
            base_delay_ms: DEFAULT_POST_TURN_BASE_DELAY_MS,
            max_delay_ms: DEFAULT_POST_TURN_MAX_DELAY_MS,
            sleep: None,
            on_retry: None,
            on_exhausted: None,
        }
    }
}

/// Exponential backoff for 1-based retry `attempt`: `base * 2^(attempt - 1)`, capped at `max`.
pub fn post_turn_retry_delay_ms(attempt: usize, base_delay_ms: u64, max_delay_ms: u64) -> u64 {
    let exponent = attempt.saturating_sub(1).min(16) as u32;
    base_delay_ms.saturating_mul(1u64 << exponent).min(max_delay_ms)
}

fn default_sleep(ms: u64, cancel: CancellationToken) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        if ms == 0 || cancel.is_cancelled() {
            return;
        }
        tokio::select! {
            () = cancel.cancelled() => {}
            () = tokio::time::sleep(Duration::from_millis(ms)) => {}
        }
    })
}

struct QueuedTask {
    label: String,
    run: PostTurnTaskFn,
    max_retries: usize,
}

struct ChatQueueState {
    tasks: VecDeque<QueuedTask>,
    running: bool,
    running_label: Option<String>,
    active_drains: usize,
    cancelled_gen: u64,
    wake_token: Option<CancellationToken>,
    drained_notify: Arc<Notify>,
}

impl ChatQueueState {
    fn new() -> Self {
        Self {
            tasks: VecDeque::new(),
            running: false,
            running_label: None,
            active_drains: 0,
            cancelled_gen: 0,
            wake_token: None,
            drained_notify: Arc::new(Notify::new()),
        }
    }

    fn has_label(&self, label: &str) -> bool {
        self.running_label.as_deref() == Some(label) || self.tasks.iter().any(|t| t.label == label)
    }
}

/// Per-chat serialized background queue for non-critical post-turn side effects.
pub struct PostTurnSettlementQueue {
    default_max_retries: usize,
    base_delay_ms: u64,
    max_delay_ms: u64,
    sleep: PostTurnSleepFn,
    on_retry: Option<Arc<dyn Fn(PostTurnRetryInfo) + Send + Sync>>,
    on_exhausted: Option<Arc<dyn Fn(PostTurnExhaustedInfo) + Send + Sync>>,
    queues: Mutex<HashMap<String, Arc<Mutex<ChatQueueState>>>>,
}

impl PostTurnSettlementQueue {
    pub fn new(options: PostTurnSettlementQueueOptions) -> Arc<Self> {
        Arc::new(Self {
            default_max_retries: options.max_retries,
            base_delay_ms: options.base_delay_ms,
            max_delay_ms: options.max_delay_ms,
            sleep: options.sleep.unwrap_or_else(|| Arc::new(default_sleep)),
            on_retry: options.on_retry,
            on_exhausted: options.on_exhausted,
            queues: Mutex::new(HashMap::new()),
        })
    }

    /// Enqueues a non-critical post-turn task on `chat_id`'s FIFO lane.
    ///
    /// Runs on the current Tokio runtime if available, or spawns a lightweight background thread
    /// with a single-threaded Tokio runtime when invoked from a synchronous caller (e.g. desktop
    /// UI event loop).
    pub fn enqueue(
        self: &Arc<Self>,
        chat_id: impl Into<String>,
        label: impl Into<String>,
        task: PostTurnTaskFn,
        options: PostTurnSettlementTaskOptions,
    ) {
        let chat_id = chat_id.into();
        let queued = QueuedTask {
            label: label.into(),
            run: task,
            max_retries: options.max_retries.unwrap_or(self.default_max_retries),
        };
        let (state_arc, should_start) = {
            let mut map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
            let state_arc =
                Arc::clone(map.entry(chat_id.clone()).or_insert_with(|| Arc::new(Mutex::new(ChatQueueState::new()))));
            let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
            st.tasks.push_back(queued);
            let start = !st.running;
            if start {
                st.running = true;
            }
            drop(st);
            (state_arc, start)
        };
        if should_start {
            let queue = Arc::clone(self);
            let fut = async move {
                queue.run_loop(chat_id, state_arc).await;
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(fut);
            } else {
                drop(std::thread::Builder::new().name("aiden-post-turn".to_owned()).spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                        rt.block_on(fut);
                    }
                }));
            }
        }
    }

    /// Enqueues a synchronous fallible closure on `chat_id`'s FIFO lane.
    pub fn enqueue_sync<F>(
        self: &Arc<Self>,
        chat_id: impl Into<String>,
        label: impl Into<String>,
        task: F,
        options: PostTurnSettlementTaskOptions,
    ) where
        F: Fn() -> Result<(), String> + Send + Sync + 'static,
    {
        let task = Arc::new(task);
        self.enqueue(
            chat_id,
            label,
            Arc::new(move || {
                let task = Arc::clone(&task);
                Box::pin(async move { task() })
            }),
            options,
        );
    }

    /// Expedites any pending retry backoff for `chat_id` and waits up to `timeout_ms` for its
    /// queued and running tasks to settle. Returns `true` when drained before timeout.
    pub async fn drain_chat(&self, chat_id: &str, timeout_ms: Option<u64>) -> bool {
        let timeout_ms = timeout_ms.unwrap_or(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS);
        let state_arc = {
            let map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
            map.get(chat_id).cloned()
        };
        let Some(state_arc) = state_arc else { return true };
        drain_chat_state(state_arc, timeout_ms).await
    }

    /// Returns `true` when `chat_id` currently has any queued or running post-turn task.
    pub fn has_pending(&self, chat_id: &str) -> bool {
        self.pending_count(Some(chat_id)) > 0
    }

    /// Returns `true` when `chat_id` has a queued or running task matching `label`.
    pub fn has_pending_label(&self, chat_id: &str, label: &str) -> bool {
        let map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(chat_id).is_some_and(|s| s.lock().unwrap_or_else(PoisonError::into_inner).has_label(label))
    }

    /// Expedites retry backoff for `chat_id` and waits until no queued or running task with `label`
    /// remains (or `timeout_ms` elapses). Avoids waiting behind unrelated slower tasks queued later.
    pub async fn drain_label(&self, chat_id: &str, label: &str, timeout_ms: Option<u64>) -> bool {
        let timeout_ms = timeout_ms.unwrap_or(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS);
        let state_arc = {
            let map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
            map.get(chat_id).cloned()
        };
        let Some(state_arc) = state_arc else { return true };
        let notify = {
            let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
            if !st.has_label(label) {
                return true;
            }
            st.active_drains += 1;
            if let Some(wake) = st.wake_token.take() {
                wake.cancel();
            }
            Arc::clone(&st.drained_notify)
        };
        let label_owned = label.to_owned();
        let wait_fut = async {
            loop {
                let notified = notify.notified();
                {
                    let st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                    if !st.has_label(&label_owned) {
                        return true;
                    }
                }
                notified.await;
            }
        };
        let drained = if timeout_ms == 0 {
            !state_arc.lock().unwrap_or_else(PoisonError::into_inner).has_label(label)
        } else {
            tokio::time::timeout(Duration::from_millis(timeout_ms), wait_fut).await.unwrap_or(false)
        };
        {
            let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
            st.active_drains = st.active_drains.saturating_sub(1);
        }
        drained
    }

    /// Blocking convenience wrapper around [`Self::drain_label`].
    pub fn drain_label_blocking(&self, chat_id: &str, label: &str, timeout_ms: Option<u64>) -> bool {
        if !self.has_pending_label(chat_id, label) {
            return true;
        }
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(self.drain_label(chat_id, label, timeout_ms))
        } else {
            false
        }
    }

    /// Blocking convenience wrapper around [`Self::drain_chat`] for synchronous desktop handlers
    /// (chat deletion, workspace transfer, recovery).
    pub fn drain_chat_blocking(&self, chat_id: &str, timeout_ms: Option<u64>) -> bool {
        if self.pending_count(Some(chat_id)) == 0 {
            return true;
        }
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(self.drain_chat(chat_id, timeout_ms))
        } else {
            false
        }
    }

    /// Cancels all queued (not-yet-started) tasks and interrupts retry backoff for `chat_id`
    /// (used when a chat is deleted or a turn is taken back).
    pub fn cancel_chat(&self, chat_id: &str) {
        let state_arc = {
            let map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
            map.get(chat_id).cloned()
        };
        if let Some(state_arc) = state_arc {
            let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
            st.tasks.clear();
            st.cancelled_gen = st.cancelled_gen.wrapping_add(1);
            if let Some(wake) = st.wake_token.take() {
                wake.cancel();
            }
            if !st.running {
                st.drained_notify.notify_waiters();
            }
        }
    }

    /// Drains all chats with pending post-turn work concurrently up to `timeout_ms` (default 5s;
    /// pass 1000ms on shutdown). Returns `true` when every chat settled before the deadline.
    pub async fn flush_all(&self, timeout_ms: Option<u64>) -> bool {
        let timeout_ms = timeout_ms.unwrap_or(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS);
        let states: Vec<Arc<Mutex<ChatQueueState>>> = {
            let map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
            map.values().cloned().collect()
        };
        if states.is_empty() {
            return true;
        }
        let mut set = tokio::task::JoinSet::new();
        for state_arc in states {
            set.spawn(drain_chat_state(state_arc, timeout_ms));
        }
        let mut all_ok = true;
        while let Some(joined) = set.join_next().await {
            if !joined.unwrap_or(false) {
                all_ok = false;
            }
        }
        all_ok
    }

    /// Blocking convenience wrapper around [`Self::flush_all`] for synchronous shutdown paths.
    pub fn flush_all_blocking(&self, timeout_ms: Option<u64>) -> bool {
        if self.pending_count(None) == 0 {
            return true;
        }
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(self.flush_all(timeout_ms))
        } else {
            false
        }
    }

    /// Returns the number of queued + currently running tasks for one chat (or across all chats).
    pub fn pending_count(&self, chat_id: Option<&str>) -> usize {
        let map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        match chat_id {
            Some(id) => map.get(id).map_or(0, |s| {
                let st = s.lock().unwrap_or_else(PoisonError::into_inner);
                st.tasks.len() + usize::from(st.running)
            }),
            None => map
                .values()
                .map(|s| {
                    let st = s.lock().unwrap_or_else(PoisonError::into_inner);
                    st.tasks.len() + usize::from(st.running)
                })
                .sum(),
        }
    }

    async fn run_loop(&self, chat_id: String, state_arc: Arc<Mutex<ChatQueueState>>) {
        loop {
            let next = {
                let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                let task = st.tasks.pop_front();
                let cancel_gen = st.cancelled_gen;
                if task.is_none() {
                    st.running = false;
                    st.running_label = None;
                    st.wake_token = None;
                    st.drained_notify.notify_waiters();
                    None
                } else {
                    task.map(|t| {
                        st.running_label = Some(t.label.clone());
                        (t, cancel_gen)
                    })
                }
            };
            let Some((task, start_gen)) = next else {
                // Clean up idle map entry if still pointing at this state with no new tasks.
                let mut map = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
                if map.get(&chat_id).is_some_and(|cur| Arc::ptr_eq(cur, &state_arc)) {
                    let st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                    if !st.running && st.tasks.is_empty() && st.active_drains == 0 {
                        drop(st);
                        map.remove(&chat_id);
                    }
                }
                return;
            };
            self.execute_with_retry(&chat_id, &state_arc, task, start_gen).await;
            {
                let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                st.running_label = None;
                st.drained_notify.notify_waiters();
            }
        }
    }

    async fn execute_with_retry(
        &self,
        chat_id: &str,
        state_arc: &Arc<Mutex<ChatQueueState>>,
        task: QueuedTask,
        start_gen: u64,
    ) {
        let mut retries_used = 0usize;
        loop {
            let outcome = (task.run)().await;
            match outcome {
                Ok(()) => return,
                Err(error) => {
                    let (cancelled, draining) = {
                        let st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                        (st.cancelled_gen != start_gen, st.active_drains > 0)
                    };
                    if cancelled {
                        return;
                    }
                    if retries_used >= task.max_retries {
                        if let Some(cb) = &self.on_exhausted {
                            cb(PostTurnExhaustedInfo {
                                chat_id: chat_id.to_owned(),
                                label: task.label.clone(),
                                attempts: retries_used + 1,
                                error,
                            });
                        }
                        return;
                    }
                    retries_used += 1;
                    let delay_ms = if draining {
                        0
                    } else {
                        post_turn_retry_delay_ms(retries_used, self.base_delay_ms, self.max_delay_ms)
                    };
                    if let Some(cb) = &self.on_retry {
                        cb(PostTurnRetryInfo {
                            chat_id: chat_id.to_owned(),
                            label: task.label.clone(),
                            attempt: retries_used,
                            max_retries: task.max_retries,
                            delay_ms,
                            error,
                        });
                    }
                    if delay_ms > 0 {
                        let token = CancellationToken::new();
                        {
                            let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                            if st.cancelled_gen != start_gen {
                                return;
                            }
                            if st.active_drains > 0 {
                                continue;
                            }
                            st.wake_token = Some(token.clone());
                        }
                        (self.sleep)(delay_ms, token).await;
                        {
                            let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                            st.wake_token = None;
                            if st.cancelled_gen != start_gen {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn drain_chat_state(state_arc: Arc<Mutex<ChatQueueState>>, timeout_ms: u64) -> bool {
    let notify = {
        let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
        if !st.running && st.tasks.is_empty() {
            return true;
        }
        st.active_drains += 1;
        if let Some(wake) = st.wake_token.take() {
            wake.cancel();
        }
        Arc::clone(&st.drained_notify)
    };

    let wait_fut = async {
        loop {
            let notified = notify.notified();
            {
                let st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
                if !st.running && st.tasks.is_empty() {
                    return true;
                }
            }
            notified.await;
        }
    };

    let drained = if timeout_ms == 0 {
        let st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
        !st.running && st.tasks.is_empty()
    } else {
        tokio::time::timeout(Duration::from_millis(timeout_ms), wait_fut).await.unwrap_or(false)
    };

    {
        let mut st = state_arc.lock().unwrap_or_else(PoisonError::into_inner);
        st.active_drains = st.active_drains.saturating_sub(1);
    }
    drained
}
