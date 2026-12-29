//! The chat-run core (`main/services/chat-orchestration/run-core.ts`).
//!
//! Snapshots a run (running, waiting for the person, done, or failed), waits up to a timeout
//! for a run to stop running, tracks live runs per owner, and deduplicates requests by id.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

/// One message's text, as a caller reads it; longer text is cut and flagged.
pub const CHAT_RUN_MESSAGE_TEXT_LIMIT: usize = 20_000;
const REQUEST_CACHE_LIMIT: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Streaming,
    WaitingForApproval,
    Done,
    Error,
    Cancelled,
    Interrupted,
}

impl StreamState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Error | Self::Cancelled | Self::Interrupted)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamStatus {
    pub chat_id: String,
    pub state: StreamState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalSummary {
    pub tool_name: String,
    pub summary: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunMessageProjection {
    pub id: String,
    pub role: String,
    pub text: String,
    pub created_at: String,
    pub outcome_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRunMessage {
    pub id: String,
    pub role: String,
    pub text: String,
    pub truncated: bool,
    pub created_at: String,
    pub outcome: Option<String>,
}

pub fn project_run_message(message: &RunMessageProjection) -> ChatRunMessage {
    let chars: Vec<char> = message.text.chars().collect();
    let truncated = chars.len() > CHAT_RUN_MESSAGE_TEXT_LIMIT;
    let text = if truncated { chars[..CHAT_RUN_MESSAGE_TEXT_LIMIT].iter().collect() } else { message.text.clone() };
    ChatRunMessage {
        id: message.id.clone(),
        role: message.role.clone(),
        text,
        truncated,
        created_at: message.created_at.clone(),
        outcome: message.outcome_status.clone(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    Change,
    Close,
}

/// Drops the watch registration when dropped.
pub struct WatchGuard {
    detach: Option<Box<dyn FnOnce() + Send>>,
}

impl WatchGuard {
    pub fn new(detach: impl FnOnce() + Send + 'static) -> Self {
        Self { detach: Some(Box::new(detach)) }
    }

    pub fn noop() -> Self {
        Self { detach: None }
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        if let Some(detach) = self.detach.take() {
            detach();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCoreError {
    pub message: String,
    pub remote_service_error: bool,
}

impl RunCoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), remote_service_error: false }
    }

    pub fn remote(message: impl Into<String>) -> Self {
        Self { message: message.into(), remote_service_error: true }
    }
}

impl std::fmt::Display for RunCoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RunCoreError {}

#[async_trait]
pub trait ChatRunCoreServices: Send + Sync {
    async fn messages_window(&self, chat_id: &str, limit: usize) -> Result<Vec<RunMessageProjection>, RunCoreError>;
    fn stream_status(&self, owner: &str, run_id: &str) -> Result<StreamStatus, RunCoreError>;
    fn pending_approval(&self, owner: &str, run_id: &str) -> Option<PendingApprovalSummary>;
    fn pending_question(&self, owner: &str, run_id: &str) -> bool;
    fn watch_stream(
        &self,
        owner: &str,
        run_id: &str,
        on_event: Arc<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<WatchGuard, RunCoreError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRunDoneOutcome {
    Completed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRunFailureReason {
    Interrupted,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatRunSnapshot {
    Running { chat_id: String, run_id: String },
    WaitingForInput { chat_id: String, run_id: String, answer_in: String },
    WaitingForApproval { chat_id: String, run_id: String, approve_in: String, approval: Option<PendingApprovalSummary> },
    Done { chat_id: String, run_id: String, outcome: ChatRunDoneOutcome, reply: Option<ChatRunMessage> },
    Failed { chat_id: String, run_id: String, reason: ChatRunFailureReason },
}

impl ChatRunSnapshot {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn is_ended(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Failed { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatRunWaitOutcome {
    Snapshot(ChatRunSnapshot),
    Closed,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatRunPendingRequests {
    pub owner: usize,
    pub total: usize,
}

type AnswerInFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>;
type UntrackedRunFn = Arc<dyn Fn() -> String + Send + Sync>;

struct RequestSlot {
    done: Arc<Notify>,
    outcome: Mutex<Option<Result<Arc<dyn std::any::Any + Send + Sync>, String>>>,
    settled: Mutex<bool>,
}

pub struct ChatRunCore {
    answer_in: AnswerInFn,
    untracked_run: UntrackedRunFn,
    runs: Mutex<HashMap<String, HashSet<String>>>,
    waits: Mutex<HashMap<String, Vec<CancellationToken>>>,
    requests: Mutex<IndexMap<String, Arc<RequestSlot>>>,
}

impl ChatRunCore {
    pub fn new(answer_in: AnswerInFn, untracked_run: UntrackedRunFn) -> Self {
        Self {
            answer_in,
            untracked_run,
            runs: Mutex::new(HashMap::new()),
            waits: Mutex::new(HashMap::new()),
            requests: Mutex::new(IndexMap::new()),
        }
    }

    pub fn track(&self, owner: &str, run_id: &str) {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(owner.to_owned())
            .or_default()
            .insert(run_id.to_owned());
    }

    pub fn live_runs(&self, services: &dyn ChatRunCoreServices, owner: &str) -> usize {
        let mut map = self.runs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(set) = map.get_mut(owner) else {
            return 0;
        };
        set.retain(|run_id| match services.stream_status(owner, run_id) {
            Ok(status) => !status.state.is_terminal(),
            Err(_) => false,
        });
        set.len()
    }

    pub fn status(
        &self,
        services: &dyn ChatRunCoreServices,
        owner: &str,
        chat_id: &str,
        run_id: &str,
    ) -> Result<StreamStatus, RunCoreError> {
        let status = services.stream_status(owner, run_id).map_err(|_| RunCoreError::new((self.untracked_run)()))?;
        if status.chat_id != chat_id {
            return Err(RunCoreError::new((self.untracked_run)()));
        }
        Ok(status)
    }

    pub async fn snapshot(
        &self,
        services: &dyn ChatRunCoreServices,
        owner: &str,
        chat_id: &str,
        run_id: &str,
        with_reply: bool,
    ) -> Result<ChatRunSnapshot, RunCoreError> {
        let status = self.status(services, owner, chat_id, run_id)?;
        let answer_in = (self.answer_in)().await;
        if !status.state.is_terminal() {
            if services.pending_question(owner, run_id) {
                return Ok(ChatRunSnapshot::WaitingForInput {
                    chat_id: chat_id.to_owned(),
                    run_id: run_id.to_owned(),
                    answer_in,
                });
            }
            let approval = services.pending_approval(owner, run_id);
            if approval.is_some() || status.state == StreamState::WaitingForApproval {
                return Ok(ChatRunSnapshot::WaitingForApproval {
                    chat_id: chat_id.to_owned(),
                    run_id: run_id.to_owned(),
                    approve_in: answer_in,
                    approval,
                });
            }
            return Ok(ChatRunSnapshot::Running { chat_id: chat_id.to_owned(), run_id: run_id.to_owned() });
        }
        if matches!(status.state, StreamState::Done | StreamState::Cancelled) {
            let reply = if with_reply { last_assistant_message(services, chat_id).await } else { None };
            return Ok(ChatRunSnapshot::Done {
                chat_id: chat_id.to_owned(),
                run_id: run_id.to_owned(),
                outcome: if status.state == StreamState::Cancelled {
                    ChatRunDoneOutcome::Stopped
                } else {
                    ChatRunDoneOutcome::Completed
                },
                reply,
            });
        }
        Ok(ChatRunSnapshot::Failed {
            chat_id: chat_id.to_owned(),
            run_id: run_id.to_owned(),
            reason: if status.state == StreamState::Interrupted {
                ChatRunFailureReason::Interrupted
            } else {
                ChatRunFailureReason::Error
            },
        })
    }

    pub async fn wait(
        &self,
        services: &dyn ChatRunCoreServices,
        owner: &str,
        chat_id: &str,
        run_id: &str,
        timeout: Duration,
        signal: CancellationToken,
    ) -> Result<ChatRunWaitOutcome, RunCoreError> {
        let first = self.snapshot(services, owner, chat_id, run_id, true).await?;
        if !first.is_running() || signal.is_cancelled() {
            return Ok(ChatRunWaitOutcome::Snapshot(first));
        }

        let close_token = CancellationToken::new();
        {
            self.waits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(owner.to_owned())
                .or_default()
                .push(close_token.clone());
        }

        let (tx, mut rx) = broadcast::channel::<WatchEvent>(16);
        let guard = match services.watch_stream(
            owner,
            run_id,
            Arc::new(move |ev| {
                drop(tx.send(ev));
            }),
        ) {
            Ok(g) => g,
            Err(_) => {
                self.remove_wait(owner, &close_token);
                return Ok(ChatRunWaitOutcome::Snapshot(self.snapshot(services, owner, chat_id, run_id, true).await?));
            }
        };

        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);

        let result = loop {
            // Re-check immediately in case the state changed before watch attached.
            match self.snapshot(services, owner, chat_id, run_id, true).await {
                Ok(snap) if !snap.is_running() => break Ok(ChatRunWaitOutcome::Snapshot(snap)),
                Err(_) => break Ok(ChatRunWaitOutcome::Closed),
                Ok(_) => {}
            }
            tokio::select! {
                _ = signal.cancelled() => break Ok(ChatRunWaitOutcome::Aborted),
                _ = close_token.cancelled() => break Ok(ChatRunWaitOutcome::Closed),
                _ = &mut deadline => {
                    match self.snapshot(services, owner, chat_id, run_id, true).await {
                        Ok(snap) => break Ok(ChatRunWaitOutcome::Snapshot(snap)),
                        Err(err) => break Err(err),
                    }
                }
                ev = rx.recv() => {
                    match ev {
                        Ok(WatchEvent::Close) | Err(broadcast::error::RecvError::Closed) => {
                            // Check if a final snapshot is still available; if closed, report closed.
                            break Ok(ChatRunWaitOutcome::Closed);
                        }
                        Ok(WatchEvent::Change) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    }
                }
            }
        };

        drop(guard);
        self.remove_wait(owner, &close_token);
        result
    }

    fn remove_wait(&self, owner: &str, token: &CancellationToken) {
        let mut map = self.waits.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(list) = map.get_mut(owner) {
            list.retain(|t| !t.is_cancelled() && !std::ptr::eq(t, token));
            if list.is_empty() {
                map.remove(owner);
            }
        }
    }

    pub fn pending_requests(&self, owner: &str) -> ChatRunPendingRequests {
        let prefix = request_prefix(owner);
        let map = self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owner_pending = 0usize;
        let mut total = 0usize;
        for (key, slot) in map.iter() {
            if *slot.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                continue;
            }
            total += 1;
            if key.starts_with(&prefix) {
                owner_pending += 1;
            }
        }
        ChatRunPendingRequests { owner: owner_pending, total }
    }

    pub async fn request<T, F, Fut>(
        &self,
        owner: &str,
        request_id: &str,
        admit: impl FnOnce() -> Result<(), String>,
        run: F,
    ) -> Result<T, String>
    where
        T: Clone + Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let key = format!("{}{request_id}", request_prefix(owner));
        let existing = {
            let map = self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.get(&key).cloned()
        };
        if let Some(slot) = existing {
            return await_slot::<T>(&slot).await;
        }
        admit()?;
        let slot = Arc::new(RequestSlot {
            done: Arc::new(Notify::new()),
            outcome: Mutex::new(None),
            settled: Mutex::new(false),
        });
        let raced = {
            let mut map = self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(race) = map.get(&key).cloned() {
                Some(race)
            } else {
                map.insert(key.clone(), slot.clone());
                // Evict oldest settled entries over REQUEST_CACHE_LIMIT.
                if map.len() > REQUEST_CACHE_LIMIT {
                    let mut to_evict = Vec::new();
                    let mut remaining = map.len();
                    for (cached_key, cached_slot) in map.iter() {
                        if remaining <= REQUEST_CACHE_LIMIT {
                            break;
                        }
                        if *cached_slot.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                            to_evict.push(cached_key.clone());
                            remaining -= 1;
                        }
                    }
                    for evict_key in to_evict {
                        map.shift_remove(&evict_key);
                    }
                }
                None
            }
        };
        if let Some(race) = raced {
            return await_slot::<T>(&race).await;
        }

        let res = run().await;
        match res {
            Ok(val) => {
                *slot.outcome.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(Ok(Arc::new(val.clone())));
                *slot.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                slot.done.notify_waiters();
                Ok(val)
            }
            Err(err) => {
                {
                    let mut map = self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if map.get(&key).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
                        map.shift_remove(&key);
                    }
                }
                *slot.outcome.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Err(err.clone()));
                *slot.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                slot.done.notify_waiters();
                Err(err)
            }
        }
    }

    pub fn forget(&self, owner: &str) {
        if let Some(tokens) = self.waits.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(owner) {
            for token in tokens {
                token.cancel();
            }
        }
        self.runs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(owner);
        let prefix = request_prefix(owner);
        let mut map = self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let keys: Vec<String> = map.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
        for key in keys {
            map.shift_remove(&key);
        }
    }
}

async fn await_slot<T: Clone + Send + Sync + 'static>(slot: &RequestSlot) -> Result<T, String> {
    loop {
        let notified = slot.done.notified();
        if let Some(outcome) = slot.outcome.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
            return match outcome {
                Ok(any) => any.downcast_ref::<T>().cloned().ok_or_else(|| "Request cache type mismatch.".to_owned()),
                Err(err) => Err(err.clone()),
            };
        }
        notified.await;
    }
}

fn request_prefix(owner: &str) -> String {
    format!("{owner}\0")
}

pub(super) async fn last_assistant_message(
    services: &dyn ChatRunCoreServices,
    chat_id: &str,
) -> Option<ChatRunMessage> {
    let messages = services.messages_window(chat_id, 5).await.ok()?;
    messages.iter().rev().find(|m| m.role == "assistant").map(project_run_message)
}
